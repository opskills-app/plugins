//! OpSkills inventory plugin for Microsoft Azure: prints virtual machines as an OpSkills
//! hosts document. Settings come from OPSKILLS_CONFIG_* variables (see
//! opskills-plugin.toml); errors go to standard error with a non-zero exit, so OpSkills
//! keeps the last good hosts and shows why.

mod arm;
mod auth;
mod mapping;

use std::process::ExitCode;
use std::time::Duration;

/// OpSkills accepts at most this many hosts from one source.
const MAX_HOSTS: usize = 5000;
/// Subscriptions asked at once.
const AT_ONCE: usize = 8;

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

/// Where a cloud's Resource Manager and its sign-in are.
pub struct Cloud {
    pub manager: String,
    pub sign_in: String,
}

fn cloud(name: Option<&str>, endpoint: Option<&str>, sign_in: Option<&str>) -> Result<Cloud, String> {
    let (manager, login) = match name.unwrap_or("public") {
        "public" => ("https://management.azure.com", "https://login.microsoftonline.com"),
        "usgovernment" => ("https://management.usgovcloudapi.net", "https://login.microsoftonline.us"),
        "china" => ("https://management.chinacloudapi.cn", "https://login.chinacloudapi.cn"),
        other => return Err(format!("\"Cloud\" is {other:?}, which isn't public, usgovernment or china.")),
    };
    Ok(Cloud {
        manager: match endpoint {
            Some(e) => checked_address("The Resource Manager endpoint", e)?,
            None => manager.to_string(),
        },
        sign_in: match sign_in {
            Some(e) => checked_address("The sign-in endpoint", e)?,
            None => login.to_string(),
        },
    })
}

/// A location as Azure writes it in its answers: `West Europe` is `westeurope`.
fn location(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase()
}

/// The subscriptions to list: the ones named (by name or ID), or every one in use.
fn chosen(all: Vec<arm::Subscription>, wanted: &[String]) -> Result<Vec<arm::Subscription>, String> {
    if all.is_empty() {
        return Err("This account can't see any subscription. Give it the role Reader on the subscriptions it should list.".into());
    }
    if wanted.is_empty() {
        // A switched-off subscription holds nothing that runs.
        let live: Vec<_> = all.iter().filter(|s| !matches!(s.state.as_str(), "Disabled" | "Deleted")).cloned().collect();
        return if live.is_empty() { Err("Every subscription this account can see is switched off.".into()) } else { Ok(live) };
    }
    let mut out: Vec<arm::Subscription> = Vec::new();
    for w in wanted {
        let found: Vec<&arm::Subscription> = all.iter().filter(|s| s.id.eq_ignore_ascii_case(w) || s.name.to_lowercase() == w.to_lowercase()).collect();
        if found.is_empty() {
            let sees = all.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", ");
            return Err(format!("There is no subscription {w:?}, or this account can't see it. It sees: {sees}."));
        }
        for s in found {
            if !out.iter().any(|o| o.id == s.id) {
                out.push(s.clone());
            }
        }
    }
    Ok(out)
}

/// What a machine must have to be listed.
struct Wanted {
    resource_groups: Vec<String>,
    locations: Vec<String>,
    /// Empty: every state.
    states: Vec<String>,
    /// A tag's name, and its value when one is asked for.
    tags: Vec<(String, Option<String>)>,
}

impl Wanted {
    fn takes(&self, m: &arm::Machine) -> bool {
        (self.resource_groups.is_empty() || self.resource_groups.iter().any(|g| g.eq_ignore_ascii_case(&m.resource_group)))
            && (self.locations.is_empty() || self.locations.contains(&location(&m.location)))
            && (self.states.is_empty() || self.states.contains(&m.power_state))
            // Azure's tag names don't tell upper from lower case; their values do.
            && self.tags.iter().all(|(k, v)| m.tags.iter().any(|(name, value)| name.to_lowercase() == *k && v.as_ref().is_none_or(|v| v == value)))
    }
}

fn wanted_tags(list: &[String]) -> Vec<(String, Option<String>)> {
    list.iter()
        .map(|t| match t.split_once('=') {
            Some((k, v)) => (k.trim().to_lowercase(), Some(v.trim().to_string())),
            None => (t.trim().to_lowercase(), None),
        })
        .collect()
}

fn run() -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(60))).http_status_as_error(false).max_redirects(0).build().into();
    let cloud = cloud(setting("CLOUD").as_deref(), setting("ENDPOINT").as_deref(), setting("SIGN_IN_ENDPOINT").as_deref())?;
    let options = mapping::Options {
        address: mapping::Address::parse(&setting("ADDRESS").unwrap_or_default())?,
        tag_keys: list("TAG_KEYS", ""),
        extra_tags: list("EXTRA_TAGS", "azure"),
    };
    // "all" is every state: OpSkills gives a cleared setting its default again, so empty
    // can't say it.
    let mut states: Vec<String> = list("STATES", "running").iter().map(|s| s.to_lowercase()).collect();
    if states.iter().any(|s| s == "all") {
        states.clear();
    }
    let wanted = Wanted { resource_groups: list("RESOURCE_GROUPS", ""), locations: list("LOCATIONS", "").iter().map(|l| location(l)).collect(), states, tags: wanted_tags(&list("TAGS", "")) };

    let token = auth::token(&agent, &cloud, &auth::Given { tenant: setting("TENANT"), client_id: setting("CLIENT_ID"), client_secret: setting("CLIENT_SECRET") })?;
    let arm = arm::Arm { agent: &agent, endpoint: &cloud.manager, token: &token };
    let subscriptions = chosen(arm.subscriptions()?, &list("SUBSCRIPTIONS", ""))?;

    // Several subscriptions at once; any failure fails the whole list, so no
    // subscription's hosts vanish.
    let mut machines = Vec::new();
    let mut errors = Vec::new();
    for group in subscriptions.chunks(AT_ONCE) {
        let results: Vec<Result<Vec<arm::Machine>, String>> = std::thread::scope(|s| {
            let handles: Vec<_> = group.iter().map(|sub| s.spawn(|| arm.machines(sub))).collect();
            handles.into_iter().map(|h| h.join().unwrap_or_else(|_| Err("a subscription's query crashed".into()))).collect()
        });
        for r in results {
            match r {
                Ok(found) => machines.extend(found),
                Err(e) => errors.push(e),
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    machines.retain(|m| wanted.takes(m));
    machines.sort_by(|a, b| (&a.subscription, a.resource_group.to_lowercase(), &a.name).cmp(&(&b.subscription, b.resource_group.to_lowercase(), &b.name)));
    let hosts = mapping::hosts(&machines, &options);
    if hosts.len() > MAX_HOSTS {
        return Err(format!("Found {} machines; OpSkills takes at most {MAX_HOSTS} from one source. Narrow the filters or split the subscriptions over several sources.", hosts.len()));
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
        println!("opskills-azure {}", env!("CARGO_PKG_VERSION"));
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

    fn sub(id: &str, name: &str, state: &str) -> arm::Subscription {
        arm::Subscription { id: id.into(), name: name.into(), state: state.into() }
    }

    #[test]
    fn addresses_and_clouds() {
        assert_eq!(checked_address("The endpoint", "https://management.acme.example/").unwrap(), "https://management.acme.example");
        assert_eq!(checked_address("The endpoint", "http://127.0.0.1:8085").unwrap(), "http://127.0.0.1:8085");
        assert!(checked_address("The endpoint", "http://management.acme.example").unwrap_err().contains("https://"));
        assert!(checked_address("The endpoint", "http://127.0.0.1.evil.example").is_err());
        let c = cloud(None, None, None).unwrap();
        assert_eq!((c.manager.as_str(), c.sign_in.as_str()), ("https://management.azure.com", "https://login.microsoftonline.com"));
        let c = cloud(Some("usgovernment"), None, None).unwrap();
        assert_eq!((c.manager.as_str(), c.sign_in.as_str()), ("https://management.usgovcloudapi.net", "https://login.microsoftonline.us"));
        let c = cloud(Some("china"), Some("https://arm.acme.example/"), None).unwrap();
        assert_eq!((c.manager.as_str(), c.sign_in.as_str()), ("https://arm.acme.example", "https://login.chinacloudapi.cn"));
        assert!(cloud(Some("mars"), None, None).is_err());
        assert!(cloud(None, None, Some("http://login.acme.example")).is_err());
        assert_eq!(location("West Europe"), "westeurope");
    }

    #[test]
    fn which_subscriptions() {
        let all = vec![sub("1111", "Acme production", "Enabled"), sub("2222", "Acme staging", "Warned"), sub("3333", "Old", "Disabled")];
        let ids = |r: Result<Vec<arm::Subscription>, String>| r.unwrap().iter().map(|s| s.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(chosen(all.clone(), &[])), ["1111", "2222"]);
        assert_eq!(ids(chosen(all.clone(), &["acme STAGING".into(), "1111".into(), "2222".into()])), ["2222", "1111"]);
        assert_eq!(ids(chosen(all.clone(), &["Old".into()])), ["3333"], "a switched-off one when it is named");
        let e = chosen(all.clone(), &["Acme test".into()]).unwrap_err();
        assert!(e.contains("no subscription \"Acme test\"") && e.contains("Acme production, Acme staging, Old"), "{e}");
        assert!(chosen(vec![], &[]).unwrap_err().contains("can't see any subscription"));
        assert!(chosen(vec![sub("3333", "Old", "Disabled")], &[]).unwrap_err().contains("switched off"));
    }

    #[test]
    fn which_machines() {
        let m = arm::Machine {
            resource_group: "Shop".into(),
            location: "westeurope".into(),
            power_state: "running".into(),
            tags: [("Env".to_string(), "prod".to_string()), ("team".to_string(), "web".to_string())].into(),
            ..Default::default()
        };
        let w = |groups: &[&str], locations: &[&str], states: &[&str], tags: &[&str]| Wanted {
            resource_groups: groups.iter().map(|s| s.to_string()).collect(),
            locations: locations.iter().map(|s| location(s)).collect(),
            states: states.iter().map(|s| s.to_string()).collect(),
            tags: wanted_tags(&tags.iter().map(|s| s.to_string()).collect::<Vec<_>>()),
        };
        assert!(w(&[], &[], &[], &[]).takes(&m));
        assert!(w(&["shop"], &["West Europe"], &["running"], &["env=prod", "TEAM"]).takes(&m));
        assert!(!w(&["data"], &[], &[], &[]).takes(&m));
        assert!(!w(&[], &["eastus"], &[], &[]).takes(&m));
        assert!(!w(&[], &[], &["deallocated"], &[]).takes(&m));
        assert!(!w(&[], &[], &[], &["env=Prod"]).takes(&m), "a tag's value is exact");
        assert!(!w(&[], &[], &[], &["env=prod", "owner"]).takes(&m), "every tag must be there");
    }
}
