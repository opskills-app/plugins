//! Kinds of objects and where the cluster keeps them.

use std::cell::RefCell;
use std::collections::HashMap;

use serde_json::Value;

use crate::cluster::Cluster;
use crate::encode;

/// One kind of object, as the cluster's API serves it.
#[derive(Clone, Debug, PartialEq)]
pub struct Resource {
    /// Empty for the core group.
    pub group: String,
    pub version: String,
    /// The name in addresses, like `deployments`.
    pub plural: String,
    pub kind: String,
    pub namespaced: bool,
}

impl Resource {
    fn new(group: &str, version: &str, plural: &str, kind: &str, namespaced: bool) -> Resource {
        Resource { group: group.into(), version: version.into(), plural: plural.into(), kind: kind.into(), namespaced }
    }

    fn base(&self) -> String {
        if self.group.is_empty() { format!("/api/{}", self.version) } else { format!("/apis/{}/{}", self.group, self.version) }
    }

    /// The address of every object of the kind: in one namespace, or (with None, and
    /// for kinds without namespaces) in the whole cluster.
    pub fn collection(&self, namespace: Option<&str>) -> String {
        match namespace.filter(|_| self.namespaced) {
            Some(ns) => format!("{}/namespaces/{}/{}", self.base(), encode(ns), self.plural),
            None => format!("{}/{}", self.base(), self.plural),
        }
    }

    pub fn item(&self, namespace: &str, name: &str) -> String {
        format!("{}/{}", self.collection(Some(namespace)), encode(name))
    }

    /// How messages name an object of the kind: `deployment.apps/web`.
    pub fn label(&self, name: &str) -> String {
        let kind = self.kind.to_lowercase();
        if self.group.is_empty() { format!("{kind}/{name}") } else { format!("{kind}.{}/{name}", self.group) }
    }

    pub fn api_version(&self) -> String {
        if self.group.is_empty() { self.version.clone() } else { format!("{}/{}", self.group, self.version) }
    }
}

/// The words a kind goes by, its group, version, plural name, kind, and whether it
/// lives in namespaces.
type Known = (&'static [&'static str], &'static str, &'static str, &'static str, &'static str, bool);

/// The kinds people name most, with the short names `kubectl` taught everyone. They
/// need no question to the cluster.
const KNOWN: &[Known] = &[
    (&["pod", "pods", "po"], "", "v1", "pods", "Pod", true),
    (&["service", "services", "svc"], "", "v1", "services", "Service", true),
    (&["configmap", "configmaps", "cm"], "", "v1", "configmaps", "ConfigMap", true),
    (&["secret", "secrets"], "", "v1", "secrets", "Secret", true),
    (&["serviceaccount", "serviceaccounts", "sa"], "", "v1", "serviceaccounts", "ServiceAccount", true),
    (&["persistentvolumeclaim", "persistentvolumeclaims", "pvc"], "", "v1", "persistentvolumeclaims", "PersistentVolumeClaim", true),
    (&["persistentvolume", "persistentvolumes", "pv"], "", "v1", "persistentvolumes", "PersistentVolume", false),
    (&["event", "events", "ev"], "", "v1", "events", "Event", true),
    (&["endpoints", "ep"], "", "v1", "endpoints", "Endpoints", true),
    (&["namespace", "namespaces", "ns"], "", "v1", "namespaces", "Namespace", false),
    (&["node", "nodes", "no"], "", "v1", "nodes", "Node", false),
    (&["deployment", "deployments", "deploy"], "apps", "v1", "deployments", "Deployment", true),
    (&["statefulset", "statefulsets", "sts"], "apps", "v1", "statefulsets", "StatefulSet", true),
    (&["daemonset", "daemonsets", "ds"], "apps", "v1", "daemonsets", "DaemonSet", true),
    (&["replicaset", "replicasets", "rs"], "apps", "v1", "replicasets", "ReplicaSet", true),
    (&["job", "jobs"], "batch", "v1", "jobs", "Job", true),
    (&["cronjob", "cronjobs", "cj"], "batch", "v1", "cronjobs", "CronJob", true),
    (&["ingress", "ingresses", "ing"], "networking.k8s.io", "v1", "ingresses", "Ingress", true),
    (&["networkpolicy", "networkpolicies", "netpol"], "networking.k8s.io", "v1", "networkpolicies", "NetworkPolicy", true),
    (&["horizontalpodautoscaler", "horizontalpodautoscalers", "hpa"], "autoscaling", "v2", "horizontalpodautoscalers", "HorizontalPodAutoscaler", true),
    (&["poddisruptionbudget", "poddisruptionbudgets", "pdb"], "policy", "v1", "poddisruptionbudgets", "PodDisruptionBudget", true),
];

fn known(typed: &str) -> Option<Resource> {
    // `deployments.apps` names the group too.
    let (word, group) = typed.split_once('.').map(|(w, g)| (w, Some(g))).unwrap_or((typed, None));
    KNOWN.iter().find(|k| k.0.contains(&word) && group.is_none_or(|g| g == k.1)).map(|k| Resource::new(k.1, k.2, k.3, k.4, k.5))
}

pub fn pods() -> Resource {
    known("pods").expect("listed")
}

pub fn nodes() -> Resource {
    known("nodes").expect("listed")
}

/// What the cluster says it serves under one `apiVersion`.
fn served(c: &Cluster, api_version: &str) -> Result<Vec<Resource>, String> {
    let (group, version) = api_version.split_once('/').unwrap_or(("", api_version));
    let path = if group.is_empty() { format!("/api/{}", encode(version)) } else { format!("/apis/{}/{}", encode(group), encode(version)) };
    let answer = c.get(&path)?;
    if !answer.found() {
        return Err(format!("The cluster doesn't know apiVersion {api_version:?}. Is what defines it (a CustomResourceDefinition, an operator) installed?"));
    }
    let list = answer.ok(&format!("Asking the cluster what {api_version} holds"))?;
    Ok(list.get("resources").and_then(Value::as_array).into_iter().flatten().filter_map(|r| {
        let plural = r.get("name")?.as_str()?;
        // Names with a slash are parts of an object (its status, its scale).
        (!plural.contains('/')).then(|| Resource::new(group, version, plural, r.get("kind").and_then(Value::as_str).unwrap_or(""), r.get("namespaced").and_then(Value::as_bool).unwrap_or(false)))
    }).collect())
}

thread_local! {
    static SERVED: RefCell<HashMap<String, Vec<Resource>>> = RefCell::new(HashMap::new());
}

/// The kind a manifest names with `apiVersion` and `kind`.
pub fn for_manifest(c: &Cluster, api_version: &str, kind: &str) -> Result<Resource, String> {
    let cached = SERVED.with(|s| s.borrow().get(api_version).cloned());
    let list = match cached {
        Some(l) => l,
        None => {
            let l = served(c, api_version)?;
            SERVED.with(|s| s.borrow_mut().insert(api_version.to_string(), l.clone()));
            l
        }
    };
    list.into_iter().find(|r| r.kind == kind).ok_or_else(|| format!("The cluster has no kind {kind:?} in apiVersion {api_version:?}. Check the spelling, capitals included."))
}

/// Does one of the words a kind goes by match what someone typed?
fn goes_by(typed: &str, group: &str, plural: &str, singular: &str, kind: &str, short: &[&str]) -> bool {
    let (word, wanted_group) = typed.split_once('.').map(|(w, g)| (w, Some(g))).unwrap_or((typed, None));
    if wanted_group.is_some_and(|g| g != group) {
        return false;
    }
    word == plural || (!singular.is_empty() && word == singular) || word == kind.to_lowercase() || short.contains(&word)
}

/// The kind someone typed in a step's settings: `deployment`, `deploy`, `cronjobs`, or
/// for a kind of their own `certificates` or `certificates.cert-manager.io`.
pub fn named(c: &Cluster, typed: &str) -> Result<Resource, String> {
    let word = typed.trim().to_lowercase();
    if word.is_empty() {
        return Err("The kind is empty. Give one, like deployment or pod.".into());
    }
    if let Some(r) = known(&word) {
        return Ok(r);
    }
    // Everything the cluster serves, in one answer where the cluster can give that.
    let aggregated = "application/json;g=apidiscovery.k8s.io;v=v2;as=APIGroupDiscoveryList,application/json";
    let answer = c.call("GET", "/apis", None, Some(aggregated))?.ok("Asking the cluster for its kinds")?;
    if answer.get("kind").and_then(Value::as_str) == Some("APIGroupDiscoveryList") {
        for group in answer.get("items").and_then(Value::as_array).into_iter().flatten() {
            let group_name = group.pointer("/metadata/name").and_then(Value::as_str).unwrap_or("");
            // The first version listed is the one the cluster prefers.
            let Some(version) = group.get("versions").and_then(Value::as_array).and_then(|v| v.first()) else { continue };
            let version_name = version.get("version").and_then(Value::as_str).unwrap_or("");
            for r in version.get("resources").and_then(Value::as_array).into_iter().flatten() {
                let plural = r.get("resource").and_then(Value::as_str).unwrap_or("");
                let kind = r.pointer("/responseKind/kind").and_then(Value::as_str).unwrap_or("");
                let singular = r.get("singularResource").and_then(Value::as_str).unwrap_or("");
                let short: Vec<&str> = r.get("shortNames").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
                if goes_by(&word, group_name, plural, singular, kind, &short) {
                    return Ok(Resource::new(group_name, version_name, plural, kind, r.get("scope").and_then(Value::as_str) == Some("Namespaced")));
                }
            }
        }
    } else {
        // An older cluster: group by group.
        for group in answer.get("groups").and_then(Value::as_array).into_iter().flatten() {
            let Some(gv) = group.pointer("/preferredVersion/groupVersion").and_then(Value::as_str) else { continue };
            let Ok(list) = c.get(&format!("/apis/{gv}")).and_then(|a| a.ok("Asking the cluster for its kinds")) else { continue };
            let (group_name, version_name) = gv.split_once('/').unwrap_or(("", gv));
            for r in list.get("resources").and_then(Value::as_array).into_iter().flatten() {
                let plural = r.get("name").and_then(Value::as_str).unwrap_or("");
                if plural.contains('/') {
                    continue;
                }
                let kind = r.get("kind").and_then(Value::as_str).unwrap_or("");
                let singular = r.get("singularName").and_then(Value::as_str).unwrap_or("");
                let short: Vec<&str> = r.get("shortNames").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
                if goes_by(&word, group_name, plural, singular, kind, &short) {
                    return Ok(Resource::new(group_name, version_name, plural, kind, r.get("namespaced").and_then(Value::as_bool).unwrap_or(false)));
                }
            }
        }
    }
    Err(format!("The cluster has no kind called {typed:?}. Use a name like deployment, pod or cronjob, or the plural name of a kind of your own, like certificates.cert-manager.io."))
}

/// A label selector as an object writes it (`spec.selector`), as the text a list call
/// takes: `app=web,tier in (a,b)`.
pub fn selector_text(selector: &Value) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    // A Service's selector is the labels themselves; workloads have matchLabels.
    let labels = selector.get("matchLabels").or_else(|| (selector.get("matchExpressions").is_none() && selector.is_object()).then_some(selector));
    for (k, v) in labels.and_then(Value::as_object).into_iter().flatten() {
        parts.push(format!("{k}={}", v.as_str()?));
    }
    for e in selector.get("matchExpressions").and_then(Value::as_array).into_iter().flatten() {
        let key = e.get("key")?.as_str()?;
        let values: Vec<&str> = e.get("values").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
        parts.push(match e.get("operator")?.as_str()? {
            "In" => format!("{key} in ({})", values.join(",")),
            "NotIn" => format!("{key} notin ({})", values.join(",")),
            "Exists" => key.to_string(),
            "DoesNotExist" => format!("!{key}"),
            _ => return None,
        });
    }
    (!parts.is_empty()).then(|| parts.join(","))
}

/// Every object of a kind that a list call gives, following its pages.
pub fn list(c: &Cluster, resource: &Resource, namespace: Option<&str>, query: &[(&str, String)]) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    let mut next: Option<String> = None;
    loop {
        let mut q: Vec<String> = query.iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| format!("{k}={}", encode(v))).collect();
        q.push("limit=500".into());
        if let Some(n) = &next {
            q.push(format!("continue={}", encode(n)));
        }
        let page = c.get(&format!("{}?{}", resource.collection(namespace), q.join("&")))?.ok(&format!("Listing {}", resource.plural))?;
        out.extend(page.get("items").and_then(Value::as_array).cloned().unwrap_or_default());
        next = page.pointer("/metadata/continue").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
        if next.is_none() {
            return Ok(out);
        }
    }
}

pub fn name_of(object: &Value) -> &str {
    object.pointer("/metadata/name").and_then(Value::as_str).unwrap_or("")
}

pub fn namespace_of(object: &Value) -> &str {
    object.pointer("/metadata/namespace").and_then(Value::as_str).unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn kinds_and_addresses() {
        let d = known("deploy").unwrap();
        assert_eq!(d.item("shop", "web"), "/apis/apps/v1/namespaces/shop/deployments/web");
        assert_eq!(d.collection(None), "/apis/apps/v1/deployments");
        assert_eq!((d.label("web"), d.api_version()), ("deployment.apps/web".to_string(), "apps/v1".to_string()));
        let n = known("no").unwrap();
        assert_eq!(n.item("ignored", "node-1"), "/api/v1/nodes/node-1");
        assert_eq!((n.label("node-1"), n.api_version()), ("node/node-1".to_string(), "v1".to_string()));
        assert!(known("certificates").is_none() && known("deployments.apps").is_some() && known("deployments.batch").is_none());
        // Every listed word leads to one kind only.
        let mut seen = std::collections::HashSet::new();
        assert!(KNOWN.iter().flat_map(|k| k.0.iter()).all(|w| seen.insert(*w)));

        assert!(goes_by("certificates", "cert-manager.io", "certificates", "certificate", "Certificate", &["cert"]));
        assert!(goes_by("cert", "cert-manager.io", "certificates", "certificate", "Certificate", &["cert"]));
        assert!(goes_by("certificates.cert-manager.io", "cert-manager.io", "certificates", "certificate", "Certificate", &[]));
        assert!(!goes_by("certificates.other.io", "cert-manager.io", "certificates", "certificate", "Certificate", &[]));
        assert!(!goes_by("certs", "cert-manager.io", "certificates", "certificate", "Certificate", &["cert"]));
    }

    #[test]
    fn selectors_as_text() {
        assert_eq!(selector_text(&json!({"matchLabels": {"app": "web", "tier": "front"}})).unwrap(), "app=web,tier=front");
        assert_eq!(selector_text(&json!({"app": "web"})).unwrap(), "app=web");
        let e = json!({"matchLabels": {"app": "web"}, "matchExpressions": [
            {"key": "env", "operator": "In", "values": ["prod", "stage"]}, {"key": "canary", "operator": "DoesNotExist"}, {"key": "team", "operator": "Exists"}, {"key": "zone", "operator": "NotIn", "values": ["c"]}]});
        assert_eq!(selector_text(&e).unwrap(), "app=web,env in (prod,stage),!canary,team,zone notin (c)");
        assert!(selector_text(&json!({})).is_none() && selector_text(&json!({"matchExpressions": [{"key": "a", "operator": "Gt", "values": ["1"]}]})).is_none());
    }
}
