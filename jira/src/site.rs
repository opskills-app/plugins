//! The Jira site the connection names, signed in, and the requests made to it.

use std::cell::OnceCell;
use std::time::Duration;

use base64::Engine;
use rustls_pki_types::CertificateDer;
use rustls_pki_types::pem::PemObject;
use serde_json::Value;

use crate::setting;

/// How often a call is tried when Jira says it is busy.
const TRIES: u32 = 4;
/// The longest wait Jira can ask for before the next try.
const MAX_WAIT: Duration = Duration::from_secs(20);
/// The most an answer may hold.
const MAX_ANSWER: u64 = 32_000_000;

pub struct Site {
    /// Like https://your-site.atlassian.net, without a slash at the end.
    pub base: String,
    auth: String,
    /// Signs in with an email or user name (basic), not a personal access token.
    with_user: bool,
    agent: ureq::Agent,
    cloud: OnceCell<bool>,
}

/// What a call to Jira ended with, when it didn't work.
#[derive(Debug)]
pub struct Refusal {
    pub status: u16,
    pub message: String,
}

impl Refusal {
    fn new(status: u16, message: String) -> Refusal {
        Refusal { status, message }
    }
}

/// A site address someone typed, tidied: https, or http to this machine only.
pub fn site_address(text: &str) -> Result<String, String> {
    let s = text.trim().trim_end_matches('/');
    let (scheme, rest) = s.split_once("://").ok_or_else(|| format!("The site address {text:?} must start with https://, like https://your-site.atlassian.net."))?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let name = host.rsplit_once(':').filter(|(_, port)| port.chars().all(|c| c.is_ascii_digit())).map(|(h, _)| h).unwrap_or(host);
    let local = matches!(name, "127.0.0.1" | "localhost" | "[::1]");
    if host.is_empty() || rest.contains(char::is_whitespace) || host.contains('@') || rest.contains(['?', '#']) {
        return Err(format!("The site address {text:?} isn't an address, like https://your-site.atlassian.net."));
    }
    match scheme {
        "https" => Ok(s.to_string()),
        "http" if local => Ok(s.to_string()),
        _ => Err(format!("The site address {text:?} must start with https://: the token goes with every request.")),
    }
}

fn certificates(pem: &str) -> Result<Vec<CertificateDer<'static>>, String> {
    if !pem.contains("-----BEGIN") {
        return Err("The CA certificate isn't a certificate: it should start with -----BEGIN CERTIFICATE-----.".into());
    }
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(pem.as_bytes()).collect::<Result<_, _>>().map_err(|e| format!("The CA certificate can't be read: {e}."))?;
    if certs.is_empty() {
        return Err("The CA certificate holds no certificate.".into());
    }
    Ok(certs)
}

/// The messages in an error answer of Jira's: `errorMessages`, and `errors` by field.
pub fn messages(doc: &Value) -> String {
    let mut out: Vec<String> = doc.get("errorMessages").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
    if let Some(errors) = doc.get("errors").and_then(Value::as_object) {
        for (field, why) in errors {
            let why = why.as_str().map(str::to_string).unwrap_or_else(|| why.to_string());
            // Jira sometimes says the same thing in both.
            if !out.contains(&why) {
                out.push(format!("{field}: {why}"));
            }
        }
    }
    // Some answers have only a message.
    if out.is_empty()
        && let Some(m) = doc.get("message").and_then(Value::as_str)
    {
        out.push(m.to_string());
    }
    out.join(" ").trim().to_string()
}

/// How long to wait before the next try: what Jira asked for, within reason.
fn wait(retry_after: Option<&str>, tried: u32) -> Duration {
    retry_after.and_then(|s| s.trim().parse::<u64>().ok()).map(Duration::from_secs).unwrap_or_else(|| Duration::from_secs(1 << tried.min(4))).min(MAX_WAIT)
}

impl Site {
    /// The site of the run's connection, from the settings OpSkills passes.
    pub fn from_settings() -> Result<Site, String> {
        let base = site_address(&setting("SITE").ok_or("The connection has no site address.")?)?;
        let token = setting("TOKEN").ok_or("The connection has no API token, personal access token or password.")?;
        let user = setting("USER");
        let ca = setting("CA").map(|pem| certificates(&pem)).transpose()?;
        Site::new(base, user.as_deref(), &token, ca)
    }

    pub fn new(base: String, user: Option<&str>, token: &str, ca: Option<Vec<CertificateDer<'static>>>) -> Result<Site, String> {
        let auth = match user {
            Some(user) => format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{token}"))),
            None => format!("Bearer {token}"),
        };
        let mut tls = ureq::tls::TlsConfig::builder();
        if let Some(certs) = &ca {
            let certs: Vec<ureq::tls::Certificate<'static>> = certs.iter().map(|c| ureq::tls::Certificate::from_der(c.as_ref()).to_owned()).collect();
            tls = tls.root_certs(ureq::tls::RootCerts::new_with_certs(&certs));
        }
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .tls_config(tls.build())
            .http_status_as_error(false)
            .max_redirects(0)
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_global(Some(Duration::from_secs(25)))
            .user_agent(concat!("opskills-jira/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        Ok(Site { base, auth, with_user: user.is_some(), agent, cloud: OnceCell::new() })
    }

    /// A link to an issue, for people.
    pub fn browse(&self, key: &str) -> String {
        format!("{}/browse/{key}", self.base)
    }

    /// Jira Cloud, not Jira Data Center or Server.
    pub fn is_cloud(&self) -> Result<bool, Refusal> {
        if let Some(cloud) = self.cloud.get() {
            return Ok(*cloud);
        }
        let info = self.get("/rest/api/2/serverInfo", "The site's information")?;
        let cloud = info.get("deploymentType").and_then(Value::as_str) == Some("Cloud");
        let _ = self.cloud.set(cloud);
        Ok(cloud)
    }

    pub fn get(&self, path: &str, what: &str) -> Result<Value, Refusal> {
        self.call("GET", path, None, what)
    }

    pub fn post(&self, path: &str, body: &Value, what: &str) -> Result<Value, Refusal> {
        self.call("POST", path, Some(body), what)
    }

    pub fn put(&self, path: &str, body: &Value, what: &str) -> Result<Value, Refusal> {
        self.call("PUT", path, Some(body), what)
    }

    /// One call, tried again while Jira says it's busy. A change (POST, PUT) is tried
    /// again only when Jira turned it away without doing it (429), so it is never made
    /// twice. `what` names the call in messages.
    fn call(&self, method: &str, path: &str, body: Option<&Value>, what: &str) -> Result<Value, Refusal> {
        let url = format!("{}{path}", self.base);
        let mut tried = 0;
        loop {
            tried += 1;
            let sent = match (method, body) {
                ("GET", _) => self.agent.get(&url).header("authorization", &self.auth).header("accept", "application/json").call(),
                ("POST", Some(b)) => self.agent.post(&url).header("authorization", &self.auth).header("accept", "application/json").header("content-type", "application/json").send(b.to_string()),
                ("PUT", Some(b)) => self.agent.put(&url).header("authorization", &self.auth).header("accept", "application/json").header("content-type", "application/json").send(b.to_string()),
                _ => unreachable!("a call is GET, POST or PUT"),
            };
            let mut res = sent.map_err(|e| Refusal::new(0, format!("{what}: Jira at {} can't be reached: {e}.", self.base)))?;
            let status = res.status().as_u16();
            let busy = status == 429 || (method == "GET" && matches!(status, 502..=504));
            if busy && tried < TRIES {
                let asked = res.headers().get("retry-after").and_then(|v| v.to_str().ok()).map(str::to_string);
                std::thread::sleep(wait(asked.as_deref(), tried));
                continue;
            }
            let location = res.headers().get("location").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
            let text = res.body_mut().with_config().limit(MAX_ANSWER).read_to_string().unwrap_or_default();
            let doc: Value = if text.trim().is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap_or(Value::Null) };
            if (200..300).contains(&status) {
                return Ok(doc);
            }
            return Err(Refusal::new(status, self.refusal(what, status, &doc, &location)));
        }
    }

    fn refusal(&self, what: &str, status: u16, doc: &Value, location: &str) -> String {
        let said = messages(doc);
        let said = if said.is_empty() { String::new() } else { format!(" Jira said: {said}") };
        match status {
            // Jira Cloud answers an API token sent without the email with 403.
            401 | 403 if !self.with_user && self.base.contains(".atlassian.net") => format!("{what}: Jira Cloud signs in with an account's email and an API token. Fill in \"Email or user name\" in the connection."),
            401 => format!("{what}: Jira at {} didn't accept the sign-in. Check the connection: on Jira Cloud the account's email and an API token, on Jira Data Center a personal access token, or a user name and its password.{said}", self.base),
            403 => format!("{what}: the account the connection signs in with may not do this.{said}"),
            300..=399 => format!("{what}: Jira answered with a redirect to {}. Check the connection's site address.", location.split('?').next().unwrap_or(location)),
            429 => format!("{what}: Jira is turning requests away for now (HTTP 429). Try again later.{said}"),
            _ if said.is_empty() => format!("{what}: Jira answered HTTP {status}."),
            _ => format!("{what}:{said}"),
        }
    }
}

/// The connection's check: sign in and say as whom, on which site.
pub fn check() -> Result<(), String> {
    let site = Site::from_settings()?;
    let me = site.get("/rest/api/2/myself", "Signing in").map_err(|r| r.message)?;
    let info = site.get("/rest/api/2/serverInfo", "The site's information").map_err(|r| r.message)?;
    let title = info.get("serverTitle").and_then(Value::as_str).filter(|t| !t.is_empty()).unwrap_or("Jira");
    let kind = match info.get("deploymentType").and_then(Value::as_str) {
        Some("Cloud") => "Jira Cloud".to_string(),
        _ => format!("Jira Data Center {}", info.get("version").and_then(Value::as_str).unwrap_or("")).trim().to_string(),
    };
    let who = me.get("displayName").and_then(Value::as_str).or_else(|| me.get("name").and_then(Value::as_str)).unwrap_or("an account");
    println!("Signed in to {title} ({kind}) as {who}.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn site_addresses() {
        assert_eq!(site_address(" https://your-site.atlassian.net/ ").unwrap(), "https://your-site.atlassian.net");
        assert_eq!(site_address("https://jira.acme.example/jira").unwrap(), "https://jira.acme.example/jira");
        assert_eq!(site_address("http://127.0.0.1:8080").unwrap(), "http://127.0.0.1:8080");
        assert!(site_address("http://jira.acme.example").unwrap_err().contains("must start with https://"));
        assert!(site_address("your-site.atlassian.net").unwrap_err().contains("must start with https://"));
        assert!(site_address("https://user@your-site.atlassian.net").unwrap_err().contains("isn't an address"));
        assert!(site_address("https://your-site.atlassian.net?x=1").unwrap_err().contains("isn't an address"));
    }

    #[test]
    fn jira_error_answers() {
        let doc = json!({"errorMessages": ["Issue does not exist or you do not have permission to see it."], "errors": {}});
        assert_eq!(messages(&doc), "Issue does not exist or you do not have permission to see it.");
        let doc = json!({"errorMessages": [], "errors": {"priority": "Priority name 'Urgent' is not valid", "summary": "You must specify a summary of the issue."}});
        assert_eq!(messages(&doc), "priority: Priority name 'Urgent' is not valid summary: You must specify a summary of the issue.");
        let doc = json!({"errorMessages": ["The target project doesn't exist."], "errors": {"project": "The target project doesn't exist."}});
        assert_eq!(messages(&doc), "The target project doesn't exist.");
        assert_eq!(wait(Some("3"), 1), Duration::from_secs(3));
        assert_eq!(wait(None, 2), Duration::from_secs(4));
        assert_eq!(wait(Some("600"), 1), MAX_WAIT);
    }
}
