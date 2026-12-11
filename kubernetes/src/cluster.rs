//! Reaching the cluster: where it is, how to sign in, and the calls.

use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use serde_json::Value;

use crate::{here, kubeconfig, setting};

/// Where a pod finds its service account.
const IN_CLUSTER: &str = "/var/run/secrets/kubernetes.io/serviceaccount";
/// The most one answer may be: a list of every pod of a large cluster fits.
const MAX_ANSWER: u64 = 256_000_000;

/// What it takes to talk to one cluster.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Access {
    /// Like `https://203.0.113.10:6443`, without a slash at the end.
    pub server: String,
    /// The CA that signed the cluster's certificate, as PEM. None: a public authority.
    pub ca: Option<Vec<u8>>,
    pub token: Option<String>,
    /// A client certificate and its key, both as PEM.
    pub cert: Option<(Vec<u8>, Vec<u8>)>,
    /// The namespace a kubeconfig's context or the service account names.
    pub namespace: Option<String>,
}

pub struct Cluster {
    pub access: Access,
    /// The namespace for what doesn't name one: the step's setting, or the access's.
    pub namespace: Option<String>,
    agent: ureq::Agent,
}

/// A CA certificate as someone pasted it: PEM text, or PEM in base64 as a kubeconfig
/// file has it.
pub fn ca_from_text(text: &str) -> Result<Vec<u8>, String> {
    let text = text.trim();
    if text.contains("-----BEGIN") {
        return Ok(text.as_bytes().to_vec());
    }
    let packed: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    match base64::engine::general_purpose::STANDARD.decode(packed) {
        Ok(pem) if String::from_utf8_lossy(&pem).contains("-----BEGIN") => Ok(pem),
        _ => Err("The cluster CA certificate isn't a certificate: it should start with -----BEGIN CERTIFICATE-----.".into()),
    }
}

fn certificates(pem: &[u8], what: &str) -> Result<Vec<CertificateDer<'static>>, String> {
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(pem).collect::<Result<_, _>>().map_err(|e| format!("{what} can't be read: {e}."))?;
    if certs.is_empty() {
        return Err(format!("{what} holds no certificate."));
    }
    Ok(certs)
}

fn private_key(pem: &[u8]) -> Result<PrivateKeyDer<'static>, String> {
    PrivateKeyDer::from_pem_slice(pem).map_err(|e| format!("The client key can't be read: {e}."))
}

/// A cluster address someone typed, tidied.
pub fn server_address(text: &str) -> Result<String, String> {
    let s = text.trim().trim_end_matches('/');
    let rest = s.strip_prefix("https://").ok_or_else(|| format!("The cluster address {text:?} must start with https://, like https://203.0.113.10:6443."))?;
    if rest.is_empty() || rest.contains(char::is_whitespace) || rest.contains('@') {
        return Err(format!("The cluster address {text:?} isn't an address like https://203.0.113.10:6443."));
    }
    Ok(s.to_string())
}

impl Access {
    /// From the step's or the source's settings: an address with a token, a kubeconfig
    /// file, or the cluster this runs in.
    pub fn from_settings() -> Result<Access, String> {
        let (server, file) = (setting("SERVER"), setting("KUBECONFIG"));
        if server.is_some() && file.is_some() {
            return Err("Both a cluster address and a kubeconfig file are set. Give one of them.".into());
        }
        if let Some(server) = server {
            let token = setting("TOKEN").ok_or("The cluster address is set but there is no token. Choose the secret that holds the service account's token.")?;
            let ca = setting("CA").map(|t| ca_from_text(&t)).transpose()?;
            return Ok(Access { server: server_address(&server)?, ca, token: Some(token), cert: None, namespace: None });
        }
        if let Some(file) = file {
            return kubeconfig::read(std::path::Path::new(&file), setting("CONTEXT").as_deref());
        }
        if setting("TOKEN").is_some() || setting("CA").is_some() {
            return Err("A token or a CA certificate is set, but no cluster address. Give the address, like https://203.0.113.10:6443.".into());
        }
        Access::in_cluster(std::path::Path::new(IN_CLUSTER), std::env::var("KUBERNETES_SERVICE_HOST").ok(), std::env::var("KUBERNETES_SERVICE_PORT").ok())
    }

    /// The cluster this runs in, from the service account every pod gets.
    pub fn in_cluster(dir: &std::path::Path, host: Option<String>, port: Option<String>) -> Result<Access, String> {
        let none = || format!("This doesn't say which cluster to talk to. Give the cluster's address and a token, or a kubeconfig file. (Left empty, it means the cluster OpSkills itself runs in, and {} isn't in one.)", here());
        let host = host.filter(|h| !h.is_empty()).ok_or_else(none)?;
        let token = std::fs::read_to_string(dir.join("token")).map_err(|_| none())?;
        let ca = std::fs::read(dir.join("ca.crt")).map_err(|e| format!("The service account's CA certificate can't be read: {e}."))?;
        let namespace = std::fs::read_to_string(dir.join("namespace")).ok().map(|n| n.trim().to_string()).filter(|n| !n.is_empty());
        let host = if host.contains(':') { format!("[{host}]") } else { host };
        let server = format!("https://{host}:{}", port.filter(|p| !p.is_empty()).unwrap_or_else(|| "443".into()));
        Ok(Access { server, ca: Some(ca), token: Some(token.trim().to_string()), cert: None, namespace })
    }

    /// The same access as a TLS setup, for the calls that need a connection of their
    /// own (a command in a pod).
    pub fn tls(&self) -> Result<Arc<rustls::ClientConfig>, String> {
        let mut roots = rustls::RootCertStore::empty();
        match &self.ca {
            Some(pem) => {
                for c in certificates(pem, "The cluster CA certificate")? {
                    roots.add(c).map_err(|e| format!("The cluster CA certificate can't be used: {e}."))?;
                }
            }
            None => roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned()),
        }
        // rustls 0.23.48 marks its ring provider as deprecated, because ring has no
        // post-quantum key exchange. The plugins stay on ring (one static program, no C
        // toolchain to build it), with the key exchange they have always offered.
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let builder = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("TLS can't start: {e}."))?
            .with_root_certificates(roots);
        let config = match &self.cert {
            Some((chain, key)) => builder.with_client_auth_cert(certificates(chain, "The client certificate")?, private_key(key)?).map_err(|e| format!("The client certificate and its key can't be used: {e}."))?,
            None => builder.with_no_client_auth(),
        };
        Ok(Arc::new(config))
    }

    /// The address's host and port.
    pub fn host_port(&self) -> (String, u16) {
        let rest = self.server.strip_prefix("https://").unwrap_or(&self.server);
        let rest = rest.split('/').next().unwrap_or(rest);
        if let Some(end) = rest.strip_prefix('[').and_then(|r| r.find(']')) {
            let host = rest[1..=end].to_string();
            let port = rest[end + 2..].strip_prefix(':').and_then(|p| p.parse().ok()).unwrap_or(443);
            return (host, port);
        }
        match rest.rsplit_once(':') {
            Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) && !port.is_empty() => (host.to_string(), port.parse().unwrap_or(443)),
            _ => (rest.to_string(), 443),
        }
    }
}

/// An answer of the cluster: its status and what it said.
pub struct Answer {
    pub status: u16,
    pub body: Value,
}

impl Answer {
    pub fn found(&self) -> bool {
        self.status != 404
    }

    /// The answer when the call worked, or the cluster's own words for why not.
    pub fn ok(self, doing: &str) -> Result<Value, String> {
        if (200..300).contains(&self.status) {
            return Ok(self.body);
        }
        Err(format!("{doing}: {}", self.why()))
    }

    /// Why the cluster refused, in its own words where it gave any.
    pub fn why(&self) -> String {
        let said = self.body.get("message").and_then(Value::as_str).unwrap_or("").trim();
        match self.status {
            401 => "the cluster didn't accept the sign-in (401 Unauthorized). Check the token: it may have expired or belong to another cluster.".to_string(),
            403 if !said.is_empty() => format!("{said}. The account OpSkills signs in with needs that right in the cluster."),
            _ if !said.is_empty() => said.to_string(),
            code => format!("the cluster answered HTTP {code}."),
        }
    }
}

impl Cluster {
    /// The cluster the settings name, with the namespace the settings give.
    pub fn from_settings() -> Result<Cluster, String> {
        let access = Access::from_settings()?;
        let namespace = setting("NAMESPACE").or_else(|| access.namespace.clone());
        Cluster::new(access, namespace)
    }

    pub fn new(access: Access, namespace: Option<String>) -> Result<Cluster, String> {
        let mut tls = ureq::tls::TlsConfig::builder();
        if let Some(pem) = &access.ca {
            let certs: Vec<ureq::tls::Certificate<'static>> = certificates(pem, "The cluster CA certificate")?.iter().map(|c| ureq::tls::Certificate::from_der(c.as_ref()).to_owned()).collect();
            tls = tls.root_certs(ureq::tls::RootCerts::new_with_certs(&certs));
        }
        if let Some((chain, key)) = &access.cert {
            let certs: Vec<ureq::tls::Certificate<'static>> = certificates(chain, "The client certificate")?.iter().map(|c| ureq::tls::Certificate::from_der(c.as_ref()).to_owned()).collect();
            let key = ureq::tls::PrivateKey::from_pem(key).map_err(|e| format!("The client key can't be read: {e}."))?;
            tls = tls.client_cert(Some(ureq::tls::ClientCert::new_with_certs(&certs, key)));
        }
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .tls_config(tls.build())
            .http_status_as_error(false)
            .https_only(true)
            .max_redirects(0)
            .proxy(None)
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_response(Some(Duration::from_secs(90)))
            .user_agent(concat!("opskills-kubernetes/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        Ok(Cluster { access, namespace, agent })
    }

    /// The namespace for an object that doesn't name one.
    pub fn default_namespace(&self) -> String {
        self.namespace.clone().unwrap_or_else(|| "default".into())
    }

    fn unreachable(&self, e: &ureq::Error) -> String {
        let said = e.to_string();
        let hint = if !said.to_lowercase().contains("certificate") {
            ""
        } else if self.access.ca.is_some() {
            " The CA certificate given doesn't match the one the cluster shows: is it this cluster's?"
        } else {
            " A cluster usually has a CA of its own: give its CA certificate."
        };
        format!("The cluster at {} can't be reached from {}: {said}.{hint}", self.access.server, here())
    }

    fn send(&self, method: &str, path: &str, body: Option<(&str, &[u8])>, accept: &str) -> Result<ureq::http::Response<ureq::Body>, String> {
        let url = format!("{}{path}", self.access.server);
        let auth = self.access.token.as_ref().map(|t| format!("Bearer {t}"));
        macro_rules! with_headers {
            ($req:expr) => {{
                let mut req = $req.header("accept", accept);
                if let Some(a) = &auth {
                    req = req.header("authorization", a);
                }
                req
            }};
        }
        let sent = match (method, body) {
            ("GET", _) => with_headers!(self.agent.get(&url)).call(),
            ("DELETE", _) => with_headers!(self.agent.delete(&url)).call(),
            ("POST", Some((kind, bytes))) => with_headers!(self.agent.post(&url)).header("content-type", kind).send(bytes),
            ("PATCH", Some((kind, bytes))) => with_headers!(self.agent.patch(&url)).header("content-type", kind).send(bytes),
            ("PUT", Some((kind, bytes))) => with_headers!(self.agent.put(&url)).header("content-type", kind).send(bytes),
            _ => return Err(format!("{method} needs something to send.")),
        };
        sent.map_err(|e| self.unreachable(&e))
    }

    /// One call. Whatever the status, the answer comes back: the caller decides what a
    /// 404 means.
    pub fn call(&self, method: &str, path: &str, body: Option<(&str, &[u8])>, accept: Option<&str>) -> Result<Answer, String> {
        let mut res = self.send(method, path, body, accept.unwrap_or("application/json"))?;
        let status = res.status().as_u16();
        let text = res.body_mut().with_config().limit(MAX_ANSWER).read_to_string().map_err(|e| format!("The cluster's answer couldn't be read: {e}."))?;
        let body = serde_json::from_str(&text).unwrap_or_else(|_| serde_json::json!({ "message": text.trim().chars().take(500).collect::<String>() }));
        Ok(Answer { status, body })
    }

    pub fn get(&self, path: &str) -> Result<Answer, String> {
        self.call("GET", path, None, None)
    }

    pub fn delete(&self, path: &str) -> Result<Answer, String> {
        self.call("DELETE", path, None, None)
    }

    pub fn post(&self, path: &str, body: &Value) -> Result<Answer, String> {
        self.call("POST", path, Some(("application/json", body.to_string().as_bytes())), None)
    }

    /// A change to an object. `kind` says how the body is to be read: a merge patch, a
    /// strategic merge patch, a JSON patch, or an apply.
    pub fn patch(&self, path: &str, kind: &str, body: &Value) -> Result<Answer, String> {
        self.call("PATCH", path, Some((kind, body.to_string().as_bytes())), None)
    }

    /// An answer that is text, like a pod's log, handed on as it comes. Returns the
    /// status and, for a refusal, what the cluster said.
    pub fn stream(&self, path: &str, mut each: impl FnMut(&[u8])) -> Result<Result<(), Answer>, String> {
        let mut res = self.send("GET", path, None, "*/*")?;
        let status = res.status().as_u16();
        if !(200..300).contains(&status) {
            let text = res.body_mut().with_config().limit(1_000_000).read_to_string().unwrap_or_default();
            let body = serde_json::from_str(&text).unwrap_or_else(|_| serde_json::json!({ "message": text.trim() }));
            return Ok(Err(Answer { status, body }));
        }
        let mut reader = res.into_body().into_reader();
        let mut buf = [0u8; 16_384];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => each(&buf[..n]),
                Err(e) => return Err(format!("The cluster stopped sending: {e}.")),
            }
        }
        Ok(Ok(()))
    }
}

pub const MERGE: &str = "application/merge-patch+json";
pub const STRATEGIC: &str = "application/strategic-merge-patch+json";
pub const JSON_PATCH: &str = "application/json-patch+json";
pub const APPLY: &str = "application/apply-patch+yaml";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_and_certificates() {
        assert_eq!(server_address(" https://10.0.0.1:6443/ ").unwrap(), "https://10.0.0.1:6443");
        assert!(server_address("http://10.0.0.1:6443").unwrap_err().contains("https://"));
        assert!(server_address("https://user@host").is_err() && server_address("https://").is_err());
        let a = |s: &str| Access { server: s.into(), ..Default::default() }.host_port();
        assert_eq!(a("https://k8s.acme.example"), ("k8s.acme.example".to_string(), 443));
        assert_eq!(a("https://10.0.0.1:6443"), ("10.0.0.1".to_string(), 6443));
        assert_eq!(a("https://[fd00::1]:6443"), ("fd00::1".to_string(), 6443));
        assert_eq!(a("https://[fd00::1]"), ("fd00::1".to_string(), 443));

        let pem = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
        assert_eq!(ca_from_text(pem).unwrap(), pem.trim().as_bytes());
        let packed = base64::engine::general_purpose::STANDARD.encode(pem);
        assert_eq!(ca_from_text(&format!(" {packed}\n")).unwrap(), pem.as_bytes());
        assert!(ca_from_text("not a certificate").unwrap_err().contains("BEGIN CERTIFICATE"));
    }

    #[test]
    fn a_pod_finds_its_own_cluster() {
        let dir = std::env::temp_dir().join(format!("osk-k8s-incluster-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let outside = Access::in_cluster(&dir, None, None).unwrap_err();
        assert!(outside.contains("which cluster"), "{outside}");
        std::fs::write(dir.join("token"), "tok\n").unwrap();
        std::fs::write(dir.join("ca.crt"), "-----BEGIN CERTIFICATE-----\n").unwrap();
        std::fs::write(dir.join("namespace"), "ops\n").unwrap();
        let a = Access::in_cluster(&dir, Some("10.43.0.1".into()), Some("443".into())).unwrap();
        assert_eq!((a.server.as_str(), a.token.as_deref(), a.namespace.as_deref()), ("https://10.43.0.1:443", Some("tok"), Some("ops")));
        let v6 = Access::in_cluster(&dir, Some("fd00::1".into()), None).unwrap();
        assert_eq!(v6.server, "https://[fd00::1]:443");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn refusals_read_well() {
        let a = |status, body: Value| Answer { status, body }.why();
        assert!(a(401, serde_json::json!({"message": "Unauthorized"})).contains("Check the token"));
        assert!(a(403, serde_json::json!({"message": "pods is forbidden: User \"x\" cannot list resource \"pods\""})).contains("needs that right"));
        assert_eq!(a(404, serde_json::json!({"message": "deployments.apps \"web\" not found"})), "deployments.apps \"web\" not found");
        assert_eq!(a(500, serde_json::json!({})), "the cluster answered HTTP 500.");
    }
}
