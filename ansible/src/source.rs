//! An inventory source: the hosts of an Ansible inventory on the OpSkills server, as
//! OpSkills hosts. Groups become tags, variables become attributes, and the address,
//! user and port Ansible would use for SSH are the ones OpSkills uses.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

use crate::ini::{self, Host, Inventory};
use crate::{program, setting};

/// Variables that say how Ansible connects, which OpSkills has its own fields or its
/// own ways for; and words in a name that mark a value as a secret. Neither becomes an
/// attribute.
const CONNECTION: &[&str] = &["ansible_host", "ansible_ssh_host", "ansible_user", "ansible_ssh_user", "ansible_port", "ansible_ssh_port", "ansible_connection"];
const SECRET_WORDS: &[&str] = &["pass", "secret", "token", "vault", "private_key", "credential", "api_key"];
/// OpSkills' own limits for what a source lists.
const MAX_ATTRIBUTES: usize = 50;
const BUILT_IN: &[&str] = &["tags", "name", "hostname", "os", "arch"];

/// An OpSkills tag from a group's name: lower case letters, digits, dashes, dots and
/// underscores, at most 40.
fn tag(group: &str) -> Option<String> {
    let t: String = group.trim().to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '-' }).collect();
    (!t.is_empty() && t.len() <= 40).then_some(t)
}

/// An OpSkills attribute name from a variable's name.
fn attribute(name: &str) -> Option<String> {
    let lower = name.trim().to_lowercase();
    if CONNECTION.contains(&lower.as_str()) || lower.starts_with("ansible_ssh_") || lower.starts_with("ansible_become") || SECRET_WORDS.iter().any(|w| lower.contains(w)) {
        return None;
    }
    let key: String = lower.chars().map(|c| if c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect();
    let key = key.trim_start_matches(|c: char| !c.is_ascii_alphanumeric()).to_string();
    (!key.is_empty() && key.len() <= 64 && !BUILT_IN.contains(&key.as_str())).then_some(key)
}

/// A host of the inventory as OpSkills' hosts document has it.
pub fn document_host(host: &Host) -> Value {
    let var = |names: &[&str]| names.iter().find_map(|n| host.vars.get(*n)).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    let mut tags: Vec<String> = host.groups.iter().filter_map(|g| tag(g)).collect();
    tags.dedup();
    let mut attributes: BTreeMap<String, String> = BTreeMap::new();
    for (name, value) in &host.vars {
        let value = value.trim();
        // An attribute is one line of at most 500 characters.
        if value.is_empty() || value.chars().count() > 500 || value.contains(['\n', '\r', '\0']) {
            continue;
        }
        if let Some(key) = attribute(name)
            && attributes.len() < MAX_ATTRIBUTES
        {
            attributes.insert(key, value.to_string());
        }
    }
    let mut doc = json!({ "name": host.name, "hostname": var(&["ansible_host", "ansible_ssh_host"]).unwrap_or_else(|| host.name.clone()), "tags": tags, "attributes": attributes });
    let mut ssh = serde_json::Map::new();
    if let Some(user) = var(&["ansible_user", "ansible_ssh_user"]) {
        ssh.insert("user".into(), json!(user));
    }
    if let Some(port) = var(&["ansible_port", "ansible_ssh_port"]).and_then(|p| p.parse::<u16>().ok()).filter(|p| *p > 0) {
        ssh.insert("port".into(), json!(port));
    }
    if !ssh.is_empty() {
        doc["ssh"] = Value::Object(ssh);
    }
    doc
}

/// What `ansible-inventory --list` printed, as an inventory. A host's variables there
/// already hold its groups' variables.
pub fn from_listing(text: &str) -> Result<Inventory, String> {
    let doc: Value = serde_json::from_str(text).map_err(|e| format!("ansible-inventory didn't print JSON: {e}"))?;
    let top = doc.as_object().ok_or("ansible-inventory didn't print an inventory")?;
    let mut inv = Inventory::default();
    let names = |v: Option<&Value>| v.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect::<Vec<_>>();
    for (name, body) in top.iter().filter(|(name, _)| name.as_str() != "_meta") {
        let group = inv.groups.entry(name.clone()).or_default();
        group.hosts.extend(names(body.get("hosts")));
        group.children.extend(names(body.get("children")));
        for host in names(body.get("hosts")) {
            inv.hosts.entry(host).or_default();
        }
    }
    if let Some(hostvars) = doc["_meta"]["hostvars"].as_object() {
        for (host, vars) in hostvars {
            let own = inv.hosts.entry(host.clone()).or_default();
            for (name, value) in vars.as_object().into_iter().flatten() {
                let text = match value {
                    Value::String(s) => s.clone(),
                    Value::Bool(_) | Value::Number(_) => value.to_string(),
                    _ => continue,
                };
                own.insert(name.clone(), text);
            }
        }
    }
    Ok(inv)
}

fn read_with_ansible(path: &str) -> Result<Inventory, String> {
    let ansible_inventory = program("ansible-inventory")?;
    let out = Command::new(&ansible_inventory)
        .args(["-i", path, "--list"])
        .env("ANSIBLE_NOCOLOR", "1")
        .env("ANSIBLE_INVENTORY_UNPARSED_FAILED", "True")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Could not start {}: {e}", ansible_inventory.display()))?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        let last: Vec<&str> = why.lines().filter(|l| !l.trim().is_empty()).collect();
        return Err(format!("ansible-inventory couldn't read {path}: {}", last[last.len().saturating_sub(3)..].join(" ")));
    }
    from_listing(&String::from_utf8_lossy(&out.stdout))
}

fn read_builtin(path: &str) -> Result<Inventory, String> {
    let file = Path::new(path);
    if file.is_dir() {
        return Err(format!("{path} is a folder. Without Ansible on the OpSkills server this reads one inventory file; install Ansible there to read a folder, or name a file."));
    }
    let text = std::fs::read_to_string(file).map_err(|e| format!("Could not read {path}: {e}"))?;
    if text.starts_with("#!") {
        return Err(format!("{path} is a program. Without Ansible on the OpSkills server this reads plain INI and YAML files; install Ansible there to read a dynamic inventory."));
    }
    let yaml = matches!(file.extension().and_then(|e| e.to_str()), Some("yml" | "yaml" | "json"));
    if yaml { ini::parse_yaml(&text) } else { ini::parse_ini(&text) }.map_err(|e| format!("{path}: {e}"))
}

pub fn run() -> Result<u8, String> {
    let path = setting("PATH").ok_or("Give the inventory's file or folder.")?;
    if !Path::new(&path).exists() {
        return Err(format!("There is no {path} on the OpSkills server."));
    }
    let inventory = match setting("READER").as_deref() {
        Some("ansible") => read_with_ansible(&path)?,
        Some("builtin") => read_builtin(&path)?,
        // Ansible reads everything it can read; without it, plain files still work.
        _ if program("ansible-inventory").is_ok() => read_with_ansible(&path)?,
        _ => read_builtin(&path)?,
    };
    let hosts: Vec<Value> = inventory.flatten().iter().filter(|h| !h.name.is_empty() && h.name.chars().count() <= 100).map(document_host).collect();
    println!("{}", json!({ "hosts": hosts }));
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_keep_what_opskills_can_use() {
        let inv = ini::parse_ini("[Web Servers]\nweb1 ansible_host=10.0.0.5 ansible_user=deploy ansible_port=2222 env=prod ansible_ssh_pass=hunter2 db_password=x API_Token=y Rack.Unit=12 name=taken motd='two words'\n[db]\ndb1\n").unwrap();
        let hosts = inv.flatten();
        let web = document_host(hosts.iter().find(|h| h.name == "web1").unwrap());
        assert_eq!(web, json!({"name": "web1", "hostname": "10.0.0.5", "tags": ["web-servers"], "attributes": {"env": "prod", "rack.unit": "12", "motd": "two words"}, "ssh": {"user": "deploy", "port": 2222}}));
        let db = document_host(hosts.iter().find(|h| h.name == "db1").unwrap());
        assert_eq!(db, json!({"name": "db1", "hostname": "db1", "tags": ["db"], "attributes": {}}));
    }

    #[test]
    fn ansibles_own_listing_is_read() {
        let listing = r#"{"_meta": {"hostvars": {"web1": {"ansible_host": "10.0.0.5", "env": "prod", "ports": [80, 443], "replicas": 3}, "db1": {}}},
            "all": {"children": ["ungrouped", "prod"]}, "prod": {"children": ["web", "db"]}, "web": {"hosts": ["web1"]}, "db": {"hosts": ["db1"]}, "ungrouped": {"hosts": ["mail"]}}"#;
        let hosts = from_listing(listing).unwrap().flatten();
        assert_eq!(hosts.iter().map(|h| (h.name.as_str(), h.groups.join(","))).collect::<Vec<_>>(), [("db1", "db,prod".to_string()), ("mail", String::new()), ("web1", "prod,web".to_string())]);
        let web = hosts.iter().find(|h| h.name == "web1").unwrap();
        assert_eq!((web.vars["env"].as_str(), web.vars["replicas"].as_str(), web.vars.contains_key("ports")), ("prod", "3", false));
        assert!(from_listing("not json").is_err());
    }
}
