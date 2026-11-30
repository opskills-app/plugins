//! The inventory a step gives Ansible: the hosts OpSkills lets the step reach, each
//! reached through OpSkills, with its tags as groups and its attributes as variables.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

/// A host of the step's document, as Ansible will know it.
pub struct Named {
    pub id: String,
    /// Its name in the inventory: its OpSkills name, made safe for Ansible.
    pub name: String,
}

/// A name Ansible takes for a host: letters, digits, dots, dashes and underscores.
fn host_name(name: &str) -> String {
    let safe: String = name.trim().chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '-' }).collect();
    safe.trim_matches('-').to_string()
}

/// A name Ansible takes for a group or a variable: letters, digits and underscores, not
/// starting with a digit.
pub fn identifier(name: &str) -> String {
    let mut safe: String = name.trim().chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
    if safe.starts_with(|c: char| c.is_ascii_digit()) {
        safe.insert(0, '_');
    }
    safe
}

/// Names Ansible keeps for itself, which a host's attributes can't take.
const RESERVED: &[&str] = &["hostvars", "group_names", "groups", "environment", "inventory_hostname", "inventory_hostname_short", "inventory_dir", "inventory_file", "omit", "play_hosts", "ansible_play_hosts", "role_path", "playbook_dir"];

/// The inventory for `hosts` (the `reach` list of the step's document, or its `hosts`),
/// in Ansible's YAML inventory layout written as JSON, and what each host is called in it.
pub fn build(hosts: &[Value]) -> (Value, Vec<Named>) {
    let mut named: Vec<Named> = Vec::new();
    let mut taken: BTreeSet<String> = BTreeSet::new();
    let mut all_hosts = Map::new();
    let mut groups: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    for host in hosts {
        let id = host["id"].as_str().unwrap_or_default().to_string();
        let shown = host["name"].as_str().unwrap_or_default();
        // Two hosts can't share a name in an inventory: a later one gets a number.
        let base = Some(host_name(shown)).filter(|n| !n.is_empty()).unwrap_or_else(|| host_name(&id));
        let mut name = base.clone();
        let mut n = 2;
        while !taken.insert(name.clone()) {
            name = format!("{base}-{n}");
            n += 1;
        }
        let mut vars = Map::new();
        if let Some(attributes) = host["attributes"].as_object() {
            for (key, value) in attributes {
                let key = identifier(key);
                if !key.is_empty() && !RESERVED.contains(&key.as_str()) {
                    vars.insert(key, value.clone());
                }
            }
        }
        // These win over any attribute: they are how Ansible reaches the host at all.
        vars.insert("ansible_connection".into(), json!("opskills"));
        vars.insert("ansible_host".into(), json!(host["address"].as_str().unwrap_or(shown)));
        vars.insert("opskills_host_id".into(), json!(id));
        vars.insert("opskills_host_name".into(), json!(shown));
        vars.insert("opskills_host_kind".into(), host["kind"].clone());
        all_hosts.insert(name.clone(), Value::Object(vars));
        for tag in host["tags"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            let group = identifier(tag);
            // "all" and "ungrouped" are Ansible's own.
            if !group.is_empty() && group != "all" && group != "ungrouped" {
                groups.entry(group).or_default().insert(name.clone(), json!({}));
            }
        }
        named.push(Named { id, name });
    }
    let children: Map<String, Value> = groups.into_iter().map(|(group, members)| (group, json!({ "hosts": members }))).collect();
    (json!({ "all": { "hosts": all_hosts, "children": children } }), named)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_become_an_inventory_with_tags_as_groups() {
        let hosts = vec![
            json!({"id": "id-1", "name": "web-1", "kind": "agent", "tags": ["web", "eu-west.1"], "attributes": {"env": "prod", "rack.unit": "12", "groups": "x", "ansible_connection": "ssh", "ansible_python_interpreter": "/usr/bin/python3.12"}}),
            json!({"id": "id-2", "name": "db 1", "kind": "ssh", "address": "10.0.0.7", "tags": ["db", "all", "9lives"], "attributes": {}}),
            json!({"id": "local", "name": "OpSkills server", "kind": "server", "tags": [], "attributes": {}}),
            json!({"id": "id-4", "name": "web-1", "kind": "agent", "tags": ["web"], "attributes": {}}),
        ];
        let (inventory, named) = build(&hosts);
        assert_eq!(named.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["web-1", "db-1", "OpSkills-server", "web-1-2"]);
        let web = &inventory["all"]["hosts"]["web-1"];
        assert_eq!((web["env"].as_str(), web["rack_unit"].as_str(), web["ansible_connection"].as_str(), web["opskills_host_id"].as_str()), (Some("prod"), Some("12"), Some("opskills"), Some("id-1")));
        // An attribute can set what Ansible lets a host set, but not what is Ansible's own.
        assert!(web.get("groups").is_none() && web["ansible_python_interpreter"] == "/usr/bin/python3.12");
        assert_eq!((web["ansible_host"].as_str(), inventory["all"]["hosts"]["db-1"]["ansible_host"].as_str()), (Some("web-1"), Some("10.0.0.7")));
        let children = inventory["all"]["children"].as_object().unwrap();
        assert_eq!(children.keys().map(String::as_str).collect::<Vec<_>>(), ["_9lives", "db", "eu_west_1", "web"]);
        assert_eq!(children["web"]["hosts"].as_object().unwrap().keys().map(String::as_str).collect::<Vec<_>>(), ["web-1", "web-1-2"]);
    }
}
