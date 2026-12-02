//! Pods: finding the ones a step means, and saying what is wrong with one.

use serde_json::Value;

use crate::api::{self, Resource, name_of};
use crate::cluster::Cluster;
use crate::ready::{Target, condition};

/// What keeps a pod from running, in the cluster's words: a container that can't
/// start or that ended badly, or why the pod has no node yet.
pub fn trouble(pod: &Value) -> Option<String> {
    let statuses = ["initContainerStatuses", "containerStatuses"].into_iter().flat_map(|k| pod.pointer(&format!("/status/{k}")).and_then(Value::as_array).into_iter().flatten());
    for s in statuses {
        let name = s.get("name").and_then(Value::as_str).unwrap_or("");
        if let Some(w) = s.pointer("/state/waiting") {
            let reason = w.get("reason").and_then(Value::as_str).unwrap_or("");
            // Every pod passes through these two on its way up.
            if !reason.is_empty() && !matches!(reason, "ContainerCreating" | "PodInitializing") {
                let message = w.get("message").and_then(Value::as_str).unwrap_or("");
                return Some(format!("container {name}: {reason}{}", if message.is_empty() { String::new() } else { format!(": {message}") }));
            }
        }
        if let Some(t) = s.pointer("/state/terminated")
            && t.get("exitCode").and_then(Value::as_i64).unwrap_or(0) != 0
        {
            let reason = t.get("reason").and_then(Value::as_str).unwrap_or("ended");
            return Some(format!("container {name}: {reason}, exit code {}", t.get("exitCode").and_then(Value::as_i64).unwrap_or(0)));
        }
    }
    if let Some(c) = condition(pod, "PodScheduled").filter(|c| c.get("status").and_then(Value::as_str) == Some("False")) {
        return Some(format!("no node takes it: {}", c.get("message").and_then(Value::as_str).unwrap_or("no reason given")));
    }
    let message = pod.pointer("/status/message").and_then(Value::as_str).or_else(|| pod.pointer("/status/reason").and_then(Value::as_str))?;
    Some(message.to_string())
}

pub fn is_ready(pod: &Value) -> bool {
    pod.pointer("/status/phase").and_then(Value::as_str) == Some("Running") && pod.pointer("/metadata/deletionTimestamp").is_none() && condition(pod, "Ready").is_some_and(|c| c.get("status").and_then(Value::as_str) == Some("True"))
}

pub fn is_running(pod: &Value) -> bool {
    pod.pointer("/status/phase").and_then(Value::as_str) == Some("Running") && pod.pointer("/metadata/deletionTimestamp").is_none()
}

/// The pods a workload, a job or a service selects.
fn selected_by(c: &Cluster, namespace: &str, resource: &Resource, name: &str) -> Result<Vec<Value>, String> {
    let answer = c.get(&resource.item(namespace, name))?;
    if !answer.found() {
        return Err(format!("There is no {} in the namespace {namespace}.", resource.label(name)));
    }
    let object = answer.ok(&format!("Looking at {}", resource.label(name)))?;
    if resource.kind == "Pod" {
        return Ok(vec![object]);
    }
    let selector = object.pointer("/spec/selector").and_then(api::selector_text).ok_or_else(|| format!("{} doesn't select pods. Name a pod, a deployment, a stateful set, a daemon set, a job or a service.", resource.label(name)))?;
    api::list(c, &api::pods(), Some(namespace), &[("labelSelector", selector)])
}

/// The pods a step means: one by name, a workload's (`deployment/web`), or the ones a
/// label selector matches. Sorted by name.
pub fn find(c: &Cluster, namespace: &str, target: Option<&str>, selector: Option<&str>) -> Result<Vec<Value>, String> {
    let mut pods = match (target, selector) {
        (Some(_), Some(_)) => return Err("Both a pod or workload and a label selector are set. Give one of them.".into()),
        (None, None) => return Err("This doesn't say which pods. Name a pod, a workload like deployment/web, or give a label selector like app=web.".into()),
        (Some(t), None) => match t.split_once('/') {
            Some((kind, name)) => selected_by(c, namespace, &api::named(c, kind)?, name.trim())?,
            None => selected_by(c, namespace, &api::pods(), t)?,
        },
        (None, Some(s)) => api::list(c, &api::pods(), Some(namespace), &[("labelSelector", s.to_string())])?,
    };
    pods.sort_by(|a, b| name_of(a).cmp(name_of(b)));
    Ok(pods)
}

fn container_names(pod: &Value) -> Vec<&str> {
    pod.pointer("/spec/containers").and_then(Value::as_array).into_iter().flatten().filter_map(|c| c.get("name").and_then(Value::as_str)).collect()
}

/// The container a step means in a pod: the one it names, the one the pod marks as its
/// main one, or the first.
pub fn container(pod: &Value, wanted: Option<&str>) -> Result<String, String> {
    let names = container_names(pod);
    if let Some(w) = wanted {
        let extra = ["initContainers", "ephemeralContainers"].into_iter().flat_map(|k| pod.pointer(&format!("/spec/{k}")).and_then(Value::as_array).into_iter().flatten()).filter_map(|c| c.get("name").and_then(Value::as_str));
        if names.contains(&w) || extra.into_iter().any(|n| n == w) {
            return Ok(w.to_string());
        }
        return Err(format!("The pod {} has no container {w:?}. It has: {}.", name_of(pod), names.join(", ")));
    }
    let marked = pod.pointer("/metadata/annotations/kubectl.kubernetes.io~1default-container").and_then(Value::as_str).filter(|m| names.contains(m));
    marked.or(names.first().copied()).map(str::to_string).ok_or_else(|| format!("The pod {} has no containers.", name_of(pod)))
}

/// For a workload that isn't getting ready: what its pods say, as a sentence to add to
/// the message. Empty when there is nothing to add.
pub fn why_not_ready(c: &Cluster, t: &Target) -> String {
    if !matches!(t.resource.kind.as_str(), "Deployment" | "StatefulSet" | "DaemonSet" | "Job") {
        return String::new();
    }
    let Ok(pods) = selected_by(c, &t.namespace, &t.resource, &t.name) else {
        return String::new();
    };
    let said: Vec<String> = pods.iter().filter(|p| !is_ready(p)).filter_map(|p| trouble(p).map(|w| format!("{}: {w}", name_of(p)))).take(3).collect();
    if said.is_empty() { String::new() } else { format!(" Its pods say: {}.", said.join("; ")) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_is_wrong_with_a_pod() {
        let crash = json!({"status": {"containerStatuses": [{"name": "web", "state": {"waiting": {"reason": "CrashLoopBackOff", "message": "back-off 40s restarting failed container"}}}]}});
        assert_eq!(trouble(&crash).unwrap(), "container web: CrashLoopBackOff: back-off 40s restarting failed container");
        let creating = json!({"status": {"phase": "Pending", "containerStatuses": [{"name": "web", "state": {"waiting": {"reason": "ContainerCreating"}}}]}});
        assert!(trouble(&creating).is_none());
        let init = json!({"status": {"initContainerStatuses": [{"name": "migrate", "state": {"terminated": {"exitCode": 3, "reason": "Error"}}}], "containerStatuses": [{"name": "web", "state": {"waiting": {"reason": "PodInitializing"}}}]}});
        assert_eq!(trouble(&init).unwrap(), "container migrate: Error, exit code 3");
        let unscheduled = json!({"status": {"conditions": [{"type": "PodScheduled", "status": "False", "message": "0/3 nodes are available: 3 Insufficient cpu."}]}});
        assert_eq!(trouble(&unscheduled).unwrap(), "no node takes it: 0/3 nodes are available: 3 Insufficient cpu.");
        assert!(trouble(&json!({"status": {"phase": "Running"}})).is_none());
    }

    #[test]
    fn which_container() {
        let pod = json!({"metadata": {"name": "web-1", "annotations": {"kubectl.kubernetes.io/default-container": "app"}}, "spec": {"containers": [{"name": "proxy"}, {"name": "app"}], "initContainers": [{"name": "migrate"}]}});
        assert_eq!(container(&pod, None).unwrap(), "app");
        assert_eq!(container(&pod, Some("proxy")).unwrap(), "proxy");
        assert_eq!(container(&pod, Some("migrate")).unwrap(), "migrate");
        assert!(container(&pod, Some("nope")).unwrap_err().contains("It has: proxy, app."));
        let plain = json!({"metadata": {"name": "a"}, "spec": {"containers": [{"name": "one"}, {"name": "two"}]}});
        assert_eq!(container(&plain, None).unwrap(), "one");

        let ready = json!({"status": {"phase": "Running", "conditions": [{"type": "Ready", "status": "True"}]}});
        let leaving = json!({"metadata": {"deletionTimestamp": "2026-12-02T10:00:00Z"}, "status": {"phase": "Running", "conditions": [{"type": "Ready", "status": "True"}]}});
        assert!(is_ready(&ready) && is_running(&ready) && !is_ready(&leaving) && !is_running(&leaving));
    }
}
