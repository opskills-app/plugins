//! Signing in to Google: a service account's key, the file a person's own sign-in
//! leaves, or the identity of the machine this runs on.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use rustls_pki_types::PrivatePkcs8KeyDer;
use rustls_pki_types::pem::PemObject;
use serde_json::{Value, json};

use crate::checked_address;

/// Reading instances is all this plugin asks for.
const SCOPE: &str = "https://www.googleapis.com/auth/compute.readonly";
const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";

/// What a call to Google needs, and the project the identity belongs to when it says.
pub struct Identity {
    pub token: String,
    pub project: Option<String>,
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

/// The claims a service account signs to ask for a token.
pub fn claims(email: &str, token_url: &str, now: u64) -> Value {
    json!({ "iss": email, "scope": SCOPE, "aud": token_url, "iat": now, "exp": now + 600 })
}

/// A signed request for a token (a JWT, RS256) from a service account's key.
fn assertion(email: &str, private_key_pem: &str, token_url: &str, now: u64) -> Result<String, String> {
    let bad_key = |why: String| format!("The service account key's private key can't be used: {why}.");
    let der = PrivatePkcs8KeyDer::from_pem_slice(private_key_pem.as_bytes()).map_err(|e| bad_key(e.to_string()))?;
    let pair = ring::signature::RsaKeyPair::from_pkcs8(der.secret_pkcs8_der()).map_err(|e| bad_key(e.to_string()))?;
    let head = b64(br#"{"alg":"RS256","typ":"JWT"}"#);
    let body = b64(claims(email, token_url, now).to_string().as_bytes());
    let signed = format!("{head}.{body}");
    let mut signature = vec![0u8; pair.public().modulus_len()];
    pair.sign(&ring::signature::RSA_PKCS1_SHA256, &ring::rand::SystemRandom::new(), signed.as_bytes(), &mut signature).map_err(|_| bad_key("signing failed".into()))?;
    Ok(format!("{signed}.{}", b64(&signature)))
}

/// Characters a form field can hold as they are; the rest are written as %XX.
fn form(pairs: &[(&str, &str)]) -> String {
    let enc = |s: &str| {
        s.bytes().map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') { (b as char).to_string() } else { format!("%{b:02X}") }).collect::<String>()
    };
    pairs.iter().map(|(k, v)| format!("{}={}", enc(k), enc(v))).collect::<Vec<_>>().join("&")
}

/// Ask a token endpoint for an access token.
fn exchange(agent: &ureq::Agent, token_url: &str, fields: &[(&str, &str)], who: &str) -> Result<String, String> {
    let mut res = agent
        .post(token_url)
        .header("content-type", "application/x-www-form-urlencoded")
        .send(form(fields))
        .map_err(|e| format!("Google's sign-in at {token_url} can't be reached: {e}."))?;
    let status = res.status().as_u16();
    let body = res.body_mut().with_config().limit(1_000_000).read_to_string().unwrap_or_default();
    let doc: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    if let Some(token) = text(&doc, "access_token") {
        return Ok(token.to_string());
    }
    let why = text(&doc, "error_description").or_else(|| text(&doc, "error")).map(str::to_string).unwrap_or_else(|| format!("HTTP {status}"));
    Err(format!("Google didn't accept {who}: {why}."))
}

/// The identity a credentials file gives: a service account's key, or what
/// `gcloud auth application-default login` leaves for a person.
pub fn from_file(agent: &ureq::Agent, content: &str, what: &str) -> Result<Identity, String> {
    let doc: Value = serde_json::from_str(content).map_err(|_| format!("{what} isn't a Google credentials file (JSON). Paste the whole key file a service account gives."))?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    match text(&doc, "type") {
        Some("service_account") => {
            let email = text(&doc, "client_email").ok_or_else(|| format!("{what} has no client_email."))?;
            let key = text(&doc, "private_key").ok_or_else(|| format!("{what} has no private_key."))?;
            let token_url = checked_address("The key's token address", text(&doc, "token_uri").unwrap_or(GOOGLE_TOKEN_URL))?;
            let signed = assertion(email, key, &token_url, now)?;
            let token = exchange(agent, &token_url, &[("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"), ("assertion", &signed)], &format!("the service account {email}"))?;
            Ok(Identity { token, project: text(&doc, "project_id").map(str::to_string) })
        }
        Some("authorized_user") => {
            let field = |k: &str| text(&doc, k).ok_or_else(|| format!("{what} has no {k}."));
            let token_url = checked_address("The file's token address", text(&doc, "token_uri").unwrap_or(GOOGLE_TOKEN_URL))?;
            let token = exchange(
                agent,
                &token_url,
                &[("grant_type", "refresh_token"), ("client_id", field("client_id")?), ("client_secret", field("client_secret")?), ("refresh_token", field("refresh_token")?)],
                "the sign-in in the credentials file",
            )?;
            Ok(Identity { token, project: text(&doc, "quota_project_id").map(str::to_string) })
        }
        Some(other) => Err(format!("{what} is of the type {other:?}, which this plugin doesn't read. Use a service account's key file.")),
        None => Err(format!("{what} doesn't say what type of credentials it is. Use a service account's key file.")),
    }
}

/// The identity of the machine this runs on, from Google's metadata service (a VM, a
/// GKE pod, Cloud Run).
fn from_metadata(host: &str) -> Result<Identity, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(3))).http_status_as_error(false).max_redirects(0).build().into();
    let get = |path: &str| -> Option<String> {
        let mut res = agent.get(format!("http://{host}/computeMetadata/v1/{path}")).header("Metadata-Flavor", "Google").call().ok()?;
        if res.status().as_u16() != 200 {
            return None;
        }
        res.body_mut().with_config().limit(1_000_000).read_to_string().ok()
    };
    let none = "No Google identity was found. Choose a service account's key, or run OpSkills where it has an identity of its own: on a Google Cloud VM or in GKE with a service account, or with GOOGLE_APPLICATION_CREDENTIALS naming a key file.";
    let answer = get("instance/service-accounts/default/token").ok_or(none)?;
    let token = serde_json::from_str::<Value>(&answer).ok().and_then(|d| text(&d, "access_token").map(str::to_string)).ok_or(none)?;
    Ok(Identity { token, project: get("project/project-id").map(|p| p.trim().to_string()).filter(|p| !p.is_empty()) })
}

/// The identity to call Google with: the key from the settings, or the server's own.
pub fn identity(agent: &ureq::Agent, key: Option<&str>) -> Result<Identity, String> {
    if let Some(k) = key {
        return from_file(agent, k, "The service account key");
    }
    if let Some(path) = std::env::var("GOOGLE_APPLICATION_CREDENTIALS").ok().filter(|p| !p.trim().is_empty()) {
        let content = std::fs::read_to_string(&path).map_err(|e| format!("The file GOOGLE_APPLICATION_CREDENTIALS names, {path}, can't be read: {e}."))?;
        return from_file(agent, &content, &format!("The file {path}"));
    }
    // What a person's own sign-in leaves in their home folder.
    if let Some(home) = std::env::var_os("HOME") {
        let path = std::path::Path::new(&home).join(".config/gcloud/application_default_credentials.json");
        if let Ok(content) = std::fs::read_to_string(&path) {
            return from_file(agent, &content, &format!("The file {}", path.display()));
        }
    }
    from_metadata(&std::env::var("GCE_METADATA_HOST").ok().filter(|h| !h.trim().is_empty()).unwrap_or_else(|| "metadata.google.internal".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_service_account_asks_for() {
        let c = claims("opskills@acme-prod.iam.gserviceaccount.com", GOOGLE_TOKEN_URL, 1_796_227_826);
        assert_eq!(c["iss"], "opskills@acme-prod.iam.gserviceaccount.com");
        assert_eq!(c["scope"], "https://www.googleapis.com/auth/compute.readonly");
        assert_eq!((c["aud"].as_str(), c["exp"].as_u64().unwrap() - c["iat"].as_u64().unwrap()), (Some(GOOGLE_TOKEN_URL), 600));
        assert_eq!(form(&[("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"), ("a b", "c+d/e=")]), "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&a%20b=c%2Bd%2Fe%3D");
    }

    #[test]
    fn files_that_are_not_keys() {
        let agent: ureq::Agent = ureq::Agent::config_builder().build().into();
        let err = |content: &str| from_file(&agent, content, "The service account key").err().unwrap();
        assert!(err("not json").contains("isn't a Google credentials file"));
        assert!(err("{}").contains("doesn't say what type"));
        assert!(err(r#"{"type": "external_account"}"#).contains("doesn't read"));
        assert!(err(r#"{"type": "service_account", "private_key": "x"}"#).contains("no client_email"));
        assert!(err(r#"{"type": "service_account", "client_email": "a@b"}"#).contains("no private_key"));
        assert!(err(r#"{"type": "service_account", "client_email": "a@b", "private_key": "not a key"}"#).contains("private key can't be used"));
        assert!(err(r#"{"type": "service_account", "client_email": "a@b", "private_key": "k", "token_uri": "http://tokens.evil.example/"}"#).contains("https://"));
        assert!(err(r#"{"type": "authorized_user", "client_id": "a"}"#).contains("no client_secret"));
    }
}
