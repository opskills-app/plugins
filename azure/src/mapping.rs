//! Azure virtual machines to OpSkills hosts, cleaned so OpSkills always accepts the
//! document.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::arm::Machine;

/// The machine address SSH connects to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Address {
    PrivateIp,
    PublicIp,
    /// The DNS name of the public address, when it has a label.
    PublicDns,
}

impl Address {
    pub fn parse(s: &str) -> Result<Address, String> {
        Ok(match s.trim() {
            "" | "private_ip" => Address::PrivateIp,
            "public_ip" => Address::PublicIp,
            "public_dns" => Address::PublicDns,
            other => return Err(format!("\"Connect to\" is {other:?}, which isn't private_ip, public_ip or public_dns.")),
        })
    }
}

pub struct Options {
    pub address: Address,
    /// Azure tag names whose values become OpSkills tags.
    pub tag_keys: Vec<String>,
    /// Tags for every machine.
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
/// Azure tags that set how OpSkills connects over SSH.
const SSH_USER_TAG: &str = "opskills:ssh-user";
const SSH_PORT_TAG: &str = "opskills:ssh-port";

fn one_line(s: &str, max: usize) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().trim().chars().take(max).collect::<String>().trim().to_string()
}

/// A tag OpSkills accepts: lowercase letters, digits, `-`, `_`, `.`, at most 40.
fn clean_tag(s: &str) -> Option<String> {
    let t: String = s.trim().to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '-' }).collect();
    let t = t.trim_matches('-').chars().take(MAX_TAG_LEN).collect::<String>();
    (!t.is_empty()).then_some(t)
}

/// An attribute key OpSkills accepts, from an Azure tag's name.
fn clean_key(s: &str) -> Option<String> {
    let k: String = s.trim().to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '-' }).collect();
    let k = k.trim_start_matches(|c: char| !c.is_ascii_alphanumeric()).chars().take(MAX_KEY).collect::<String>();
    if k.is_empty() {
        return None;
    }
    Some(if BUILT_IN.contains(&k.as_str()) { format!("tag.{k}") } else { k })
}

fn ssh_user_ok(u: &str) -> bool {
    !u.is_empty() && u.len() <= 64 && !u.starts_with('-') && u.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

fn address_ok(a: &str) -> bool {
    !a.is_empty() && a.len() <= 255 && !a.starts_with('-') && a.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '%'))
}

/// An Azure tag of a machine, by name. Azure's tag names don't tell upper from lower case.
fn tag<'a>(m: &'a Machine, name: &str) -> Option<&'a str> {
    m.tags.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

/// The hosts document for `machines`.
pub fn hosts(machines: &[Machine], o: &Options) -> Vec<Value> {
    // Names must be unique in a source, and two resource groups or subscriptions can each
    // have a web-1: a repeated name gets its resource group, and its subscription too
    // when that still isn't enough.
    let mut by_name: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_name_group: BTreeMap<(String, String), usize> = BTreeMap::new();
    for m in machines {
        *by_name.entry(m.name.to_lowercase()).or_default() += 1;
        *by_name_group.entry((m.name.to_lowercase(), m.resource_group.to_lowercase())).or_default() += 1;
    }
    let mut out = Vec::with_capacity(machines.len());
    for m in machines {
        if m.name.is_empty() {
            continue;
        }
        let name = if by_name[&m.name.to_lowercase()] == 1 {
            m.name.clone()
        } else if by_name_group[&(m.name.to_lowercase(), m.resource_group.to_lowercase())] == 1 {
            format!("{} ({})", m.name, m.resource_group)
        } else {
            format!("{} ({}, {})", m.name, if m.subscription.is_empty() { &m.subscription_id } else { &m.subscription }, m.resource_group)
        };
        let name = one_line(&name, MAX_NAME);

        let mut tags: Vec<String> = Vec::new();
        let tag_values = o.tag_keys.iter().filter_map(|k| tag(m, k)).flat_map(|v| v.split(','));
        for t in o.extra_tags.iter().map(String::as_str).chain(tag_values).filter_map(clean_tag) {
            if !tags.contains(&t) && tags.len() < MAX_TAGS {
                tags.push(t);
            }
        }

        let facts = [
            ("azure.subscription", m.subscription.as_str()),
            ("azure.subscription_id", m.subscription_id.as_str()),
            ("azure.resource_group", m.resource_group.as_str()),
            ("azure.location", m.location.as_str()),
            ("azure.zone", m.zone.as_str()),
            ("azure.vm_id", m.vm_id.as_str()),
            ("azure.vm_size", m.size.as_str()),
            ("azure.power_state", m.power_state.as_str()),
            ("azure.private_ip", m.private_ip.as_str()),
            ("azure.public_ip", m.public_ip.as_str()),
            ("azure.public_dns", m.public_dns.as_str()),
            ("azure.virtual_network", m.network.as_str()),
            ("azure.subnet", m.subnet.as_str()),
            ("azure.os_type", m.os_type.as_str()),
            ("azure.image", m.image.as_str()),
            ("azure.created", m.created.as_str()),
            ("azure.spot", if m.spot { "true" } else { "" }),
        ];
        let mut attrs: BTreeMap<String, String> = BTreeMap::new();
        for (k, v) in facts {
            let v = one_line(v, MAX_VALUE);
            if !v.is_empty() {
                attrs.insert(k.to_string(), v);
            }
        }
        for (k, v) in &m.tags {
            if attrs.len() >= MAX_ATTRIBUTES {
                break;
            }
            // Tags for OpSkills itself, and the ones Azure's portal keeps for its own use.
            let lower = k.to_lowercase();
            if lower.starts_with("opskills:") || lower.starts_with("hidden-") {
                continue;
            }
            if let Some(key) = clean_key(k)
                && !attrs.contains_key(&key)
            {
                attrs.insert(key, one_line(v, MAX_VALUE));
            }
        }

        let mut host = json!({ "name": name, "tags": tags, "attributes": attrs });
        // What the machine calls itself: its computer name, or its name.
        let hostname = if m.computer_name.is_empty() { m.name.as_str() } else { m.computer_name.as_str() };
        host["hostname"] = json!(one_line(hostname, 255));
        let connect = match o.address {
            Address::PrivateIp => m.private_ip.as_str(),
            Address::PublicIp => m.public_ip.as_str(),
            // A public address without a DNS label still has the address itself.
            Address::PublicDns => [m.public_dns.as_str(), m.public_ip.as_str()].into_iter().find(|a| !a.is_empty()).unwrap_or(""),
        };
        let mut ssh = serde_json::Map::new();
        if address_ok(connect) {
            ssh.insert("address".into(), json!(connect));
        }
        if let Some(u) = tag(m, SSH_USER_TAG).map(|u| u.trim()).filter(|u| ssh_user_ok(u)) {
            ssh.insert("user".into(), json!(u));
        }
        if let Some(p) = tag(m, SSH_PORT_TAG).and_then(|p| p.trim().parse::<u16>().ok()).filter(|p| *p > 0) {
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

    fn machine(subscription: &str, group: &str, name: &str, tags: &[(&str, &str)]) -> Machine {
        Machine {
            subscription: subscription.into(),
            subscription_id: "1111".into(),
            resource_group: group.into(),
            name: name.into(),
            location: "westeurope".into(),
            size: "Standard_B1s".into(),
            power_state: "running".into(),
            tags: tags.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            computer_name: name.into(),
            os_type: "Linux".into(),
            private_ip: "10.1.0.4".into(),
            public_ip: "203.0.113.20".into(),
            public_dns: "acme-web-1.westeurope.cloudapp.azure.com".into(),
            ..Default::default()
        }
    }

    fn options(address: Address) -> Options {
        Options { address, tag_keys: vec!["role".into()], extra_tags: vec!["azure".into()] }
    }

    #[test]
    fn machines_become_hosts() {
        let list = [machine("Acme production", "shop", "web-1", &[("Role", "web, API"), ("env", "prod"), ("OS", "ubuntu"), ("opskills:ssh-user", "deploy"), ("Opskills:SSH-Port", "2222"), ("hidden-title", "Web one")])];
        let h = &hosts(&list, &options(Address::PrivateIp))[0];
        assert_eq!((h["name"].as_str(), h["hostname"].as_str()), (Some("web-1"), Some("web-1")));
        assert_eq!(h["tags"], json!(["azure", "web", "api"]));
        let a = &h["attributes"];
        assert_eq!((a["azure.subscription"].as_str(), a["azure.resource_group"].as_str(), a["azure.location"].as_str()), (Some("Acme production"), Some("shop"), Some("westeurope")));
        assert_eq!((a["env"].as_str(), a["tag.os"].as_str(), a["role"].as_str(), a["azure.power_state"].as_str()), (Some("prod"), Some("ubuntu"), Some("web, API"), Some("running")));
        assert!(a.get("opskills-ssh-user").is_none() && a.get("hidden-title").is_none() && a.get("azure.spot").is_none() && a.get("azure.zone").is_none());
        assert_eq!(h["ssh"], json!({"address": "10.1.0.4", "user": "deploy", "port": 2222}));
        assert_eq!(hosts(&list, &options(Address::PublicIp))[0]["ssh"]["address"], "203.0.113.20");
        assert_eq!(hosts(&list, &options(Address::PublicDns))[0]["ssh"]["address"], "acme-web-1.westeurope.cloudapp.azure.com");
        let mut no_label = list[0].clone();
        no_label.public_dns = String::new();
        assert_eq!(hosts(&[no_label], &options(Address::PublicDns))[0]["ssh"]["address"], "203.0.113.20");
        let quiet = Options { address: Address::PrivateIp, tag_keys: vec![], extra_tags: vec![] };
        assert_eq!(hosts(&list, &quiet)[0]["tags"], json!([]));
        assert!(Address::parse("ipv6").is_err());
    }

    #[test]
    fn names_stay_unique_and_limits_hold() {
        let list = [
            machine("Acme production", "shop", "web-1", &[]),
            machine("Acme production", "Shop-US", "WEB-1", &[]),
            machine("Acme production", "data", "db-1", &[]),
            machine("Acme production", "apps", "app", &[]),
            machine("Acme staging", "apps", "app", &[]),
            machine("Acme production", "data", "", &[]),
        ];
        let names: Vec<String> = hosts(&list, &options(Address::PrivateIp)).iter().map(|h| h["name"].as_str().unwrap().to_string()).collect();
        assert_eq!(names, ["web-1 (shop)", "WEB-1 (Shop-US)", "db-1", "app (Acme production, apps)", "app (Acme staging, apps)"]);

        let many: Vec<(String, String)> = (0..70).map(|n| (format!("tag-{n:02}"), "v\nw".to_string())).collect();
        let tags: Vec<(&str, &str)> = many.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let mut big = machine("s", "g", "big", &tags);
        big.private_ip = String::new();
        big.public_ip = String::new();
        big.public_dns = String::new();
        let h = &hosts(&[big], &options(Address::PublicDns))[0];
        assert_eq!(h["attributes"].as_object().unwrap().len(), 50);
        assert!(h["attributes"].as_object().unwrap().values().all(|v| !v.as_str().unwrap().contains('\n')));
        assert!(h.get("ssh").is_none(), "no address, no SSH settings");
    }
}
