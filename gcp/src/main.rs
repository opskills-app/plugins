//! OpSkills inventory plugin for Google Cloud: prints Compute Engine instances as an
//! OpSkills hosts document. Settings come from OPSKILLS_CONFIG_* variables (see
//! opskills-plugin.toml); errors go to standard error with a non-zero exit, so OpSkills
//! keeps the last good hosts and shows why.

mod auth;
mod compute;
mod mapping;

use std::process::ExitCode;
use std::time::Duration;

/// OpSkills accepts at most this many hosts from one source.
const MAX_HOSTS: usize = 5000;

fn setting(key: &str) -> Option<String> {
    std::env::var(format!("OPSKILLS_CONFIG_{key}")).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// A setting with several values. The default is for a setting that wasn't given at
/// all; one given empty is empty.
fn list(key: &str, default: &str) -> Vec<String> {
    std::env::var(format!("OPSKILLS_CONFIG_{key}")).unwrap_or_else(|_| default.to_string()).split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

/// An address the plugin may call: https, or plain http on this machine only (tests).
pub fn checked_address(what: &str, url: &str) -> Result<String, String> {
    let u = url.trim().trim_end_matches('/');
    let local = ["http://127.0.0.1", "http://localhost", "http://[::1]"].iter().any(|p| u == *p || u.starts_with(&format!("{p}:")) || u.starts_with(&format!("{p}/")));
    if u.starts_with("https://") && u.len() > 8 || local {
        Ok(u.to_string())
    } else {
        Err(format!("{what} {url:?} must start with https://."))
    }
}

fn run() -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(60))).http_status_as_error(false).max_redirects(0).build().into();
    let endpoint = match setting("ENDPOINT") {
        Some(e) => checked_address("The endpoint", &e)?,
        None => "https://compute.googleapis.com".to_string(),
    };
    let identity = auth::identity(&agent, setting("KEY").as_deref())?;
    let mut projects = list("PROJECTS", "");
    if projects.is_empty() {
        projects.extend(identity.project.clone());
    }
    if projects.is_empty() {
        return Err("Which project? Name at least one under Projects: this Google identity doesn't say which project it belongs to.".into());
    }
    let zones = list("ZONES", "");
    // "all" is every state: OpSkills gives a cleared setting its default again, so empty
    // can't say it.
    let mut states: Vec<String> = list("STATES", "RUNNING").iter().map(|s| s.to_uppercase()).collect();
    if states.iter().any(|s| s == "ALL") {
        states.clear();
    }
    let filter = setting("FILTER");

    // Every project at once; any failure fails the whole list, so no project's hosts vanish.
    let results: Vec<Result<Vec<compute::Instance>, String>> = std::thread::scope(|s| {
        let handles: Vec<_> = projects.iter().map(|p| s.spawn(|| compute::instances(&agent, &endpoint, &identity.token, p, filter.as_deref()))).collect();
        handles.into_iter().map(|h| h.join().unwrap_or_else(|_| Err("a project's query crashed".into()))).collect()
    });
    let mut instances = Vec::new();
    let mut errors = Vec::new();
    for r in results {
        match r {
            Ok(found) => instances.extend(found),
            Err(e) => errors.push(e),
        }
    }
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    instances.retain(|i| compute::in_zones(&i.zone, &zones) && (states.is_empty() || states.contains(&i.status)));
    instances.sort_by(|a, b| (&a.project, &a.zone, &a.name).cmp(&(&b.project, &b.zone, &b.name)));
    let options = mapping::Options {
        address: mapping::Address::parse(&setting("ADDRESS").unwrap_or_default())?,
        label_keys: list("LABEL_KEYS", ""),
        network_tags: setting("NETWORK_TAGS").as_deref() != Some("false"),
        extra_tags: list("EXTRA_TAGS", "gcp"),
    };
    let hosts = mapping::hosts(&instances, &options);
    if hosts.len() > MAX_HOSTS {
        return Err(format!("Found {} instances; OpSkills takes at most {MAX_HOSTS} from one source. Narrow the filter or split the projects over several sources.", hosts.len()));
    }
    serde_json::to_string(&serde_json::json!({ "hosts": hosts })).map_err(|e| e.to_string())
}

/// TLS with ring. ureq is built without a crypto provider of its own, because the one
/// its `rustls` feature picks (aws-lc-rs since ureq 3.6) needs a C compiler and cmake to
/// build. So the provider is named here, once, before the first request.
fn use_ring() {
    // rustls 0.23.48 marks its ring provider as deprecated, because ring has no
    // post-quantum key exchange. The plugins stay on ring: one static program each.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    // An error means a provider is already set, which is as good.
    let _ = provider.install_default();
}

fn main() -> ExitCode {
    use_ring();
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("opskills-gcp {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    match run() {
        Ok(doc) => {
            println!("{doc}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(checked_address("The endpoint", "https://compute.acme.example/").unwrap(), "https://compute.acme.example");
        assert_eq!(checked_address("The endpoint", "http://127.0.0.1:8085").unwrap(), "http://127.0.0.1:8085");
        assert!(checked_address("The endpoint", "http://compute.acme.example").unwrap_err().contains("https://"));
        assert!(checked_address("The endpoint", "http://127.0.0.1.evil.example").is_err());
        assert!(checked_address("The endpoint", "https://").is_err());
    }
}
