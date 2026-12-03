//! Compute Engine instances to OpSkills hosts, cleaned so OpSkills always accepts the
//! document.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::compute::Instance;

/// The instance address SSH connects to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Address {
    InternalIp,
    ExternalIp,
    /// The name Google's own DNS gives it inside its network.
    InternalDns,
}

impl Address {
    pub fn parse(s: &str) -> Result<Address, String> {
        Ok(match s.trim() {
            "" | "internal_ip" => Address::InternalIp,
            "external_ip" => Address::ExternalIp,
            "internal_dns" => Address::InternalDns,
            other => return Err(format!("\"Connect to\" is {other:?}, which isn't internal_ip, external_ip or internal_dns.")),
        })
    }
}

pub struct Options {
    pub address: Address,
    /// Label keys whose values become OpSkills tags.
    pub label_keys: Vec<String>,
    /// Whether an instance's network tags become OpSkills tags.
    pub network_tags: bool,
    /// Tags for every instance.
    pub extra_tags: Vec<String>,
}

/// OpSkills' limits (see its inventory guide).
const MAX_NAME: usize = 100;
const MAX_TAGS: usize = 20;
const MAX_TAG_LEN: usize = 40;
const MAX_ATTRIBUTES: usize = 50;
const MAX_KEY: usize = 64;
const MAX_VALUE: usize = 500;
const BUILT_IN: &[&str] = &["tags", "name", "hostname", "os", "arch"];
/// Labels that set how OpSkills connects over SSH. (A label's key can't have a colon.)
const SSH_USER_LABEL: &str = "opskills-ssh-user";
const SSH_PORT_LABEL: &str = "opskills-ssh-port";

fn one_line(s: &str, max: usize) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().trim().chars().take(max).collect::<String>().trim().to_string()
}

/// A tag OpSkills accepts: lowercase letters, digits, `-`, `_`, `.`, at most 40.
fn clean_tag(s: &str) -> Option<String> {
    let t: String = s.trim().to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '-' }).collect();
    let t = t.trim_matches('-').chars().take(MAX_TAG_LEN).collect::<String>();
    (!t.is_empty()).then_some(t)
}

/// An attribute key OpSkills accepts, from a label's key.
fn clean_key(s: &str) -> Option<String> {
    let k: String = s.trim().to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '-' }).collect();
    let k = k.trim_start_matches(|c: char| !c.is_ascii_alphanumeric()).chars().take(MAX_KEY).collect::<String>();
    if k.is_empty() {
        return None;
    }
    Some(if BUILT_IN.contains(&k.as_str()) { format!("label.{k}") } else { k })
}

fn ssh_user_ok(u: &str) -> bool {
    !u.is_empty() && u.len() <= 64 && !u.starts_with('-') && u.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

fn address_ok(a: &str) -> bool {
    !a.is_empty() && a.len() <= 255 && !a.starts_with('-') && a.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '%'))
}

/// The region of a zone: `europe-west1` of `europe-west1-b`.
fn region(zone: &str) -> &str {
    zone.rsplit_once('-').map(|(r, _)| r).unwrap_or(zone)
}

/// The hosts document for `instances`.
pub fn hosts(instances: &[Instance], o: &Options) -> Vec<Value> {
    // Names must be unique in a source, and two zones or projects can each have a web-1:
    // a repeated name gets its zone, and its project too when that still isn't enough.
    let mut by_name: BTreeMap<&str, usize> = BTreeMap::new();
    let mut by_name_zone: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for i in instances {
        *by_name.entry(i.name.as_str()).or_default() += 1;
        *by_name_zone.entry((i.name.as_str(), i.zone.as_str())).or_default() += 1;
    }
    let mut out = Vec::with_capacity(instances.len());
    for i in instances {
        if i.name.is_empty() {
            continue;
        }
        let name = if by_name[i.name.as_str()] == 1 {
            i.name.clone()
        } else if by_name_zone[&(i.name.as_str(), i.zone.as_str())] == 1 {
            format!("{} ({})", i.name, i.zone)
        } else {
            format!("{} ({}, {})", i.name, i.project, i.zone)
        };
        let name = one_line(&name, MAX_NAME);

        let mut tags: Vec<String> = Vec::new();
        let label_values = o.label_keys.iter().filter_map(|k| i.labels.get(k)).flat_map(|v| v.split(','));
        let network = i.network_tags.iter().map(String::as_str).filter(|_| o.network_tags);
        for t in o.extra_tags.iter().map(String::as_str).chain(label_values).chain(network).filter_map(clean_tag) {
            if !tags.contains(&t) && tags.len() < MAX_TAGS {
                tags.push(t);
            }
        }

        let internal_dns = format!("{}.{}.c.{}.internal", i.name, i.zone, i.project);
        let facts = [
            ("gcp.project", i.project.as_str()),
            ("gcp.zone", i.zone.as_str()),
            ("gcp.region", region(&i.zone)),
            ("gcp.instance_id", i.id.as_str()),
            ("gcp.machine_type", i.machine_type.as_str()),
            ("gcp.status", i.status.as_str()),
            ("gcp.internal_ip", i.internal_ip.as_str()),
            ("gcp.external_ip", i.external_ip.as_str()),
            ("gcp.internal_dns", internal_dns.as_str()),
            ("gcp.network", i.network.as_str()),
            ("gcp.subnetwork", i.subnetwork.as_str()),
            ("gcp.cpu_platform", i.cpu_platform.as_str()),
            ("gcp.created", i.created.as_str()),
            ("gcp.spot", if i.spot { "true" } else { "" }),
        ];
        let mut attrs: BTreeMap<String, String> = BTreeMap::new();
        for (k, v) in facts {
            let v = one_line(v, MAX_VALUE);
            if !v.is_empty() {
                attrs.insert(k.to_string(), v);
            }
        }
        for (k, v) in &i.labels {
            if attrs.len() >= MAX_ATTRIBUTES {
                break;
            }
            if k.starts_with("opskills-") {
                continue;
            }
            if let Some(key) = clean_key(k)
                && !attrs.contains_key(&key)
            {
                attrs.insert(key, one_line(v, MAX_VALUE));
            }
        }

        let mut host = json!({ "name": name, "tags": tags, "attributes": attrs });
        // What the machine calls itself: the host name it was given, or its name.
        let hostname = if i.hostname.is_empty() { i.name.as_str() } else { i.hostname.as_str() };
        host["hostname"] = json!(one_line(hostname, 255));
        let connect = match o.address {
            Address::InternalIp => i.internal_ip.as_str(),
            Address::ExternalIp => i.external_ip.as_str(),
            Address::InternalDns => internal_dns.as_str(),
        };
        let mut ssh = serde_json::Map::new();
        if address_ok(connect) {
            ssh.insert("address".into(), json!(connect));
        }
        if let Some(u) = i.labels.get(SSH_USER_LABEL).map(|u| u.trim()).filter(|u| ssh_user_ok(u)) {
            ssh.insert("user".into(), json!(u));
        }
        if let Some(p) = i.labels.get(SSH_PORT_LABEL).and_then(|p| p.trim().parse::<u16>().ok()).filter(|p| *p > 0) {
            ssh.insert("port".into(), json!(p));
        }
        if !ssh.is_empty() {
            host["ssh"] = Value::Object(ssh);
        }
        out.push(host);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn instance(project: &str, zone: &str, name: &str, labels: &[(&str, &str)]) -> Instance {
        Instance {
            project: project.into(),
            name: name.into(),
            id: "42".into(),
            zone: zone.into(),
            status: "RUNNING".into(),
            machine_type: "e2-small".into(),
            labels: labels.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            network_tags: vec!["http-server".into()],
            internal_ip: "10.132.0.5".into(),
            external_ip: "203.0.113.20".into(),
            ..Default::default()
        }
    }

    fn options(address: Address) -> Options {
        Options { address, label_keys: vec!["role".into()], network_tags: true, extra_tags: vec!["gcp".into()] }
    }

    #[test]
    fn instances_become_hosts() {
        let list = [instance("acme-prod", "europe-west1-b", "web-1", &[("role", "web,api"), ("env", "prod"), ("os", "debian"), ("opskills-ssh-user", "deploy"), ("opskills-ssh-port", "2222")])];
        let h = &hosts(&list, &options(Address::InternalIp))[0];
        assert_eq!((h["name"].as_str(), h["hostname"].as_str()), (Some("web-1"), Some("web-1")));
        assert_eq!(h["tags"], json!(["gcp", "web", "api", "http-server"]));
        let a = &h["attributes"];
        assert_eq!((a["gcp.project"].as_str(), a["gcp.zone"].as_str(), a["gcp.region"].as_str()), (Some("acme-prod"), Some("europe-west1-b"), Some("europe-west1")));
        assert_eq!((a["env"].as_str(), a["label.os"].as_str(), a["gcp.internal_dns"].as_str()), (Some("prod"), Some("debian"), Some("web-1.europe-west1-b.c.acme-prod.internal")));
        assert!(a.get("opskills-ssh-user").is_none() && a.get("gcp.spot").is_none());
        assert_eq!(h["ssh"], json!({"address": "10.132.0.5", "user": "deploy", "port": 2222}));
        assert_eq!(hosts(&list, &options(Address::ExternalIp))[0]["ssh"]["address"], "203.0.113.20");
        assert_eq!(hosts(&list, &options(Address::InternalDns))[0]["ssh"]["address"], "web-1.europe-west1-b.c.acme-prod.internal");
        let quiet = Options { address: Address::InternalIp, label_keys: vec![], network_tags: false, extra_tags: vec![] };
        assert_eq!(hosts(&list, &quiet)[0]["tags"], json!([]));
        assert!(Address::parse("ipv6").is_err());
    }

    #[test]
    fn names_stay_unique_and_limits_hold() {
        let list = [
            instance("acme-prod", "europe-west1-b", "web-1", &[]),
            instance("acme-prod", "us-east1-c", "web-1", &[]),
            instance("acme-prod", "us-east1-c", "db-1", &[]),
            instance("acme-prod", "asia-east1-a", "app", &[]),
            instance("acme-stage", "asia-east1-a", "app", &[]),
            instance("acme-prod", "us-east1-c", "", &[]),
        ];
        let names: Vec<String> = hosts(&list, &options(Address::InternalIp)).iter().map(|h| h["name"].as_str().unwrap().to_string()).collect();
        assert_eq!(names, ["web-1 (europe-west1-b)", "web-1 (us-east1-c)", "db-1", "app (acme-prod, asia-east1-a)", "app (acme-stage, asia-east1-a)"]);

        let many: Vec<(String, String)> = (0..70).map(|n| (format!("label-{n:02}"), "v\nw".to_string())).collect();
        let labels: Vec<(&str, &str)> = many.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let mut big = instance("p", "z-a", "big", &labels);
        big.internal_ip = String::new();
        big.external_ip = String::new();
        let h = &hosts(&[big], &options(Address::InternalIp))[0];
        assert_eq!(h["attributes"].as_object().unwrap().len(), 50);
        assert!(h["attributes"].as_object().unwrap().values().all(|v| !v.as_str().unwrap().contains('\n')));
        assert!(h.get("ssh").is_none(), "no address, no SSH settings");
    }
}
