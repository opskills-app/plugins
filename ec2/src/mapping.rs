//! EC2 instances to OpSkills hosts, cleaned so OpSkills always accepts the document.

use std::collections::{BTreeMap, HashSet};

use serde_json::{Value, json};

use crate::xml::Instance;

/// The instance address SSH connects to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Address {
    PrivateIp,
    PrivateDns,
    PublicIp,
    PublicDns,
}

impl Address {
    pub fn parse(s: &str) -> Result<Address, String> {
        Ok(match s.trim() {
            "" | "private_ip" => Address::PrivateIp,
            "private_dns" => Address::PrivateDns,
            "public_ip" => Address::PublicIp,
            "public_dns" => Address::PublicDns,
            other => return Err(format!("ADDRESS {other:?} isn't private_ip, private_dns, public_ip or public_dns.")),
        })
    }
}

pub struct Options {
    pub address: Address,
    /// AWS tag keys whose values become OpSkills tags.
    pub tag_keys: Vec<String>,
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
/// AWS tags that set how OpSkills connects over SSH.
const SSH_USER_TAG: &str = "opskills:ssh-user";
const SSH_PORT_TAG: &str = "opskills:ssh-port";

fn one_line(s: &str, max: usize) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().trim().chars().take(max).collect::<String>().trim().to_string()
}

/// A tag OpSkills accepts: lowercase letters, digits, `-`, `_`, `.`, at most 40.
pub fn clean_tag(s: &str) -> Option<String> {
    let t: String = s.trim().to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '-' }).collect();
    let t = t.trim_matches('-').chars().take(MAX_TAG_LEN).collect::<String>();
    (!t.is_empty()).then_some(t)
}

/// An attribute key OpSkills accepts, from an AWS tag key: `Environment` is `environment`,
/// `aws:cloudformation:stack-name` is `aws.cloudformation.stack-name`.
pub fn clean_key(s: &str) -> Option<String> {
    let k: String = s
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'a'..='z' | '0'..='9' | '.' | '-' | '_' => c,
            ':' | '/' => '.',
            _ => '-',
        })
        .collect();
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

/// The hosts document for `instances`.
pub fn hosts(instances: &[Instance], o: &Options) -> Vec<Value> {
    // Names must be unique in a source: a repeated Name gets its instance ID.
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let base_name = |i: &Instance| {
        let n = one_line(i.tags.get("Name").map(String::as_str).unwrap_or(""), MAX_NAME);
        if n.is_empty() { i.id.clone() } else { n }
    };
    for i in instances {
        *counts.entry(base_name(i).to_lowercase()).or_default() += 1;
    }
    let mut used: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for i in instances {
        let mut name = base_name(i);
        if counts[&name.to_lowercase()] > 1 && name != i.id {
            let suffix = format!(" ({})", i.id);
            name = format!("{}{suffix}", name.chars().take(MAX_NAME - suffix.chars().count()).collect::<String>().trim());
        }
        if !used.insert(name.to_lowercase()) {
            continue;
        }
        let hostname = [&i.private_dns, &i.private_ip].into_iter().map(|s| s.trim()).find(|s| address_ok(s)).unwrap_or("").to_string();

        let mut tags: Vec<String> = Vec::new();
        let tag_values = o.tag_keys.iter().filter_map(|k| i.tags.get(k)).flat_map(|v| v.split(','));
        for t in o.extra_tags.iter().map(String::as_str).chain(tag_values).filter_map(clean_tag) {
            if !tags.contains(&t) && tags.len() < MAX_TAGS {
                tags.push(t);
            }
        }

        let mut attrs: BTreeMap<String, String> = BTreeMap::new();
        let facts = [
            ("ec2.instance_id", &i.id),
            ("ec2.instance_type", &i.instance_type),
            ("ec2.state", &i.state),
            ("ec2.region", &i.region),
            ("ec2.az", &i.az),
            ("ec2.vpc_id", &i.vpc_id),
            ("ec2.subnet_id", &i.subnet_id),
            ("ec2.image_id", &i.image_id),
            ("ec2.private_ip", &i.private_ip),
            ("ec2.public_ip", &i.public_ip),
            ("ec2.private_dns", &i.private_dns),
            ("ec2.public_dns", &i.public_dns),
            ("ec2.platform", &i.platform),
            ("ec2.arch", &i.arch),
        ];
        for (k, v) in facts {
            let v = one_line(v, MAX_VALUE);
            if !v.is_empty() {
                attrs.insert(k.to_string(), v);
            }
        }
        for (k, v) in &i.tags {
            if attrs.len() >= MAX_ATTRIBUTES {
                break;
            }
            if k == "Name" || k.starts_with("opskills:") {
                continue;
            }
            if let Some(key) = clean_key(k)
                && !attrs.contains_key(&key)
            {
                attrs.insert(key, one_line(v, MAX_VALUE));
            }
        }

        let mut host = json!({ "name": name, "tags": tags, "attributes": attrs });
        if !hostname.is_empty() {
            host["hostname"] = json!(hostname);
        }
        let candidates: &[&String] = match o.address {
            Address::PrivateIp => &[&i.private_ip, &i.private_dns],
            Address::PrivateDns => &[&i.private_dns, &i.private_ip],
            Address::PublicIp => &[&i.public_ip, &i.public_dns],
            Address::PublicDns => &[&i.public_dns, &i.public_ip],
        };
        let mut ssh = serde_json::Map::new();
        if let Some(a) = candidates.iter().map(|s| s.trim()).find(|s| address_ok(s)) {
            ssh.insert("address".into(), json!(a));
        }
        if let Some(u) = i.tags.get(SSH_USER_TAG).map(|u| u.trim()).filter(|u| ssh_user_ok(u)) {
            ssh.insert("user".into(), json!(u));
        }
        if let Some(p) = i.tags.get(SSH_PORT_TAG).and_then(|p| p.trim().parse::<u16>().ok()).filter(|p| *p > 0) {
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

    fn instance(id: &str, name: Option<&str>, tags: &[(&str, &str)]) -> Instance {
        let mut t: BTreeMap<String, String> = tags.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        if let Some(n) = name {
            t.insert("Name".into(), n.into());
        }
        Instance {
            id: id.into(),
            state: "running".into(),
            instance_type: "t3.micro".into(),
            private_dns: format!("ip-10-0-0-{}.ec2.internal", id.len()),
            private_ip: "10.0.0.5".into(),
            public_ip: "203.0.113.7".into(),
            region: "us-east-1".into(),
            tags: t,
            ..Default::default()
        }
    }

    fn opts() -> Options {
        Options { address: Address::PrivateIp, tag_keys: vec!["Role".into()], extra_tags: vec!["ec2".into()] }
    }

    #[test]
    fn instances_become_hosts() {
        let list = [instance("i-0aaa", Some("web-1"), &[("Role", "web, API"), ("Environment", "prod"), ("aws:cloudformation:stack-name", "shop"), ("OS", "linux"), ("opskills:ssh-user", "ubuntu"), ("opskills:ssh-port", "2222")])];
        let h = &hosts(&list, &opts())[0];
        assert_eq!(h["name"], "web-1");
        assert_eq!(h["hostname"], "ip-10-0-0-6.ec2.internal");
        assert_eq!(h["tags"], json!(["ec2", "web", "api"]));
        assert_eq!(h["attributes"]["environment"], "prod");
        assert_eq!(h["attributes"]["aws.cloudformation.stack-name"], "shop");
        assert_eq!(h["attributes"]["tag.os"], "linux", "a built-in name gets a prefix");
        assert_eq!(h["attributes"]["ec2.instance_id"], "i-0aaa");
        assert!(h["attributes"].get("name").is_none() && h["attributes"].get("opskills.ssh-user").is_none());
        assert_eq!(h["ssh"], json!({"address": "10.0.0.5", "user": "ubuntu", "port": 2222}));
    }

    #[test]
    fn names_are_unique_and_everything_fits_the_limits() {
        let many: Vec<(String, String)> = (0..80).map(|n| (format!("Key{n}"), "v\nw".to_string())).collect();
        let tags: Vec<(&str, &str)> = many.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let list = [instance("i-1", Some("app"), &tags), instance("i-2", Some("APP"), &[("Role", &"x".repeat(60))]), instance("i-3", None, &[])];
        let h = hosts(&list, &Options { address: Address::PublicIp, ..opts() });
        assert_eq!(h.iter().map(|h| h["name"].as_str().unwrap()).collect::<Vec<_>>(), ["app (i-1)", "APP (i-2)", "i-3"]);
        assert_eq!(h[0]["attributes"].as_object().unwrap().len(), 50);
        assert!(h[0]["attributes"].as_object().unwrap().values().all(|v| !v.as_str().unwrap().contains('\n')));
        assert_eq!(h[1]["tags"][1].as_str().unwrap().len(), 40);
        assert_eq!(h[0]["ssh"]["address"], "203.0.113.7");
        assert_eq!(clean_key("--Team Name"), Some("team-name".into()));
        assert_eq!(clean_tag("  !!  "), None);
    }
}
