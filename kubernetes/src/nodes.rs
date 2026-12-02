//! The inventory source: a cluster's nodes as OpSkills hosts, cleaned so OpSkills
//! always accepts the document.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::api::{self, name_of};
use crate::cluster::Cluster;
use crate::{list, setting};

/// The node address SSH connects to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Address {
    InternalIp,
    ExternalIp,
    Hostname,
}

impl Address {
    pub fn parse(s: &str) -> Result<Address, String> {
        Ok(match s.trim() {
            "" | "internal_ip" => Address::InternalIp,
            "external_ip" => Address::ExternalIp,
            "hostname" => Address::Hostname,
            other => return Err(format!("\"Connect to\" is {other:?}, which isn't internal_ip, external_ip or hostname.")),
        })
    }
}

pub struct Options {
    pub address: Address,
    /// Node labels whose values become OpSkills tags.
    pub label_keys: Vec<String>,
    /// Tags for every node.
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
const ROLE_PREFIX: &str = "node-role.kubernetes.io/";

fn one_line(s: &str, max: usize) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().trim().chars().take(max).collect::<String>().trim().to_string()
}

/// A tag OpSkills accepts: lowercase letters, digits, `-`, `_`, `.`, at most 40.
fn clean_tag(s: &str) -> Option<String> {
    let t: String = s.trim().to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '-' }).collect();
    let t = t.trim_matches('-').chars().take(MAX_TAG_LEN).collect::<String>();
    (!t.is_empty()).then_some(t)
}

/// An attribute key OpSkills accepts, from a label's key: `topology.kubernetes.io/zone`
/// is `topology.kubernetes.io.zone`.
fn clean_key(s: &str) -> Option<String> {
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
    Some(if BUILT_IN.contains(&k.as_str()) { format!("label.{k}") } else { k })
}

fn address_ok(a: &str) -> bool {
    !a.is_empty() && a.len() <= 255 && !a.starts_with('-') && a.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '%'))
}

fn text<'a>(node: &'a Value, path: &str) -> &'a str {
    node.pointer(path).and_then(Value::as_str).unwrap_or("")
}

/// The hosts document for `nodes`.
pub fn hosts(nodes: &[Value], o: &Options) -> Vec<Value> {
    let mut out = Vec::with_capacity(nodes.len());
    for node in nodes {
        let name = one_line(name_of(node), MAX_NAME);
        if name.is_empty() {
            continue;
        }
        let labels: BTreeMap<&str, &str> = node.pointer("/metadata/labels").and_then(Value::as_object).into_iter().flatten().filter_map(|(k, v)| Some((k.as_str(), v.as_str()?))).collect();
        let address = |kind: &str| node.pointer("/status/addresses").and_then(Value::as_array).into_iter().flatten().find(|a| a.get("type").and_then(Value::as_str) == Some(kind)).and_then(|a| a.get("address").and_then(Value::as_str)).unwrap_or("");
        let (internal, external) = (address("InternalIP"), address("ExternalIP"));
        let hostname = Some(address("Hostname")).filter(|h| !h.is_empty()).or_else(|| labels.get("kubernetes.io/hostname").copied()).unwrap_or("");

        let mut roles: Vec<&str> = labels.keys().filter_map(|k| k.strip_prefix(ROLE_PREFIX)).filter(|r| !r.is_empty()).collect();
        if roles.is_empty() {
            roles.push("worker");
        }
        let mut tags: Vec<String> = Vec::new();
        let label_values = o.label_keys.iter().filter_map(|k| labels.get(k.as_str()).copied());
        for t in o.extra_tags.iter().map(String::as_str).chain(roles.iter().copied()).chain(label_values).filter_map(clean_tag) {
            if !tags.contains(&t) && tags.len() < MAX_TAGS {
                tags.push(t);
            }
        }

        let ready = node.pointer("/status/conditions").and_then(Value::as_array).into_iter().flatten().find(|c| c.get("type").and_then(Value::as_str) == Some("Ready")).map(|c| c.get("status").and_then(Value::as_str) == Some("True"));
        let schedulable = node.pointer("/spec/unschedulable").and_then(Value::as_bool) != Some(true);
        let roles_text = roles.join(",");
        let facts = [
            ("k8s.roles", roles_text.as_str()),
            ("k8s.ready", match ready {
                Some(true) => "true",
                Some(false) => "false",
                None => "",
            }),
            ("k8s.schedulable", if schedulable { "true" } else { "false" }),
            ("k8s.kubelet", text(node, "/status/nodeInfo/kubeletVersion")),
            ("k8s.os", text(node, "/status/nodeInfo/operatingSystem")),
            ("k8s.arch", text(node, "/status/nodeInfo/architecture")),
            ("k8s.os_image", text(node, "/status/nodeInfo/osImage")),
            ("k8s.kernel", text(node, "/status/nodeInfo/kernelVersion")),
            ("k8s.runtime", text(node, "/status/nodeInfo/containerRuntimeVersion")),
            ("k8s.internal_ip", internal),
            ("k8s.external_ip", external),
            ("k8s.zone", labels.get("topology.kubernetes.io/zone").copied().unwrap_or("")),
            ("k8s.region", labels.get("topology.kubernetes.io/region").copied().unwrap_or("")),
            ("k8s.instance_type", labels.get("node.kubernetes.io/instance-type").copied().unwrap_or("")),
            ("k8s.provider_id", text(node, "/spec/providerID")),
        ];
        let mut attrs: BTreeMap<String, String> = BTreeMap::new();
        for (k, v) in facts {
            let v = one_line(v, MAX_VALUE);
            if !v.is_empty() {
                attrs.insert(k.to_string(), v);
            }
        }
        // A team's own labels first: when there are too many, the ones every node has
        // from Kubernetes itself are the ones to go.
        let own = |k: &str| !k.contains("kubernetes.io/") && !k.contains("k8s.io/");
        for (k, v) in labels.iter().filter(|(k, _)| own(k)).chain(labels.iter().filter(|(k, _)| !own(k))) {
            if attrs.len() >= MAX_ATTRIBUTES {
                break;
            }
            if let Some(key) = clean_key(k)
                && !attrs.contains_key(&key)
            {
                attrs.insert(key, one_line(v, MAX_VALUE));
            }
        }

        let mut host = json!({ "name": name, "tags": tags, "attributes": attrs });
        if !hostname.is_empty() {
            host["hostname"] = json!(one_line(hostname, 255));
        }
        let connect = match o.address {
            Address::InternalIp => internal,
            Address::ExternalIp => external,
            Address::Hostname => hostname,
        };
        if address_ok(connect) {
            host["ssh"] = json!({ "address": connect });
        }
        out.push(host);
    }
    out
}

pub fn run() -> Result<(), String> {
    let o = Options { address: Address::parse(&setting("ADDRESS").unwrap_or_default())?, label_keys: list("LABEL_KEYS"), extra_tags: list("EXTRA_TAGS") };
    let c = Cluster::from_settings()?;
    let query: Vec<(&str, String)> = setting("SELECTOR").map(|s| ("labelSelector", s)).into_iter().collect();
    let nodes = api::list(&c, &api::nodes(), None, &query)?;
    println!("{}", json!({ "hosts": hosts(&nodes, &o) }));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, labels: Value) -> Value {
        json!({"metadata": {"name": name, "labels": labels},
               "spec": {"providerID": "aws:///eu-west-1a/i-0abc"},
               "status": {"addresses": [{"type": "InternalIP", "address": "10.0.1.5"}, {"type": "ExternalIP", "address": "203.0.113.7"}, {"type": "Hostname", "address": format!("{name}.acme.example")}],
                          "conditions": [{"type": "MemoryPressure", "status": "False"}, {"type": "Ready", "status": "True"}],
                          "nodeInfo": {"kubeletVersion": "v1.33.5", "operatingSystem": "linux", "architecture": "arm64", "osImage": "Debian GNU/Linux 13", "kernelVersion": "6.12.0", "containerRuntimeVersion": "containerd://2.1.4"}}})
    }

    #[test]
    fn nodes_become_hosts() {
        let o = Options { address: Address::InternalIp, label_keys: vec!["pool".into()], extra_tags: vec!["kubernetes".into()] };
        let nodes = [
            node("node-1", json!({"node-role.kubernetes.io/control-plane": "", "pool": "System Pool", "topology.kubernetes.io/zone": "eu-west-1a", "node.kubernetes.io/instance-type": "m7g.large", "kubernetes.io/hostname": "node-1", "Team": "shop", "os": "x"})),
            node("node-2", json!({"pool": "apps"})),
        ];
        let h = hosts(&nodes, &o);
        assert_eq!(h[0]["name"], "node-1");
        assert_eq!(h[0]["hostname"], "node-1.acme.example");
        assert_eq!(h[0]["tags"], json!(["kubernetes", "control-plane", "system-pool"]));
        assert_eq!(h[0]["ssh"]["address"], "10.0.1.5");
        let a = &h[0]["attributes"];
        assert_eq!((a["k8s.roles"].as_str(), a["k8s.ready"].as_str(), a["k8s.schedulable"].as_str()), (Some("control-plane"), Some("true"), Some("true")));
        assert_eq!((a["k8s.kubelet"].as_str(), a["k8s.arch"].as_str(), a["k8s.zone"].as_str(), a["k8s.instance_type"].as_str()), (Some("v1.33.5"), Some("arm64"), Some("eu-west-1a"), Some("m7g.large")));
        assert_eq!((a["team"].as_str(), a["topology.kubernetes.io.zone"].as_str(), a["label.os"].as_str()), (Some("shop"), Some("eu-west-1a"), Some("x")));
        assert_eq!(h[1]["tags"], json!(["kubernetes", "worker", "apps"]));

        let external = hosts(&nodes, &Options { address: Address::ExternalIp, label_keys: vec![], extra_tags: vec![] });
        assert_eq!(external[0]["ssh"]["address"], "203.0.113.7");
        let by_name = hosts(&nodes, &Options { address: Address::Hostname, label_keys: vec![], extra_tags: vec![] });
        assert_eq!(by_name[1]["ssh"]["address"], "node-2.acme.example");
        assert!(Address::parse("ipv6").is_err());
    }

    #[test]
    fn limits_and_odd_nodes() {
        let o = Options { address: Address::ExternalIp, label_keys: vec![], extra_tags: vec![] };
        let mut labels = serde_json::Map::new();
        for i in 0..80 {
            labels.insert(format!("beta.kubernetes.io/l{i:02}"), json!("v"));
        }
        labels.insert("team".into(), json!("shop\nline two"));
        let bare = json!({"metadata": {"name": "bare", "labels": labels}, "spec": {"unschedulable": true}, "status": {}});
        let h = hosts(&[bare, json!({"metadata": {}})], &o);
        assert_eq!(h.len(), 1, "a node without a name is left out");
        let a = h[0]["attributes"].as_object().unwrap();
        assert_eq!(a.len(), 50);
        assert_eq!(a["team"], "shop line two", "a team's own label stays when Kubernetes' labels fill the rest");
        assert_eq!(a["k8s.schedulable"], "false");
        assert!(a.get("k8s.ready").is_none() && h[0].get("ssh").is_none() && h[0].get("hostname").is_none());
        assert_eq!(h[0]["tags"], json!(["worker"]));
    }
}
