//! When is an object ready? The rules for workloads, jobs and pods, and the waiting.

use std::time::{Duration, Instant};

use serde_json::Value;

use crate::api::Resource;
use crate::cluster::Cluster;
use crate::pods;

/// How often a waiting step looks again.
pub const LOOK_EVERY: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Ready,
    /// Not yet, with what is still missing.
    Waiting(String),
    /// It won't get there: a job that failed, a rollout past its deadline.
    Failed(String),
}

fn count(object: &Value, path: &str) -> i64 {
    object.pointer(path).and_then(Value::as_i64).unwrap_or(0)
}

/// The condition of the given type, when the object has it.
pub fn condition<'a>(object: &'a Value, kind: &str) -> Option<&'a Value> {
    object.pointer("/status/conditions")?.as_array()?.iter().find(|c| c.get("type").and_then(Value::as_str).is_some_and(|t| t.eq_ignore_ascii_case(kind)))
}

fn is_true(c: &Value) -> bool {
    c.get("status").and_then(Value::as_str) == Some("True")
}

fn said(c: &Value) -> String {
    let reason = c.get("reason").and_then(Value::as_str).unwrap_or("");
    let message = c.get("message").and_then(Value::as_str).unwrap_or("");
    match (reason.is_empty(), message.is_empty()) {
        (false, false) => format!("{reason}: {message}"),
        (false, true) => reason.to_string(),
        _ => message.to_string(),
    }
}

/// Has the cluster seen the object's latest change?
fn seen(object: &Value) -> bool {
    count(object, "/status/observedGeneration") >= count(object, "/metadata/generation")
}

/// Is the object as its spec wants it? Kinds without a notion of ready are ready once
/// they exist.
pub fn state(kind: &str, object: &Value) -> State {
    const NOT_SEEN: &str = "the cluster hasn't picked up the change yet";
    match kind {
        "Deployment" => {
            if !seen(object) {
                return State::Waiting(NOT_SEEN.into());
            }
            if let Some(c) = condition(object, "Progressing").filter(|c| c.get("reason").and_then(Value::as_str) == Some("ProgressDeadlineExceeded")) {
                return State::Failed(format!("the rollout made no progress in time ({})", said(c)));
            }
            let want = object.pointer("/spec/replicas").and_then(Value::as_i64).unwrap_or(1);
            let (updated, total, available) = (count(object, "/status/updatedReplicas"), count(object, "/status/replicas"), count(object, "/status/availableReplicas"));
            if updated < want {
                State::Waiting(format!("new pods: {updated} of {want}"))
            } else if total > updated {
                State::Waiting(format!("old pods still to go: {}", total - updated))
            } else if available < updated {
                State::Waiting(format!("ready pods: {available} of {want}"))
            } else {
                State::Ready
            }
        }
        "StatefulSet" => {
            if !seen(object) {
                return State::Waiting(NOT_SEEN.into());
            }
            let want = object.pointer("/spec/replicas").and_then(Value::as_i64).unwrap_or(1);
            let ready = count(object, "/status/readyReplicas");
            if ready < want {
                return State::Waiting(format!("ready pods: {ready} of {want}"));
            }
            if object.pointer("/spec/updateStrategy/type").and_then(Value::as_str) == Some("OnDelete") {
                return State::Ready;
            }
            // With a partition only the pods above it are replaced.
            let partition = count(object, "/spec/updateStrategy/rollingUpdate/partition");
            let updated = count(object, "/status/updatedReplicas");
            if updated < want - partition {
                return State::Waiting(format!("replaced pods: {updated} of {}", want - partition));
            }
            let (current, update) = (object.pointer("/status/currentRevision"), object.pointer("/status/updateRevision"));
            if partition == 0 && update.is_some() && current != update {
                return State::Waiting("the last pods are being replaced".into());
            }
            State::Ready
        }
        "DaemonSet" => {
            if !seen(object) {
                return State::Waiting(NOT_SEEN.into());
            }
            let (want, updated, available) = (count(object, "/status/desiredNumberScheduled"), count(object, "/status/updatedNumberScheduled"), count(object, "/status/numberAvailable"));
            if updated < want {
                State::Waiting(format!("replaced pods: {updated} of {want}"))
            } else if available < want {
                State::Waiting(format!("ready pods: {available} of {want}"))
            } else {
                State::Ready
            }
        }
        "Job" => {
            if condition(object, "Complete").is_some_and(is_true) {
                return State::Ready;
            }
            if let Some(c) = condition(object, "Failed").filter(|c| is_true(c)) {
                return State::Failed(format!("the job failed ({})", said(c)));
            }
            let want = object.pointer("/spec/completions").and_then(Value::as_i64).unwrap_or(1);
            State::Waiting(format!("{} of {want} done, {} running, {} failed so far", count(object, "/status/succeeded"), count(object, "/status/active"), count(object, "/status/failed")))
        }
        "Pod" => match object.pointer("/status/phase").and_then(Value::as_str) {
            Some("Succeeded") => State::Ready,
            Some("Failed") => State::Failed(format!("the pod failed ({})", pods::trouble(object).unwrap_or_else(|| "no reason given".into()))),
            _ if condition(object, "Ready").is_some_and(is_true) => State::Ready,
            phase => State::Waiting(pods::trouble(object).unwrap_or_else(|| format!("the pod is {}", phase.unwrap_or("Pending").to_lowercase()))),
        },
        _ => State::Ready,
    }
}

/// One object to wait for.
pub struct Target {
    pub resource: Resource,
    pub namespace: String,
    pub name: String,
}

impl Target {
    pub fn label(&self) -> String {
        self.resource.label(&self.name)
    }
}

/// What a waiting step looks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Until {
    Ready,
    Gone,
    /// A condition of this type is True.
    Condition(String),
}

fn look(c: &Cluster, t: &Target, until: &Until) -> Result<State, String> {
    let answer = c.get(&t.resource.item(&t.namespace, &t.name))?;
    if !answer.found() {
        return Ok(match until {
            Until::Gone => State::Ready,
            _ => State::Waiting("it isn't there yet".into()),
        });
    }
    let object = answer.ok(&format!("Looking at {}", t.label()))?;
    Ok(match until {
        Until::Ready => state(&t.resource.kind, &object),
        Until::Gone => State::Waiting("it is still there".into()),
        Until::Condition(kind) => match condition(&object, kind) {
            Some(c) if is_true(c) => State::Ready,
            Some(c) => State::Waiting(format!("{kind} is {}{}", c.get("status").and_then(Value::as_str).unwrap_or("unknown"), Some(said(c)).filter(|s| !s.is_empty()).map(|s| format!(" ({s})")).unwrap_or_default())),
            None => State::Waiting(format!("it has no condition {kind} yet")),
        },
    })
}

/// Wait until every target is as wanted, saying what is still missing whenever that
/// changes. Fails at once when one can't get there, and after `seconds` otherwise.
pub fn wait(c: &Cluster, targets: &[Target], until: &Until, seconds: u64) -> Result<(), String> {
    let started = Instant::now();
    let mut last: Vec<Option<String>> = vec![None; targets.len()];
    let mut done = vec![false; targets.len()];
    loop {
        for (i, t) in targets.iter().enumerate() {
            if done[i] {
                continue;
            }
            match look(c, t, until)? {
                State::Ready => {
                    done[i] = true;
                    match until {
                        // A kind without a notion of ready has nothing to report.
                        Until::Ready => match t.resource.kind.as_str() {
                            "Job" => println!("{} completed", t.label()),
                            "Deployment" | "StatefulSet" | "DaemonSet" | "Pod" => println!("{} is ready", t.label()),
                            _ => {}
                        },
                        Until::Gone => println!("{} is gone", t.label()),
                        Until::Condition(kind) => println!("{} has the condition {kind}", t.label()),
                    }
                }
                State::Failed(why) => return Err(format!("{}: {why}.{}", t.label(), pods::why_not_ready(c, t))),
                State::Waiting(what) => {
                    if last[i].as_deref() != Some(what.as_str()) {
                        println!("Waiting for {}: {what}", t.label());
                        last[i] = Some(what);
                    }
                }
            }
        }
        if done.iter().all(|d| *d) {
            return Ok(());
        }
        if started.elapsed() >= Duration::from_secs(seconds) {
            let late: Vec<(usize, &Target)> = targets.iter().enumerate().filter(|(i, _)| !done[*i]).collect();
            let names: Vec<String> = late.iter().map(|(i, t)| format!("{} ({})", t.label(), last[*i].clone().unwrap_or_else(|| "not looked at".into()))).collect();
            let notes: String = late.iter().map(|(_, t)| pods::why_not_ready(c, t)).collect();
            return Err(format!(
                "After {seconds} seconds this {}: {}.{notes}",
                match until {
                    Until::Gone => "is still there",
                    _ => "isn't ready",
                },
                names.join("; ")
            ));
        }
        std::thread::sleep(LOOK_EVERY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn waiting(kind: &str, o: Value) -> String {
        match state(kind, &o) {
            State::Waiting(w) => w,
            other => panic!("expected waiting, got {other:?}"),
        }
    }

    #[test]
    fn deployments() {
        let d = |generation, observed, want, updated, total, available| {
            json!({"metadata": {"generation": generation}, "spec": {"replicas": want}, "status": {"observedGeneration": observed, "updatedReplicas": updated, "replicas": total, "availableReplicas": available}})
        };
        assert_eq!(state("Deployment", &d(2, 2, 3, 3, 3, 3)), State::Ready);
        assert!(waiting("Deployment", d(3, 2, 3, 3, 3, 3)).contains("hasn't picked up"));
        assert_eq!(waiting("Deployment", d(2, 2, 3, 1, 3, 3)), "new pods: 1 of 3");
        assert_eq!(waiting("Deployment", d(2, 2, 3, 3, 4, 3)), "old pods still to go: 1");
        assert_eq!(waiting("Deployment", d(2, 2, 3, 3, 3, 2)), "ready pods: 2 of 3");
        // No replicas wanted: ready with none.
        assert_eq!(state("Deployment", &d(1, 1, 0, 0, 0, 0)), State::Ready);
        let stuck = json!({"metadata": {"generation": 1}, "spec": {"replicas": 1}, "status": {"observedGeneration": 1, "conditions": [{"type": "Progressing", "status": "False", "reason": "ProgressDeadlineExceeded", "message": "ReplicaSet \"web-1\" has timed out progressing."}]}});
        assert!(matches!(state("Deployment", &stuck), State::Failed(w) if w.contains("timed out progressing")));
    }

    #[test]
    fn stateful_sets_and_daemon_sets() {
        let s = |want, ready, updated, current: &str, update: &str, partition| {
            json!({"metadata": {"generation": 1}, "spec": {"replicas": want, "updateStrategy": {"type": "RollingUpdate", "rollingUpdate": {"partition": partition}}},
                   "status": {"observedGeneration": 1, "readyReplicas": ready, "updatedReplicas": updated, "currentRevision": current, "updateRevision": update}})
        };
        assert_eq!(state("StatefulSet", &s(3, 3, 3, "b", "b", 0)), State::Ready);
        assert_eq!(waiting("StatefulSet", s(3, 2, 3, "b", "b", 0)), "ready pods: 2 of 3");
        assert_eq!(waiting("StatefulSet", s(3, 3, 1, "a", "b", 0)), "replaced pods: 1 of 3");
        assert_eq!(waiting("StatefulSet", s(3, 3, 3, "a", "b", 0)), "the last pods are being replaced");
        assert_eq!(state("StatefulSet", &s(3, 3, 1, "a", "b", 2)), State::Ready, "a partition of 2 replaces one pod");
        let on_delete = json!({"metadata": {"generation": 1}, "spec": {"replicas": 2, "updateStrategy": {"type": "OnDelete"}}, "status": {"observedGeneration": 1, "readyReplicas": 2, "currentRevision": "a", "updateRevision": "b"}});
        assert_eq!(state("StatefulSet", &on_delete), State::Ready);

        let d = |want, updated, available| json!({"metadata": {"generation": 4}, "status": {"observedGeneration": 4, "desiredNumberScheduled": want, "updatedNumberScheduled": updated, "numberAvailable": available}});
        assert_eq!(state("DaemonSet", &d(5, 5, 5)), State::Ready);
        assert_eq!(waiting("DaemonSet", d(5, 2, 5)), "replaced pods: 2 of 5");
        assert_eq!(waiting("DaemonSet", d(1, 1, 0)), "ready pods: 0 of 1");
    }

    #[test]
    fn jobs_pods_and_the_rest() {
        let done = json!({"status": {"conditions": [{"type": "Complete", "status": "True"}]}});
        assert_eq!(state("Job", &done), State::Ready);
        let failed = json!({"status": {"conditions": [{"type": "Failed", "status": "True", "reason": "BackoffLimitExceeded", "message": "Job has reached the specified backoff limit"}]}});
        assert!(matches!(state("Job", &failed), State::Failed(w) if w.contains("BackoffLimitExceeded: Job has reached")));
        assert_eq!(waiting("Job", json!({"spec": {"completions": 3}, "status": {"succeeded": 1, "active": 2}})), "1 of 3 done, 2 running, 0 failed so far");

        assert_eq!(state("Pod", &json!({"status": {"phase": "Running", "conditions": [{"type": "Ready", "status": "True"}]}})), State::Ready);
        assert_eq!(state("Pod", &json!({"status": {"phase": "Succeeded"}})), State::Ready);
        assert_eq!(waiting("Pod", json!({"status": {"phase": "Pending"}})), "the pod is pending");
        let pulling = json!({"status": {"phase": "Pending", "containerStatuses": [{"name": "web", "state": {"waiting": {"reason": "ImagePullBackOff", "message": "Back-off pulling image \"acme/shop:9\""}}}]}});
        assert!(waiting("Pod", pulling).contains("ImagePullBackOff"));
        assert!(matches!(state("Pod", &json!({"status": {"phase": "Failed", "message": "evicted"}})), State::Failed(w) if w.contains("evicted")));

        assert_eq!(state("ConfigMap", &json!({})), State::Ready);
        let c = json!({"status": {"conditions": [{"type": "Available", "status": "True"}]}});
        assert!(condition(&c, "available").is_some() && condition(&c, "Ready").is_none());
    }
}
