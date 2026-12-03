//! Signing in to Azure: an app registration's client secret, or the identity of the
//! place this runs in (an AKS pod, a container app or app service, a VM).

use std::time::Duration;

use serde_json::Value;

use crate::{Cloud, checked_address};

/// The sign-in settings of the source, each when it was filled in.
pub struct Given {
    pub tenant: Option<String>,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
}

/// Where Azure's metadata service is on a VM.
const METADATA: &str = "http://169.254.169.254";

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

fn env(key: &str) -> Option<String> {
    std::env::var(key).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn form(pairs: &[(&str, &str)]) -> String {
    pairs.iter().map(|(k, v)| format!("{}={}", encode(k), encode(v))).collect::<Vec<_>>().join("&")
}

/// What Microsoft's sign-in said, without the trace it adds for its own support.
pub fn said(description: &str) -> String {
    let first = description.lines().next().unwrap_or("").trim();
    first.split(" Trace ID:").next().unwrap_or(first).trim().to_string()
}

/// A tenant as a sign-in address takes it: an ID or a domain.
fn tenant_ok(t: &str) -> bool {
    !t.is_empty() && t.len() <= 255 && t.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
}

/// Ask Microsoft's sign-in for a token for the Resource Manager.
fn exchange(agent: &ureq::Agent, sign_in: &str, tenant: &str, fields: &[(&str, &str)], who: &str) -> Result<String, String> {
    if !tenant_ok(tenant) {
        return Err(format!("{tenant:?} isn't a directory (tenant) ID. It looks like 3f2a9c1e-5b7d-4e8a-9c0b-1d2e3f4a5b6c, or a domain like acme.onmicrosoft.com."));
    }
    let url = format!("{sign_in}/{tenant}/oauth2/v2.0/token");
    let mut res = agent
        .post(&url)
        .header("content-type", "application/x-www-form-urlencoded")
        .header("accept", "application/json")
        .send(form(fields))
        .map_err(|e| format!("Microsoft's sign-in at {sign_in} can't be reached: {e}."))?;
    let status = res.status().as_u16();
    let body = res.body_mut().with_config().limit(1_000_000).read_to_string().unwrap_or_default();
    let doc: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    if let Some(token) = text(&doc, "access_token") {
        return Ok(token.to_string());
    }
    let why = text(&doc, "error_description").map(said).filter(|s| !s.is_empty()).or_else(|| text(&doc, "error").map(str::to_string)).unwrap_or_else(|| format!("HTTP {status}"));
    Err(format!("Microsoft didn't accept {who}: {why}"))
}

/// An app registration signing in with its client secret.
fn with_secret(agent: &ureq::Agent, cloud: &Cloud, tenant: &str, client_id: &str, secret: &str) -> Result<String, String> {
    let scope = format!("{}/.default", cloud.manager);
    exchange(agent, &cloud.sign_in, tenant, &[("grant_type", "client_credentials"), ("client_id", client_id), ("client_secret", secret), ("scope", &scope)], &format!("the app {client_id}"))
}

/// An AKS pod with workload identity: Kubernetes gives it a token in a file, which
/// Microsoft takes in place of a secret.
fn with_federated_token(agent: &ureq::Agent, cloud: &Cloud, tenant: &str, client_id: &str, file: &str) -> Result<String, String> {
    let assertion = std::fs::read_to_string(file).map_err(|e| format!("The file AZURE_FEDERATED_TOKEN_FILE names, {file}, can't be read: {e}."))?;
    let sign_in = match env("AZURE_AUTHORITY_HOST") {
        Some(host) => checked_address("AZURE_AUTHORITY_HOST", &host)?,
        None => cloud.sign_in.clone(),
    };
    let scope = format!("{}/.default", cloud.manager);
    exchange(
        agent,
        &sign_in,
        tenant,
        &[
            ("grant_type", "client_credentials"),
            ("client_id", client_id),
            ("client_assertion_type", "urn:ietf:params:oauth:client-assertion-type:jwt-bearer"),
            ("client_assertion", assertion.trim()),
            ("scope", &scope),
        ],
        &format!("the workload identity {client_id}"),
    )
}

/// A managed identity, from the service that hands out its tokens: the one a container
/// app or app service names in its environment, or a VM's metadata service.
fn managed(cloud: &Cloud, client_id: Option<&str>) -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(5))).http_status_as_error(false).max_redirects(0).build().into();
    let resource = encode(&format!("{}/", cloud.manager));
    let which = client_id.map(|c| format!("&client_id={}", encode(c))).unwrap_or_default();
    let request = match (env("IDENTITY_ENDPOINT"), env("IDENTITY_HEADER")) {
        (Some(endpoint), Some(header)) => agent.get(format!("{endpoint}?api-version=2019-08-01&resource={resource}{which}")).header("X-IDENTITY-HEADER", header),
        _ => {
            let host = env("AZURE_POD_IDENTITY_AUTHORITY_HOST").unwrap_or_else(|| METADATA.to_string());
            agent.get(format!("{}/metadata/identity/oauth2/token?api-version=2018-02-01&resource={resource}{which}", host.trim_end_matches('/'))).header("Metadata", "true")
        }
    };
    let none = "No Azure identity was found. Fill in the directory (tenant) ID, the application (client) ID and the client secret of an app registration, or run OpSkills where it has an identity of its own: on an Azure VM, container app or app service with a managed identity, or in AKS with workload identity.";
    let mut res = request.call().map_err(|_| none.to_string())?;
    let status = res.status().as_u16();
    let body = res.body_mut().with_config().limit(1_000_000).read_to_string().unwrap_or_default();
    let doc: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    if let Some(token) = text(&doc, "access_token") {
        return Ok(token.to_string());
    }
    let why = text(&doc, "error_description").map(said).or_else(|| text(&doc, "message").map(str::to_string)).or_else(|| text(&doc, "error").map(str::to_string)).unwrap_or_else(|| format!("HTTP {status}"));
    Err(match client_id {
        Some(c) => format!("Azure gave no token for the managed identity {c}: {why}. Is that identity assigned to the machine OpSkills runs on?"),
        None => format!("Azure gave no token for this machine's managed identity: {why}. Give the VM or app a managed identity, or fill in an app registration's sign-in."),
    })
}

/// A token for the Resource Manager: from the source's settings, or the server's own
/// identity. The two don't mix: a setting that is filled in is never completed from the
/// server's environment, except a client ID alone, which picks a managed identity.
pub fn token(agent: &ureq::Agent, cloud: &Cloud, given: &Given) -> Result<String, String> {
    match (given.tenant.as_deref(), given.client_id.as_deref(), given.client_secret.as_deref()) {
        (Some(tenant), Some(client), Some(secret)) => with_secret(agent, cloud, tenant, client, secret),
        (None, client, None) => {
            let tenant = env("AZURE_TENANT_ID");
            let own_client = env("AZURE_CLIENT_ID");
            let client = client.map(str::to_string).or(own_client);
            if let (None, Some(t), Some(c), Some(secret)) = (given.client_id.as_deref(), tenant.as_deref(), client.as_deref(), env("AZURE_CLIENT_SECRET")) {
                return with_secret(agent, cloud, t, c, &secret);
            }
            if let (Some(t), Some(c), Some(file)) = (tenant.as_deref(), client.as_deref(), env("AZURE_FEDERATED_TOKEN_FILE")) {
                return with_federated_token(agent, cloud, t, c, &file);
            }
            managed(cloud, client.as_deref())
        }
        _ => Err("An app registration's sign-in needs all three: the directory (tenant) ID, the application (client) ID and the client secret. Leave all three empty to use the OpSkills server's own Azure identity.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_microsoft_said() {
        assert_eq!(
            said("AADSTS7000215: Invalid client secret provided. Ensure the secret being sent in the request is the client secret value, not the client secret ID, for a secret added to app 'abc'. Trace ID: 1-2 Correlation ID: 3-4 Timestamp: 2026-12-03 17:00:00Z"),
            "AADSTS7000215: Invalid client secret provided. Ensure the secret being sent in the request is the client secret value, not the client secret ID, for a secret added to app 'abc'."
        );
        assert_eq!(said("AADSTS90002: Tenant 'x' not found.\r\nTrace ID: 1"), "AADSTS90002: Tenant 'x' not found.");
        assert_eq!(said(""), "");
        assert_eq!(form(&[("scope", "https://management.azure.com/.default"), ("a b", "c+d")]), "scope=https%3A%2F%2Fmanagement.azure.com%2F.default&a%20b=c%2Bd");
    }

    #[test]
    fn settings_that_are_not_a_sign_in() {
        let agent: ureq::Agent = ureq::Agent::config_builder().build().into();
        let cloud = Cloud { manager: "https://management.azure.com".into(), sign_in: "https://login.microsoftonline.com".into() };
        let given = |t: Option<&str>, c: Option<&str>, s: Option<&str>| Given { tenant: t.map(Into::into), client_id: c.map(Into::into), client_secret: s.map(Into::into) };
        for half in [given(Some("t"), None, None), given(Some("t"), Some("c"), None), given(None, Some("c"), Some("s")), given(None, None, Some("s")), given(Some("t"), None, Some("s"))] {
            assert!(token(&agent, &cloud, &half).unwrap_err().contains("needs all three"));
        }
        assert!(token(&agent, &cloud, &given(Some("not a tenant/../x"), Some("c"), Some("s"))).unwrap_err().contains("isn't a directory (tenant) ID"));
        assert!(tenant_ok("3f2a9c1e-5b7d-4e8a-9c0b-1d2e3f4a5b6c") && tenant_ok("acme.onmicrosoft.com") && !tenant_ok("") && !tenant_ok("a b"));
    }
}
