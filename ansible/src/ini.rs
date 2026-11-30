//! Ansible inventories read without Ansible: the INI and YAML layouts of plain files,
//! with host ranges, group variables and groups of groups.

use std::collections::{BTreeMap, BTreeSet};

use crate::words;

#[derive(Default, Debug)]
pub struct Group {
    pub hosts: BTreeSet<String>,
    pub children: BTreeSet<String>,
    pub vars: BTreeMap<String, String>,
}

/// An inventory: its groups, and each host's own variables.
#[derive(Default, Debug)]
pub struct Inventory {
    pub groups: BTreeMap<String, Group>,
    pub hosts: BTreeMap<String, BTreeMap<String, String>>,
}

/// A host of an inventory with everything that applies to it.
#[derive(Debug, PartialEq)]
pub struct Host {
    pub name: String,
    /// Every group it is in, directly or through a group of groups, without `all` and
    /// `ungrouped`.
    pub groups: Vec<String>,
    /// Its variables: `all`'s, then its groups' from the outermost in, then its own.
    pub vars: BTreeMap<String, String>,
}

/// The names a host pattern stands for: `web[01:03].example.com` is three hosts, and
/// `db-[a:c]` is three more. A range can have a step, like `[0:10:5]`.
pub fn expand(pattern: &str) -> Result<Vec<String>, String> {
    let Some(open) = pattern.find('[') else { return Ok(vec![pattern.to_string()]) };
    let close = pattern[open..].find(']').map(|i| open + i).ok_or_else(|| format!("{pattern}: a range is never closed"))?;
    let (head, range, tail) = (&pattern[..open], &pattern[open + 1..close], &pattern[close + 1..]);
    let parts: Vec<&str> = range.split(':').collect();
    let bad = || format!("{pattern}: a range is like [01:20] or [a:f]");
    if !(2..=3).contains(&parts.len()) {
        return Err(bad());
    }
    let step: usize = match parts.get(2) {
        Some(s) => s.parse().ok().filter(|n| *n > 0).ok_or_else(bad)?,
        None => 1,
    };
    let (from, to) = (parts[0], parts[1]);
    let mut middles: Vec<String> = Vec::new();
    if let (Ok(a), Ok(b)) = (from.parse::<u64>(), to.parse::<u64>()) {
        // Numbers keep the width of the first, so 01 counts 01, 02, 03.
        let width = if from.starts_with('0') && from.len() > 1 { from.len() } else { 0 };
        if b < a || b - a > 10_000 {
            return Err(bad());
        }
        middles.extend((a..=b).step_by(step).map(|n| format!("{n:0width$}")));
    } else if let ([a], [b]) = (from.as_bytes(), to.as_bytes())
        && a.is_ascii_alphabetic()
        && b.is_ascii_alphabetic()
        && a <= b
    {
        middles.extend((*a..=*b).step_by(step).map(|c| (c as char).to_string()));
    } else {
        return Err(bad());
    }
    let mut out = Vec::new();
    for middle in middles {
        // A pattern can hold more than one range.
        for rest in expand(tail)? {
            out.push(format!("{head}{middle}{rest}"));
        }
    }
    Ok(out)
}

impl Inventory {
    fn group(&mut self, name: &str) -> &mut Group {
        self.groups.entry(name.to_string()).or_default()
    }

    /// Put the hosts `pattern` stands for into `group`, with `vars` of their own.
    fn add_hosts(&mut self, group: &str, pattern: &str, vars: &BTreeMap<String, String>) -> Result<(), String> {
        for name in expand(pattern)? {
            self.hosts.entry(name.clone()).or_default().extend(vars.clone());
            self.group(group).hosts.insert(name);
        }
        Ok(())
    }

    /// Every host with its groups and variables, by name.
    pub fn flatten(&self) -> Vec<Host> {
        // Which groups a group is a child of.
        let mut parents: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for (name, group) in &self.groups {
            for child in &group.children {
                parents.entry(child.as_str()).or_default().insert(name.as_str());
            }
        }
        // How far below the outermost group a group sits: variables of deeper groups win.
        fn depth<'a>(group: &'a str, parents: &BTreeMap<&'a str, BTreeSet<&'a str>>, seen: &mut Vec<&'a str>) -> usize {
            if seen.contains(&group) {
                return 0;
            }
            seen.push(group);
            let d = parents.get(group).map(|ps| ps.iter().map(|p| 1 + depth(p, parents, seen)).max().unwrap_or(0)).unwrap_or(0);
            seen.pop();
            d
        }
        self.hosts
            .iter()
            .map(|(name, own)| {
                let mut all: BTreeSet<&str> = BTreeSet::new();
                let mut todo: Vec<&str> = self.groups.iter().filter(|(_, g)| g.hosts.contains(name)).map(|(n, _)| n.as_str()).collect();
                while let Some(group) = todo.pop() {
                    if all.insert(group) {
                        todo.extend(parents.get(group).into_iter().flatten());
                    }
                }
                let mut ordered: Vec<(usize, &str)> = all.iter().filter(|g| **g != "all").map(|g| (depth(g, &parents, &mut Vec::new()), *g)).collect();
                ordered.sort();
                let mut vars = self.groups.get("all").map(|g| g.vars.clone()).unwrap_or_default();
                for (_, group) in &ordered {
                    vars.extend(self.groups[*group].vars.clone());
                }
                vars.extend(own.clone());
                Host { name: name.clone(), groups: all.into_iter().filter(|g| *g != "all" && *g != "ungrouped").map(str::to_string).collect(), vars }
            })
            .collect()
    }
}

/// A value as an INI inventory writes it: without the quotes around it, if any.
fn unquote(value: &str) -> String {
    let v = value.trim();
    for q in ['"', '\''] {
        if v.len() >= 2 && v.starts_with(q) && v.ends_with(q) {
            return v[1..v.len() - 1].to_string();
        }
    }
    v.to_string()
}

/// Read an inventory in the INI layout.
pub fn parse_ini(text: &str) -> Result<Inventory, String> {
    enum Section {
        Hosts(String),
        Vars(String),
        Children(String),
    }
    let mut inv = Inventory::default();
    let mut section = Section::Hosts("ungrouped".into());
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim();
        let at = |why: String| format!("Line {}: {why}", n + 1);
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(header) = line.strip_prefix('[') {
            let header = header.split(']').next().unwrap_or_default().trim();
            let (name, kind) = header.split_once(':').unwrap_or((header, ""));
            if name.is_empty() {
                return Err(at("a section needs a group's name, like [web]".into()));
            }
            inv.group(name);
            section = match kind {
                "" => Section::Hosts(name.into()),
                "vars" => Section::Vars(name.into()),
                "children" => Section::Children(name.into()),
                other => return Err(at(format!("[{name}:{other}] isn't a section an inventory has; there are [{name}], [{name}:vars] and [{name}:children]"))),
            };
            continue;
        }
        match &section {
            Section::Hosts(group) => {
                let mut tokens = words::split(line).map_err(&at)?;
                // The rest of a line after a # is a comment.
                if let Some(cut) = tokens.iter().position(|t| t.starts_with('#')) {
                    tokens.truncate(cut);
                }
                let Some(pattern) = tokens.first().cloned() else { continue };
                let mut vars = BTreeMap::new();
                for token in &tokens[1..] {
                    let (k, v) = token.split_once('=').ok_or_else(|| at(format!("{token:?} after the host isn't a name=value variable")))?;
                    vars.insert(k.trim().to_string(), v.to_string());
                }
                // host:2222 gives the SSH port, unless that is an IPv6 address.
                let (pattern, port) = match pattern.rsplit_once(':') {
                    Some((host, port)) if !host.contains(':') && !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => (host.to_string(), Some(port.to_string())),
                    _ => (pattern, None),
                };
                if let Some(port) = port {
                    vars.entry("ansible_port".into()).or_insert(port);
                }
                inv.add_hosts(group, &pattern, &vars).map_err(at)?;
            }
            Section::Vars(group) => {
                let (k, v) = line.split_once('=').ok_or_else(|| at(format!("{line:?} isn't a name=value variable")))?;
                inv.group(group).vars.insert(k.trim().to_string(), unquote(v));
            }
            Section::Children(group) => {
                let child = line.split_whitespace().next().unwrap_or_default().to_string();
                inv.group(&child);
                inv.group(group).children.insert(child);
            }
        }
    }
    Ok(inv)
}

/// A YAML value as one line of text, when it is a plain value.
fn scalar(value: &serde_norway::Value) -> Option<String> {
    match value {
        serde_norway::Value::String(s) => Some(s.clone()),
        serde_norway::Value::Bool(b) => Some(b.to_string()),
        serde_norway::Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn plain_vars(value: Option<&serde_norway::Value>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Some(serde_norway::Value::Mapping(map)) = value {
        for (k, v) in map {
            if let (Some(k), Some(v)) = (scalar(k), scalar(v)) {
                out.insert(k, v);
            }
        }
    }
    out
}

fn yaml_group(inv: &mut Inventory, name: &str, body: &serde_norway::Value, depth: usize) -> Result<(), String> {
    if depth > 50 {
        return Err(format!("{name}: groups are nested more than 50 deep"));
    }
    inv.group(name);
    let serde_norway::Value::Mapping(body) = body else {
        // A group with nothing in it.
        return Ok(());
    };
    for (key, value) in body {
        match scalar(key).as_deref() {
            Some("hosts") => {
                if let serde_norway::Value::Mapping(hosts) = value {
                    for (host, vars) in hosts {
                        let pattern = scalar(host).ok_or_else(|| format!("{name}: a host's name must be text"))?;
                        inv.add_hosts(name, &pattern, &plain_vars(Some(vars)))?;
                    }
                }
            }
            Some("vars") => inv.group(name).vars.extend(plain_vars(Some(value))),
            Some("children") => {
                if let serde_norway::Value::Mapping(children) = value {
                    for (child, child_body) in children {
                        let child = scalar(child).ok_or_else(|| format!("{name}: a group's name must be text"))?;
                        inv.group(name).children.insert(child.clone());
                        yaml_group(inv, &child, child_body, depth + 1)?;
                    }
                }
            }
            Some(other) => return Err(format!("{name}: {other:?} isn't something a group has; there are hosts, vars and children")),
            None => return Err(format!("{name}: a group's entries are hosts, vars and children")),
        }
    }
    Ok(())
}

/// Read an inventory in the YAML layout.
pub fn parse_yaml(text: &str) -> Result<Inventory, String> {
    let doc: serde_norway::Value = serde_norway::from_str(text).map_err(|e| e.to_string())?;
    let serde_norway::Value::Mapping(top) = doc else {
        return Err("a YAML inventory is a list of groups by name, starting with all:".into());
    };
    let mut inv = Inventory::default();
    for (name, body) in &top {
        let name = scalar(name).ok_or("a group's name must be text")?;
        yaml_group(&mut inv, &name, body, 0)?;
    }
    // A host in no group but all is ungrouped, as Ansible has it.
    let grouped: BTreeSet<String> = inv.groups.iter().filter(|(n, _)| n.as_str() != "all").flat_map(|(_, g)| g.hosts.iter().cloned()).collect();
    let loose: Vec<String> = inv.hosts.keys().filter(|h| !grouped.contains(*h)).cloned().collect();
    inv.group("ungrouped").hosts.extend(loose);
    Ok(inv)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host<'a>(hosts: &'a [Host], name: &str) -> &'a Host {
        hosts.iter().find(|h| h.name == name).unwrap_or_else(|| panic!("no host {name}"))
    }

    #[test]
    fn ranges_expand() {
        assert_eq!(expand("web[01:03].example.com").unwrap(), ["web01.example.com", "web02.example.com", "web03.example.com"]);
        assert_eq!(expand("db-[a:c]").unwrap(), ["db-a", "db-b", "db-c"]);
        assert_eq!(expand("n[0:10:5]-[x:y]").unwrap(), ["n0-x", "n0-y", "n5-x", "n5-y", "n10-x", "n10-y"]);
        assert_eq!(expand("plain").unwrap(), ["plain"]);
        for bad in ["web[1:", "web[3:1]", "web[a:1]", "web[1]", "web[1:2:0]"] {
            assert!(expand(bad).is_err(), "{bad}");
        }
    }

    const INI: &str = r#"
# A comment
mail.example.com
bastion:2222 ansible_user=jump

[web]
web[1:2].example.com http_port=80 motd="hello world" # trailing
10.0.0.9 ansible_host=10.0.0.9

[db]
db1 ansible_host=10.0.1.5 ansible_user=postgres

[db:vars]
backup = "nightly"
tier=data

[prod:children]
web
db

[prod:vars]
env=prod
tier=any

[all:vars]
region=eu
env=none
"#;

    #[test]
    fn an_ini_inventory_is_read() {
        let hosts = parse_ini(INI).unwrap().flatten();
        assert_eq!(hosts.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(), ["10.0.0.9", "bastion", "db1", "mail.example.com", "web1.example.com", "web2.example.com"]);
        let web = host(&hosts, "web1.example.com");
        assert_eq!(web.groups, ["prod", "web"]);
        assert_eq!((web.vars["http_port"].as_str(), web.vars["motd"].as_str(), web.vars["env"].as_str(), web.vars["region"].as_str()), ("80", "hello world", "prod", "eu"));
        // The innermost group's variable wins, then the host's own.
        let db = host(&hosts, "db1");
        assert_eq!((db.vars["tier"].as_str(), db.vars["backup"].as_str(), db.vars["ansible_user"].as_str(), db.groups.clone()), ("data", "nightly", "postgres", vec!["db".to_string(), "prod".to_string()]));
        let bastion = host(&hosts, "bastion");
        assert_eq!((bastion.vars["ansible_port"].as_str(), bastion.vars["env"].as_str(), bastion.groups.len()), ("2222", "none", 0));
        for (bad, want) in [("[web:hosts]\n", "isn't a section"), ("[web]\nweb1 loose\n", "isn't a name=value"), ("[web:vars]\njust words\n", "isn't a name=value"), ("[web]\nweb[3:1]\n", "Line 2")] {
            assert!(parse_ini(bad).unwrap_err().contains(want), "{bad}");
        }
    }

    const YAML: &str = r#"
all:
  vars:
    region: eu
  hosts:
    mail.example.com:
  children:
    prod:
      vars: {env: prod, replicas: 3}
      children:
        web:
          hosts:
            web[1:2].example.com: {http_port: 80}
        db:
          vars: {tier: data}
          hosts:
            db1: {ansible_host: 10.0.1.5, nested: {not: plain}, enabled: true}
"#;

    #[test]
    fn a_yaml_inventory_is_read() {
        let hosts = parse_yaml(YAML).unwrap().flatten();
        assert_eq!(hosts.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(), ["db1", "mail.example.com", "web1.example.com", "web2.example.com"]);
        let db = host(&hosts, "db1");
        assert_eq!(db.groups, ["db", "prod"]);
        assert_eq!((db.vars["ansible_host"].as_str(), db.vars["tier"].as_str(), db.vars["env"].as_str(), db.vars["replicas"].as_str(), db.vars["enabled"].as_str(), db.vars["region"].as_str()), ("10.0.1.5", "data", "prod", "3", "true", "eu"));
        assert!(!db.vars.contains_key("nested"));
        assert!(host(&hosts, "mail.example.com").groups.is_empty());
        assert_eq!(host(&hosts, "web2.example.com").vars["http_port"], "80");
        assert!(parse_yaml("- a list\n").unwrap_err().contains("starting with all:"));
        assert!(parse_yaml("all:\n  hostz: {}\n").unwrap_err().contains("isn't something a group has"));
    }
}
