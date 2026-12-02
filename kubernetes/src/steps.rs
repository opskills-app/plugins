//! The runbook steps.

use std::io::Write;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::api::{self, Resource, name_of, namespace_of};
use crate::cluster::{Cluster, JSON_PATCH, MERGE, STRATEGIC};
use crate::ready::{self, LOOK_EVERY, Target, Until};
use crate::{encode, exec, flag, list, manifest, now_rfc3339, number, output, pods, setting, table};

/// The steps, as the manifest names them.
const STEPS: &[&str] = &["apply", "delete", "wait", "restart", "scale", "set-image", "rollback", "logs", "exec", "job", "get", "cordon", "uncordon", "drain"];

pub fn run(name: &str) -> Result<(), String> {
    if !STEPS.contains(&name) {
        return Err(format!("This plugin has no step {name:?}. It has: {}.", STEPS.join(", ")));
    }
    let c = Cluster::from_settings()?;
    match name {
        "apply" => apply(&c),
        "delete" => delete(&c),
        "wait" => wait(&c),
        "restart" => restart(&c),
        "scale" => scale(&c),
        "set-image" => set_image(&c),
        "rollback" => rollback(&c),
        "logs" => logs(&c),
        "exec" => exec_step(&c),
        "job" => job(&c),
        "get" => get(&c),
        "cordon" => cordon(&c, true),
        "uncordon" => cordon(&c, false),
        _ => drain(&c),
    }
}

fn required(key: &str, label: &str) -> Result<String, String> {
    setting(key).ok_or_else(|| format!("\"{label}\" is empty."))
}

fn wait_seconds() -> Result<u64, String> {
    Ok(number("WAIT_SECONDS", "Wait at most")?.unwrap_or(300))
}

/// The namespace of an object of this kind: its own, or the step's.
fn namespace_for(c: &Cluster, resource: &Resource, own: &str) -> String {
    if !resource.namespaced {
        String::new()
    } else if own.is_empty() {
        c.default_namespace()
    } else {
        own.to_string()
    }
}

fn in_namespace(resource: &Resource, namespace: &str) -> String {
    if resource.namespaced { format!(" in the namespace {namespace}") } else { String::new() }
}

/// An object without the parts that change on their own, to see whether a change did
/// anything.
fn settled(object: &Value) -> Value {
    let mut o = object.clone();
    if let Some(m) = o.get_mut("metadata").and_then(Value::as_object_mut) {
        for k in ["managedFields", "resourceVersion", "generation"] {
            m.remove(k);
        }
    }
    if let Some(top) = o.as_object_mut() {
        top.remove("status");
    }
    o
}

// ---------------------------------------------------------------------------- apply

fn apply(c: &Cluster) -> Result<(), String> {
    let docs = manifest::from_settings()?;
    let (dry, force) = (flag("DRY_RUN", false), flag("FORCE", true));
    let mut targets = Vec::new();
    let (mut created, mut changed, mut same) = (0, 0, 0);
    for mut doc in docs {
        let (api_version, kind) = (doc["apiVersion"].as_str().unwrap_or("").to_string(), doc["kind"].as_str().unwrap_or("").to_string());
        let resource = api::for_manifest(c, &api_version, &kind)?;
        let name = name_of(&doc).to_string();
        if name.is_empty() {
            return Err(format!("The {kind} in the manifest has a generateName and no name, so it would be a new object at every run. Give it a name, or use the step that runs a job."));
        }
        let namespace = namespace_for(c, &resource, namespace_of(&doc));
        if resource.namespaced {
            doc["metadata"]["namespace"] = json!(namespace);
        }
        let label = resource.label(&name);
        let path = resource.item(&namespace, &name);
        let before = c.get(&path)?;
        let before = if before.found() { Some(before.ok(&format!("Looking at {label}"))?) } else { None };
        let query = format!("?fieldManager=opskills&force={force}{}", if dry { "&dryRun=All" } else { "" });
        let answer = c.call("PATCH", &format!("{path}{query}"), Some((crate::cluster::APPLY, doc.to_string().as_bytes())), None)?;
        if answer.status == 409 {
            return Err(format!("{label}: {} Another tool set those fields. Turn on \"Take over fields other tools set\" to apply anyway.", answer.why()));
        }
        if answer.status == 404 && resource.namespaced {
            return Err(format!("{label}: {}. Does the namespace {namespace} exist? A manifest can create it: put a Namespace first.", answer.why()));
        }
        let after = answer.ok(&format!("Applying {label}"))?;
        let what = match &before {
            None => {
                created += 1;
                "created"
            }
            Some(b) if settled(b) == settled(&after) => {
                same += 1;
                "unchanged"
            }
            Some(_) => {
                changed += 1;
                "configured"
            }
        };
        println!("{label} {what}{}", if dry { " (dry run)" } else { "" });
        targets.push(Target { resource, namespace, name });
    }
    output("created", &created.to_string());
    output("configured", &changed.to_string());
    output("unchanged", &same.to_string());
    if dry {
        println!("Dry run: the cluster checked the manifest and nothing was changed.");
        return Ok(());
    }
    if flag("WAIT", true) {
        ready::wait(c, &targets, &Until::Ready, wait_seconds()?)?;
    }
    Ok(())
}

// --------------------------------------------------------------------------- delete

/// The objects a step names with a kind and names or a label selector.
fn named_targets(c: &Cluster) -> Result<(Resource, String, Vec<String>, Option<String>), String> {
    let resource = api::named(c, &required("KIND", "Kind")?)?;
    let namespace = namespace_for(c, &resource, "");
    let (names, selector) = (list("NAME"), setting("SELECTOR"));
    match (names.is_empty(), &selector) {
        (false, Some(_)) => Err("Both a name and a label selector are set. Give one of them.".into()),
        (true, None) => Err("Give a name or a label selector. Every object of a kind at once isn't offered.".into()),
        (false, None) => Ok((resource, namespace, names, None)),
        (true, Some(s)) => {
            let found = api::list(c, &resource, Some(&namespace), &[("labelSelector", s.clone())])?;
            Ok((resource, namespace, found.iter().map(|o| name_of(o).to_string()).collect(), selector))
        }
    }
}

fn delete(c: &Cluster) -> Result<(), String> {
    let ignore_missing = flag("IGNORE_MISSING", true);
    let mut targets: Vec<Target> = Vec::new();
    if setting("MANIFEST").is_some() || setting("FILE").is_some() {
        if setting("KIND").is_some() || setting("NAME").is_some() || setting("SELECTOR").is_some() {
            return Err("Both a manifest and a kind, name or selector are set. Give the manifest, or the kind with a name or selector.".into());
        }
        for doc in manifest::from_settings()? {
            let resource = api::for_manifest(c, doc["apiVersion"].as_str().unwrap_or(""), doc["kind"].as_str().unwrap_or(""))?;
            let name = name_of(&doc).to_string();
            if name.is_empty() {
                return Err(format!("The {} in the manifest has a generateName and no name, so there is nothing to delete by.", resource.kind));
            }
            let namespace = namespace_for(c, &resource, namespace_of(&doc));
            targets.push(Target { resource, namespace, name });
        }
        // What was made last goes first: a Namespace at the top would take the rest with it.
        targets.reverse();
    } else {
        let (resource, namespace, names, selector) = named_targets(c)?;
        if names.is_empty() {
            let what = format!("No {} matches {}{}.", resource.kind.to_lowercase(), selector.unwrap_or_default(), in_namespace(&resource, &namespace));
            if ignore_missing {
                println!("{what} Nothing to delete.");
                output("deleted", "0");
                return Ok(());
            }
            return Err(what);
        }
        targets = names.into_iter().map(|name| Target { resource: resource.clone(), namespace: namespace.clone(), name }).collect();
    }
    let mut going = Vec::new();
    for t in targets {
        let answer = c.delete(&format!("{}?propagationPolicy=Background", t.resource.item(&t.namespace, &t.name)))?;
        if !answer.found() {
            if !ignore_missing {
                return Err(format!("There is no {}{}.", t.label(), in_namespace(&t.resource, &t.namespace)));
            }
            println!("{} was already gone", t.label());
            continue;
        }
        answer.ok(&format!("Deleting {}", t.label()))?;
        println!("{} deleted", t.label());
        going.push(t);
    }
    output("deleted", &going.len().to_string());
    if flag("WAIT", true) && !going.is_empty() {
        ready::wait(c, &going, &Until::Gone, wait_seconds()?)?;
    }
    Ok(())
}

// ----------------------------------------------------------------------------- wait

/// What "Wait for" says: ready, deleted, or a condition's name.
fn until(text: Option<&str>) -> Until {
    let t = text.unwrap_or("ready").trim();
    match t.to_lowercase().as_str() {
        "" | "ready" | "rollout" | "complete" | "completed" => Until::Ready,
        "deleted" | "delete" | "gone" => Until::Gone,
        _ => Until::Condition(t.strip_prefix("condition=").unwrap_or(t).trim().to_string()),
    }
}

fn wait(c: &Cluster) -> Result<(), String> {
    let until = until(setting("FOR").as_deref());
    let seconds = wait_seconds()?;
    let started = Instant::now();
    let mut told = false;
    loop {
        let (resource, namespace, names, selector) = named_targets(c)?;
        if !names.is_empty() {
            let targets: Vec<Target> = names.into_iter().map(|name| Target { resource: resource.clone(), namespace: namespace.clone(), name }).collect();
            return ready::wait(c, &targets, &until, seconds.saturating_sub(started.elapsed().as_secs()));
        }
        let what = format!("no {} matches {}{}", resource.kind.to_lowercase(), selector.unwrap_or_default(), in_namespace(&resource, &namespace));
        if until == Until::Gone {
            println!("Nothing to wait for: {what}.");
            return Ok(());
        }
        if started.elapsed() >= Duration::from_secs(seconds) {
            return Err(format!("After {seconds} seconds still {what}."));
        }
        if !told {
            println!("Waiting: {what} yet");
            told = true;
        }
        std::thread::sleep(LOOK_EVERY);
    }
}

// -------------------------------------------------- restart, scale, set-image, rollback

/// The workload a step names with "Kind" and "Name", as the cluster has it now.
fn workload(c: &Cluster, default_kind: &str) -> Result<(Target, Value), String> {
    let resource = api::named(c, &setting("KIND").unwrap_or_else(|| default_kind.to_string()))?;
    let name = required("NAME", "Name")?;
    let namespace = namespace_for(c, &resource, "");
    let answer = c.get(&resource.item(&namespace, &name))?;
    if !answer.found() {
        return Err(format!("There is no {}{}.", resource.label(&name), in_namespace(&resource, &namespace)));
    }
    let object = answer.ok(&format!("Looking at {}", resource.label(&name)))?;
    Ok((Target { resource, namespace, name }, object))
}

fn wait_for_rollout(c: &Cluster, target: Target) -> Result<(), String> {
    if flag("WAIT", true) {
        ready::wait(c, &[target], &Until::Ready, wait_seconds()?)?;
    }
    Ok(())
}

fn path_of(t: &Target) -> String {
    t.resource.item(&t.namespace, &t.name)
}

fn restart(c: &Cluster) -> Result<(), String> {
    let (target, _) = workload(c, "deployment")?;
    if !matches!(target.resource.kind.as_str(), "Deployment" | "StatefulSet" | "DaemonSet") {
        return Err(format!("A {} can't be restarted this way. Deployments, stateful sets and daemon sets can.", target.resource.kind.to_lowercase()));
    }
    // The note every tool leaves for a restart: a changed pod template makes the
    // workload replace its pods the way its update strategy says.
    let change = json!({"spec": {"template": {"metadata": {"annotations": {"kubectl.kubernetes.io/restartedAt": now_rfc3339()}}}}});
    c.patch(&path_of(&target), STRATEGIC, &change)?.ok(&format!("Restarting {}", target.label()))?;
    println!("{} restarted: its pods are being replaced", target.label());
    wait_for_rollout(c, target)
}

fn scale(c: &Cluster) -> Result<(), String> {
    let wanted = number("REPLICAS", "Replicas")?.ok_or("\"Replicas\" is empty.")?;
    let (target, object) = workload(c, "deployment")?;
    let Some(before) = object.pointer("/spec/replicas").and_then(Value::as_u64) else {
        return Err(format!("A {} has no number of replicas to set.", target.resource.kind.to_lowercase()));
    };
    output("previous_replicas", &before.to_string());
    if before == wanted {
        println!("{} already has {wanted} replicas", target.label());
    } else {
        c.patch(&path_of(&target), MERGE, &json!({"spec": {"replicas": wanted}}))?.ok(&format!("Scaling {}", target.label()))?;
        println!("{} scaled from {before} to {wanted} replicas", target.label());
    }
    wait_for_rollout(c, target)
}

fn set_image(c: &Cluster) -> Result<(), String> {
    let image = required("IMAGE", "Image")?;
    let (target, object) = workload(c, "deployment")?;
    let containers: Vec<(&str, &str)> = object
        .pointer("/spec/template/spec/containers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| Some((c.get("name")?.as_str()?, c.get("image").and_then(Value::as_str).unwrap_or(""))))
        .collect();
    if containers.is_empty() {
        return Err(format!("A {} has no containers whose image could be set.", target.resource.kind.to_lowercase()));
    }
    let names = || containers.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ");
    let (container, before) = match setting("CONTAINER") {
        Some(w) => *containers.iter().find(|(n, _)| *n == w).ok_or_else(|| format!("{} has no container {w:?}. It has: {}.", target.label(), names()))?,
        None if containers.len() == 1 => containers[0],
        None => return Err(format!("{} has several containers. Say which one: {}.", target.label(), names())),
    };
    output("previous_image", before);
    if before == image {
        println!("{} already runs {image} in its container {container}", target.label());
    } else {
        let change = json!({"spec": {"template": {"spec": {"containers": [{"name": container, "image": image}]}}}});
        c.patch(&path_of(&target), STRATEGIC, &change)?.ok(&format!("Setting the image of {}", target.label()))?;
        println!("{}: container {container} goes from {before} to {image}", target.label());
    }
    wait_for_rollout(c, target)
}

const REVISION: &str = "deployment.kubernetes.io/revision";

fn revision_of(object: &Value) -> Option<u64> {
    object.pointer("/metadata/annotations")?.get(REVISION)?.as_str()?.parse().ok()
}

/// The earlier state a deployment goes back to: the given revision, or the newest one
/// before the current. Each of a deployment's replica sets keeps one revision.
fn earlier(sets: &[Value], current: u64, wanted: Option<u64>) -> Result<&Value, String> {
    let mut have: Vec<u64> = sets.iter().filter_map(revision_of).collect();
    have.sort_unstable();
    let listed = have.iter().map(u64::to_string).collect::<Vec<_>>().join(", ");
    let pick = match wanted {
        Some(w) if w == current => return Err(format!("revision {w} is the one it runs now.")),
        Some(w) => have.iter().copied().find(|r| *r == w).ok_or_else(|| format!("it has no revision {w}. It has: {listed}."))?,
        None => have.iter().copied().filter(|r| *r < current).max().ok_or("it has no earlier revision to go back to.")?,
    };
    Ok(sets.iter().find(|s| revision_of(s) == Some(pick)).expect("picked from these"))
}

fn rollback(c: &Cluster) -> Result<(), String> {
    let (target, object) = workload(c, "deployment")?;
    if target.resource.kind != "Deployment" {
        return Err(format!("Rolling back is for deployments; {} is a {}.", target.name, target.resource.kind.to_lowercase()));
    }
    let uid = object.pointer("/metadata/uid").and_then(Value::as_str).unwrap_or("");
    let selector = object.pointer("/spec/selector").and_then(api::selector_text).ok_or_else(|| format!("{} has no selector.", target.label()))?;
    let sets: Vec<Value> = api::list(c, &api::named(c, "replicaset")?, Some(&target.namespace), &[("labelSelector", selector)])?
        .into_iter()
        .filter(|s| s.pointer("/metadata/ownerReferences").and_then(Value::as_array).into_iter().flatten().any(|o| o.get("uid").and_then(Value::as_str) == Some(uid)))
        .collect();
    let current = revision_of(&object).unwrap_or(0);
    let to = earlier(&sets, current, number("REVISION", "Revision")?).map_err(|e| format!("{}: {e}", target.label()))?;
    let mut template = to.pointer("/spec/template").cloned().unwrap_or(Value::Null);
    // The label that ties pods to one replica set isn't part of the deployment's own template.
    if let Some(labels) = template.pointer_mut("/metadata/labels").and_then(Value::as_object_mut) {
        labels.remove("pod-template-hash");
    }
    let images: Vec<&str> = template.pointer("/spec/containers").and_then(Value::as_array).into_iter().flatten().filter_map(|c| c.get("image").and_then(Value::as_str)).collect();
    c.patch(&path_of(&target), JSON_PATCH, &json!([{"op": "replace", "path": "/spec/template", "value": template}]))?.ok(&format!("Rolling back {}", target.label()))?;
    let revision = revision_of(to).unwrap_or(0);
    println!("{} rolled back from revision {current} to revision {revision} ({})", target.label(), images.join(", "));
    output("from_revision", &current.to_string());
    output("to_revision", &revision.to_string());
    wait_for_rollout(c, target)
}

// ------------------------------------------------------------------------ logs, exec

/// Standard output that remembers whether its last line was ended.
struct Lines<W: Write> {
    inner: W,
    open: bool,
}

impl<W: Write> Lines<W> {
    fn end_line(&mut self) {
        if self.open {
            let _ = self.inner.write_all(b"\n");
            self.open = false;
        }
        let _ = self.inner.flush();
    }
}

impl<W: Write> Write for Lines<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if let Some(last) = buf.last() {
            self.open = *last != b'\n';
        }
        self.inner.write_all(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// The pods a step with "Pod or workload" and "Label selector" means.
fn step_pods(c: &Cluster) -> Result<(String, Vec<Value>), String> {
    let namespace = c.default_namespace();
    let found = pods::find(c, &namespace, setting("TARGET").as_deref(), setting("SELECTOR").as_deref())?;
    if found.is_empty() {
        return Err(format!("No pod matches in the namespace {namespace}."));
    }
    Ok((namespace, found))
}

/// The most pods one step reads or runs in.
const MAX_PODS: usize = 50;

fn logs(c: &Cluster) -> Result<(), String> {
    let (namespace, found) = step_pods(c)?;
    let tail = number("TAIL", "Last lines")?.unwrap_or(100);
    let since = number("SINCE_SECONDS", "Since")?;
    let (previous, timestamps, wanted) = (flag("PREVIOUS", false), flag("TIMESTAMPS", false), setting("CONTAINER"));
    let mut out = Lines { inner: std::io::stdout().lock(), open: false };
    let (mut read, mut refused) = (0usize, Vec::new());
    let mut streams = 0usize;
    for pod in found.iter().take(MAX_PODS) {
        let name = name_of(pod);
        let containers: Vec<String> = match &wanted {
            Some(w) => vec![pods::container(pod, Some(w))?],
            None => pod.pointer("/spec/containers").and_then(Value::as_array).into_iter().flatten().filter_map(|c| c.get("name").and_then(Value::as_str).map(str::to_string)).collect(),
        };
        let headed = found.len() > 1 || containers.len() > 1;
        for container in containers {
            streams += 1;
            if headed {
                out.end_line();
                let _ = writeln!(out, "== {name} ({container}) ==");
            }
            let mut query = format!("container={}&tailLines={tail}", encode(&container));
            if let Some(s) = since {
                query.push_str(&format!("&sinceSeconds={s}"));
            }
            if previous {
                query.push_str("&previous=true");
            }
            if timestamps {
                query.push_str("&timestamps=true");
            }
            match c.stream(&format!("/api/v1/namespaces/{}/pods/{}/log?{query}", encode(&namespace), encode(name)), |bytes| {
                let _ = out.write_all(bytes);
            })? {
                Ok(()) => read += 1,
                Err(answer) => {
                    out.end_line();
                    let _ = writeln!(out, "(no log: {})", answer.why());
                    refused.push(format!("{name} ({container}): {}", answer.why()));
                }
            }
            out.end_line();
        }
    }
    if found.len() > MAX_PODS {
        let _ = writeln!(out, "({} more pods match; these are the first {MAX_PODS} by name)", found.len() - MAX_PODS);
    }
    drop(out);
    output("pods", &found.len().min(MAX_PODS).to_string());
    if read == 0 && streams > 0 {
        return Err(format!("No log could be read: {}", refused.join("; ")));
    }
    Ok(())
}

fn exec_step(c: &Cluster) -> Result<(), String> {
    let command = required("COMMAND", "Command")?;
    if command.len() > exec::MAX_COMMAND {
        return Err(format!("The command is {} characters; at most {} fit. Put a longer script in the image, or in a ConfigMap the pod mounts.", command.len(), exec::MAX_COMMAND));
    }
    let shell = setting("SHELL").unwrap_or_else(|| "/bin/sh".into());
    let (namespace, found) = step_pods(c)?;
    let running: Vec<&Value> = found.iter().filter(|p| pods::is_running(p)).collect();
    if running.is_empty() {
        let said: Vec<String> = found.iter().take(3).map(|p| format!("{} is {}", name_of(p), pods::trouble(p).unwrap_or_else(|| p.pointer("/status/phase").and_then(Value::as_str).unwrap_or("not running").to_lowercase()))).collect();
        return Err(format!("None of the {} matching pods is running: {}.", found.len(), said.join("; ")));
    }
    let chosen: Vec<&Value> = if flag("EVERY", false) { running.into_iter().take(MAX_PODS).collect() } else { vec![running.iter().copied().find(|p| pods::is_ready(p)).unwrap_or(running[0])] };
    let wanted = setting("CONTAINER");
    let words = [shell, "-c".to_string(), command];
    let mut failed = Vec::new();
    let mut out = Lines { inner: std::io::stdout().lock(), open: false };
    let mut err = std::io::stderr().lock();
    for pod in &chosen {
        let name = name_of(pod);
        let container = pods::container(pod, wanted.as_deref())?;
        if chosen.len() > 1 {
            out.end_line();
            let _ = writeln!(out, "== {name} ==");
        }
        let ended = exec::run(c, &namespace, name, &container, &words, &mut out, &mut err)?;
        out.end_line();
        match &ended {
            exec::Ended::Code(0) => {}
            exec::Ended::Code(n) => failed.push(format!("exit code {n} in pod {name}")),
            exec::Ended::Refused(why) if why.contains("no such file or directory") || why.contains("executable file not found") => {
                failed.push(format!("pod {name}: the container has no {}. Set \"Shell\" to one its image has ({why})", words[0]));
            }
            exec::Ended::Refused(why) => failed.push(format!("pod {name}: {why}")),
        }
        if chosen.len() == 1 {
            let _ = writeln!(out, "::output pod={name}");
            if let exec::Ended::Code(n) = ended {
                let _ = writeln!(out, "::output exit_code={n}");
            }
        }
    }
    drop(out);
    if !failed.is_empty() {
        return Err(format!("The command failed: {}.", failed.join("; ")));
    }
    if chosen.len() > 1 {
        println!("The command succeeded in {} pods.", chosen.len());
    }
    Ok(())
}

// ------------------------------------------------------------------------------ job

/// A name for a job started by hand from a CronJob: the CronJob's name, cut so that
/// the whole stays a valid name, and something of this run.
fn manual_job_name(cronjob: &str, run: &str, attempt: &str) -> String {
    let mut tail: String = run.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_lowercase();
    tail = tail.chars().rev().take(8).collect::<Vec<_>>().into_iter().rev().collect();
    if tail.is_empty() {
        tail = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0).to_string();
    }
    if attempt != "1" && !attempt.is_empty() {
        tail.push_str(&format!("-{attempt}"));
    }
    let room = 63usize.saturating_sub("-manual-".len() + tail.len());
    let head: String = cronjob.chars().take(room).collect();
    format!("{}-manual-{tail}", head.trim_end_matches(['-', '.']))
}

/// The Job a CronJob would start, to start now.
fn job_from_cronjob(cronjob: &Value, name: &str, namespace: &str) -> Value {
    let mut annotations = cronjob.pointer("/spec/jobTemplate/metadata/annotations").cloned().filter(Value::is_object).unwrap_or_else(|| json!({}));
    annotations["cronjob.kubernetes.io/instantiate"] = json!("manual");
    json!({
        "apiVersion": "batch/v1",
        "kind": "Job",
        "metadata": {
            "name": name,
            "namespace": namespace,
            "labels": cronjob.pointer("/spec/jobTemplate/metadata/labels").cloned().unwrap_or_else(|| json!({})),
            "annotations": annotations,
            // The CronJob owns it, so its history limits tidy it up like its own jobs.
            "ownerReferences": [{"apiVersion": "batch/v1", "kind": "CronJob", "name": name_of(cronjob), "uid": cronjob.pointer("/metadata/uid").cloned().unwrap_or(Value::Null), "controller": true}],
        },
        "spec": cronjob.pointer("/spec/jobTemplate/spec").cloned().unwrap_or_else(|| json!({})),
    })
}

fn job(c: &Cluster) -> Result<(), String> {
    let jobs = api::named(c, "job")?;
    let has_manifest = setting("MANIFEST").is_some() || setting("FILE").is_some();
    let mut job = match setting("CRONJOB") {
        Some(_) if has_manifest => return Err("Both a manifest and a CronJob are set. Give one of them.".into()),
        Some(from) => {
            let namespace = c.default_namespace();
            let cronjobs = api::named(c, "cronjob")?;
            let answer = c.get(&cronjobs.item(&namespace, &from))?;
            if !answer.found() {
                return Err(format!("There is no {} in the namespace {namespace}.", cronjobs.label(&from)));
            }
            let cronjob = answer.ok(&format!("Looking at {}", cronjobs.label(&from)))?;
            let name = manual_job_name(&from, &std::env::var("OPSKILLS_RUN_ID").unwrap_or_default(), &std::env::var("OPSKILLS_ATTEMPT").unwrap_or_default());
            job_from_cronjob(&cronjob, &name, &namespace)
        }
        None => {
            let mut docs = manifest::from_settings().map_err(|e| if has_manifest { e } else { "This doesn't say which job to run. Paste a Job's manifest, or name a CronJob.".to_string() })?;
            if docs.len() != 1 || docs[0]["kind"] != "Job" {
                let kinds: Vec<&str> = docs.iter().filter_map(|d| d["kind"].as_str()).collect();
                return Err(format!("This step runs one Job. The manifest has: {}. Apply other objects with the apply step first.", kinds.join(", ")));
            }
            docs.remove(0)
        }
    };
    let namespace = namespace_for(c, &jobs, namespace_of(&job));
    job["metadata"]["namespace"] = json!(namespace);

    let fixed = name_of(&job).to_string();
    if !fixed.is_empty() {
        let earlier = Target { resource: jobs.clone(), namespace: namespace.clone(), name: fixed.clone() };
        if c.get(&path_of(&earlier))?.found() {
            if !flag("REPLACE", true) {
                return Err(format!("There already is a {} in the namespace {namespace}. Turn on \"Replace an earlier job of the same name\", or give this one another name.", earlier.label()));
            }
            c.delete(&format!("{}?propagationPolicy=Foreground", path_of(&earlier)))?.ok(&format!("Deleting the earlier {}", earlier.label()))?;
            println!("An earlier {} is removed first", earlier.label());
            ready::wait(c, &[earlier], &Until::Gone, 120)?;
        }
    }
    let created = c.post(&jobs.collection(Some(&namespace)), &job)?.ok("Starting the job")?;
    let target = Target { resource: jobs, namespace: namespace.clone(), name: name_of(&created).to_string() };
    println!("{} started", target.label());
    output("job", &target.name);

    let seconds = number("WAIT_SECONDS", "Wait at most")?.unwrap_or(600);
    let result = ready::wait(c, std::slice::from_ref(&target), &Until::Ready, seconds);
    if flag("LOGS", true) {
        let its_pods = api::list(c, &api::pods(), Some(&namespace), &[("labelSelector", format!("job-name={}", target.name))]).unwrap_or_default();
        let mut out = Lines { inner: std::io::stdout().lock(), open: false };
        for pod in its_pods.iter().take(MAX_PODS) {
            let name = name_of(pod);
            let _ = writeln!(out, "== the log of pod {name} ==");
            let streamed = c.stream(&format!("/api/v1/namespaces/{}/pods/{}/log?tailLines=2000", encode(&namespace), encode(name)), |bytes| {
                let _ = out.write_all(bytes);
            });
            out.end_line();
            if let Ok(Err(answer)) = streamed {
                let _ = writeln!(out, "(no log: {})", answer.why());
            }
        }
    }
    result?;
    if flag("DELETE_AFTER", false) {
        c.delete(&format!("{}?propagationPolicy=Background", path_of(&target)))?.ok(&format!("Deleting {}", target.label()))?;
        println!("{} deleted", target.label());
    }
    Ok(())
}

// ------------------------------------------------------------------------------ get

/// An object as people want to read it: without the bookkeeping, and for a Secret
/// without its values.
fn readable(mut object: Value) -> Value {
    if let Some(m) = object.get_mut("metadata").and_then(Value::as_object_mut) {
        m.remove("managedFields");
    }
    if object.get("kind").and_then(Value::as_str) == Some("Secret") {
        for part in ["data", "stringData"] {
            if let Some(values) = object.get_mut(part).and_then(Value::as_object_mut) {
                for v in values.values_mut() {
                    *v = json!("(hidden)");
                }
            }
        }
    }
    object
}

fn get(c: &Cluster) -> Result<(), String> {
    let resource = api::named(c, &required("KIND", "Kind")?)?;
    let everywhere = flag("ALL_NAMESPACES", false) && resource.namespaced;
    let namespace = namespace_for(c, &resource, "");
    let (names, selector) = (list("NAME"), setting("SELECTOR"));
    if !names.is_empty() && (selector.is_some() || everywhere) {
        return Err("A name goes with one namespace and no label selector. Give the name, or a selector.".into());
    }
    let format = setting("OUTPUT").unwrap_or_else(|| "table".into());
    let as_table = format == "table";
    let accept = as_table.then_some("application/json;as=Table;v=v1;g=meta.k8s.io,application/json");
    let query = selector.map(|s| format!("?labelSelector={}", encode(&s))).unwrap_or_default();
    let paths: Vec<String> = if names.is_empty() { vec![format!("{}{query}", resource.collection((!everywhere).then_some(namespace.as_str())))] } else { names.iter().map(|n| resource.item(&namespace, n)).collect() };
    let mut answers = Vec::new();
    for (i, path) in paths.iter().enumerate() {
        let answer = c.call("GET", path, None, accept)?;
        if !answer.found() && !names.is_empty() {
            return Err(format!("There is no {}{}.", resource.label(&names[i]), in_namespace(&resource, &namespace)));
        }
        answers.push(answer.ok(&format!("Getting {}", resource.plural))?);
    }
    let mut out = std::io::stdout().lock();
    if as_table {
        let mut lines: Vec<String> = Vec::new();
        for a in &answers {
            let part = table::csv(a, everywhere).ok_or("The cluster didn't answer with a table. Choose JSON or YAML as the output.")?;
            lines.extend(part.into_iter().skip(usize::from(!lines.is_empty())));
        }
        let count = lines.len().saturating_sub(1);
        if count == 0 {
            let _ = writeln!(out, "No {} found{}.", resource.plural, if everywhere { String::new() } else { in_namespace(&resource, &namespace) });
        } else {
            let _ = writeln!(out, "::view csv\n{}\n::endview", lines.join("\n"));
        }
        let _ = writeln!(out, "::output count={count}");
        return Ok(());
    }
    let mut objects: Vec<Value> = Vec::new();
    for a in answers {
        match a.get("items").and_then(Value::as_array) {
            Some(items) if names.is_empty() => objects.extend(items.iter().cloned().map(|mut o| {
                // Items of a list don't say their kind; the list does.
                if o.get("kind").is_none() {
                    o["kind"] = json!(resource.kind);
                    o["apiVersion"] = json!(resource.api_version());
                }
                readable(o)
            })),
            _ => objects.push(readable(a)),
        }
    }
    let count = objects.len();
    let shown = if !names.is_empty() && count == 1 { objects.remove(0) } else { Value::Array(objects) };
    if format == "yaml" {
        let _ = write!(out, "{}", serde_norway::to_string(&shown).map_err(|e| format!("The answer can't be written as YAML: {e}."))?);
    } else {
        let _ = writeln!(out, "::view json\n{}\n::endview", serde_json::to_string_pretty(&shown).unwrap_or_default());
    }
    let _ = writeln!(out, "::output count={count}");
    Ok(())
}

// ------------------------------------------------------------- cordon, uncordon, drain

/// The first part of a host name: `node-1` of `node-1.acme.example`.
fn short(name: &str) -> String {
    name.split('.').next().unwrap_or(name).to_lowercase()
}

/// Which of the cluster's nodes a name means: the node called that, or the one node
/// whose name or host name has the same first part.
fn match_node<'a>(nodes: &'a [Value], wanted: &str) -> Result<&'a Value, String> {
    if let Some(exact) = nodes.iter().find(|n| name_of(n) == wanted) {
        return Ok(exact);
    }
    let hostname = |n: &'a Value| n.pointer("/metadata/labels").and_then(|l| l.get("kubernetes.io/hostname")).and_then(Value::as_str).unwrap_or("");
    let close: Vec<&Value> = nodes.iter().filter(|n| short(name_of(n)) == short(wanted) || (!hostname(n).is_empty() && short(hostname(n)) == short(wanted))).collect();
    match close.as_slice() {
        [one] => Ok(one),
        [] => Err(format!("The cluster has no node called {wanted:?}. Its nodes: {}.", nodes.iter().map(name_of).collect::<Vec<_>>().join(", "))),
        several => Err(format!("{wanted:?} could be several nodes: {}. Give the node's full name.", several.iter().map(|n| name_of(n)).collect::<Vec<_>>().join(", "))),
    }
}

/// The node a step is about: the one it names, or the one called like the run's host.
fn node(c: &Cluster) -> Result<Value, String> {
    let (wanted, from_host) = match setting("NODE") {
        Some(n) => (n, false),
        None => (std::env::var("OPSKILLS_HOST_NAME").ok().filter(|h| !h.trim().is_empty()).ok_or("This doesn't say which node. Give the node's name.")?, true),
    };
    let nodes = api::list(c, &api::nodes(), None, &[])?;
    match_node(&nodes, wanted.trim()).cloned().map_err(|e| if from_host { format!("{e} (\"Node\" is empty, so the run's host {wanted} was looked for. Give the node's name if it differs.)") } else { e })
}

fn set_schedulable(c: &Cluster, node: &Value, on: bool) -> Result<bool, String> {
    let nodes = api::nodes();
    let name = name_of(node);
    let cordoned = node.pointer("/spec/unschedulable").and_then(Value::as_bool) == Some(true);
    if cordoned != on {
        return Ok(false);
    }
    let change = json!({"spec": {"unschedulable": if on { Value::Null } else { json!(true) }}});
    c.patch(&nodes.item("", name), MERGE, &change)?.ok(&format!("Changing {}", nodes.label(name)))?;
    Ok(true)
}

fn cordon(c: &Cluster, cordon: bool) -> Result<(), String> {
    let node = node(c)?;
    let label = api::nodes().label(name_of(&node));
    let changed = set_schedulable(c, &node, !cordon)?;
    println!(
        "{label} {}",
        match (cordon, changed) {
            (true, true) => "cordoned: no new pods are placed on it",
            (true, false) => "was already cordoned",
            (false, true) => "uncordoned: pods can be placed on it again",
            (false, false) => "wasn't cordoned",
        }
    );
    output("node", name_of(&node));
    Ok(())
}

/// What draining does with one pod.
#[derive(Debug, PartialEq)]
enum Fate {
    Evict,
    /// Stays, and why that is fine.
    Leave(&'static str),
    /// Would be lost: the drain doesn't start unless a setting allows it.
    Refuse(&'static str),
}

fn fate(pod: &Value, force: bool, emptydir: bool) -> Fate {
    if pod.pointer("/metadata/annotations").and_then(|a| a.get("kubernetes.io/config.mirror")).is_some() {
        return Fate::Leave("a static pod of the node itself");
    }
    if matches!(pod.pointer("/status/phase").and_then(Value::as_str), Some("Succeeded" | "Failed")) {
        return Fate::Evict;
    }
    let owner = pod.pointer("/metadata/ownerReferences").and_then(Value::as_array).into_iter().flatten().find(|o| o.get("controller").and_then(Value::as_bool) == Some(true));
    if owner.and_then(|o| o.get("kind").and_then(Value::as_str)) == Some("DaemonSet") {
        return Fate::Leave("a daemon set's pod, which belongs on every node");
    }
    if owner.is_none() && !force {
        return Fate::Refuse("has no controller that would start it again elsewhere (turn on \"Also pods nothing would start again\")");
    }
    let keeps_data = pod.pointer("/spec/volumes").and_then(Value::as_array).into_iter().flatten().any(|v| v.get("emptyDir").is_some());
    if keeps_data && !emptydir {
        return Fate::Refuse("keeps data in an emptyDir volume, which is lost with the pod (turn on \"Also pods with emptyDir data\")");
    }
    Fate::Evict
}

fn drain(c: &Cluster) -> Result<(), String> {
    let node = node(c)?;
    let name = name_of(&node).to_string();
    let label = api::nodes().label(&name);
    let (force, emptydir) = (flag("FORCE", false), flag("DELETE_EMPTYDIR", false));
    let grace = number("GRACE_SECONDS", "Grace period")?;
    let seconds = wait_seconds()?;
    let on_node = api::list(c, &api::pods(), None, &[("fieldSelector", format!("spec.nodeName={name}"))])?;
    let who = |p: &Value| format!("{}/{}", namespace_of(p), name_of(p));

    // Nothing is touched before it is clear that everything may go.
    let refused: Vec<String> = on_node
        .iter()
        .filter_map(|p| match fate(p, force, emptydir) {
            Fate::Refuse(why) => Some(format!("pod {} {why}", who(p))),
            _ => None,
        })
        .collect();
    if !refused.is_empty() {
        return Err(format!("{label} isn't drained, and nothing was changed: {}.", refused.join("; ")));
    }
    if set_schedulable(c, &node, false)? {
        println!("{label} cordoned");
    }
    let mut left = 0;
    let mut waiting: Vec<(&Value, bool)> = Vec::new();
    for p in &on_node {
        match fate(p, force, emptydir) {
            Fate::Leave(why) => {
                left += 1;
                println!("left: pod {} ({why})", who(p));
            }
            _ => waiting.push((p, false)),
        }
    }
    let total = waiting.len();
    let started = Instant::now();
    let mut held: Vec<String> = Vec::new();
    while !waiting.is_empty() {
        let mut still = Vec::new();
        for (p, asked) in waiting {
            let path = api::pods().item(namespace_of(p), name_of(p));
            if asked {
                // Asked to go: gone when its name is free, or taken by a new pod.
                let now = c.get(&path)?;
                let same = now.found() && now.body.pointer("/metadata/uid") == p.pointer("/metadata/uid");
                if same {
                    still.push((p, true));
                }
                continue;
            }
            let mut eviction = json!({"apiVersion": "policy/v1", "kind": "Eviction", "metadata": {"name": name_of(p), "namespace": namespace_of(p)}});
            if let Some(g) = grace {
                eviction["deleteOptions"] = json!({"gracePeriodSeconds": g});
            }
            let answer = c.post(&format!("{path}/eviction"), &eviction)?;
            match answer.status {
                404 => {}
                // A disruption budget says not now: ask again in a moment.
                429 => {
                    if !held.contains(&who(p)) {
                        println!("Waiting: a disruption budget holds back pod {}", who(p));
                        held.push(who(p));
                    }
                    still.push((p, false));
                }
                _ => {
                    answer.ok(&format!("Evicting pod {}", who(p)))?;
                    println!("evicted: pod {}", who(p));
                    still.push((p, true));
                }
            }
        }
        waiting = still;
        if waiting.is_empty() {
            break;
        }
        if started.elapsed() >= Duration::from_secs(seconds) {
            let names: Vec<String> = waiting.iter().map(|(p, asked)| format!("{}{}", who(p), if *asked { " (still stopping)" } else { " (held back by a disruption budget)" })).collect();
            return Err(format!("After {seconds} seconds {label} still has: {}. The node stays cordoned.", names.join(", ")));
        }
        std::thread::sleep(LOOK_EVERY);
    }
    println!("{label} drained: {total} {} evicted, {left} left on it", if total == 1 { "pod" } else { "pods" });
    output("node", &name);
    output("evicted", &total.to_string());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The manifest and the program agree on the steps, and every step and the source
    /// end with the same settings for the cluster.
    #[test]
    fn the_manifest_matches() {
        let manifest = include_str!("../opskills-plugin.toml");
        let value = |block: &str, key: &str| block.lines().find_map(|l| l.strip_prefix(&format!("{key} = \""))).map(|v| v.trim_end_matches('"').to_string());
        let mut steps = Vec::new();
        for block in manifest.split("\n[[provides]]\n").skip(1) {
            let name = value(block, "name").unwrap();
            let kind = value(block, "type").unwrap();
            let keys: Vec<String> = block.split("[[provides.settings]]").skip(1).filter_map(|s| value(s, "key")).collect();
            let needs_namespace = kind == "step" && !["cordon", "uncordon", "drain"].contains(&name.as_str());
            let mut cluster = vec!["SERVER", "TOKEN", "CA", "KUBECONFIG", "CONTEXT"];
            if needs_namespace {
                cluster.push("NAMESPACE");
            }
            assert!(keys.len() > cluster.len(), "{name}");
            assert_eq!(&keys[keys.len() - cluster.len()..], cluster.as_slice(), "{name}: the cluster's settings come last, in this order");
            if kind == "step" {
                assert!(block.contains(&format!("args = [\"step\", \"{name}\"]")), "{name}");
                steps.push(name);
            } else {
                assert!(name == "nodes" && block.contains("args = [\"nodes\"]"));
            }
        }
        assert_eq!(steps, STEPS);
        assert!(manifest.contains(&format!("\nversion = \"{}\"\n", env!("CARGO_PKG_VERSION"))));
    }

    #[test]
    fn what_a_change_did() {
        let a = json!({"metadata": {"name": "web", "resourceVersion": "10", "generation": 2, "managedFields": [{"manager": "kubectl"}]}, "spec": {"replicas": 2}, "status": {"replicas": 2}});
        let mut b = a.clone();
        b["metadata"]["resourceVersion"] = json!("11");
        b["metadata"]["managedFields"] = json!([{"manager": "opskills"}]);
        b["status"]["replicas"] = json!(1);
        assert_eq!(settled(&a), settled(&b));
        b["spec"]["replicas"] = json!(3);
        assert_ne!(settled(&a), settled(&b));
    }

    #[test]
    fn what_to_wait_for() {
        assert_eq!(until(None), Until::Ready);
        assert_eq!(until(Some(" Ready ")), Until::Ready);
        assert_eq!(until(Some("deleted")), Until::Gone);
        assert_eq!(until(Some("condition=Available")), Until::Condition("Available".into()));
        assert_eq!(until(Some("Established")), Until::Condition("Established".into()));
    }

    #[test]
    fn going_back_a_revision() {
        let set = |revision: &str, image: &str| json!({"metadata": {"name": format!("web-{revision}"), "annotations": {REVISION: revision}}, "spec": {"template": {"spec": {"containers": [{"image": image}]}}}});
        let sets = [set("1", "shop:1"), set("4", "shop:4"), set("3", "shop:3"), json!({"metadata": {"name": "odd"}})];
        assert_eq!(name_of(earlier(&sets, 4, None).unwrap()), "web-3");
        assert_eq!(name_of(earlier(&sets, 4, Some(1)).unwrap()), "web-1");
        assert!(earlier(&sets, 4, Some(2)).unwrap_err().contains("It has: 1, 3, 4."));
        assert!(earlier(&sets, 4, Some(4)).unwrap_err().contains("runs now"));
        assert!(earlier(&sets[..1], 1, None).unwrap_err().contains("no earlier revision"));
    }

    #[test]
    fn names_for_manual_jobs() {
        assert_eq!(manual_job_name("nightly-report", "019ae2f4-7c11-7b3a-9d2e-5f60a1b2c3d4", "1"), "nightly-report-manual-a1b2c3d4");
        assert_eq!(manual_job_name("nightly-report", "019ae2f4-7c11-7b3a-9d2e-5f60a1b2c3d4", "2"), "nightly-report-manual-a1b2c3d4-2");
        let long = manual_job_name(&"x".repeat(80), "abcdef0123456789", "1");
        assert_eq!(long.len(), 63);
        assert!(long.ends_with("-manual-23456789"));
        assert!(manual_job_name("a", "", "").starts_with("a-manual-1"));

        let cronjob = json!({"metadata": {"name": "nightly", "uid": "u-1"}, "spec": {"jobTemplate": {"metadata": {"labels": {"app": "report"}}, "spec": {"backoffLimit": 0, "template": {"spec": {"restartPolicy": "Never"}}}}}});
        let job = job_from_cronjob(&cronjob, "nightly-manual-x", "shop");
        assert_eq!((job["metadata"]["name"].as_str(), job["metadata"]["namespace"].as_str()), (Some("nightly-manual-x"), Some("shop")));
        assert_eq!(job["metadata"]["labels"]["app"], "report");
        assert_eq!(job["metadata"]["annotations"]["cronjob.kubernetes.io/instantiate"], "manual");
        assert_eq!((job["metadata"]["ownerReferences"][0]["uid"].as_str(), job["spec"]["backoffLimit"].as_i64()), (Some("u-1"), Some(0)));
    }

    #[test]
    fn secrets_stay_hidden_in_output() {
        let s = readable(json!({"kind": "Secret", "metadata": {"name": "db", "managedFields": [1]}, "data": {"password": "aHVudGVyMg=="}, "stringData": {"user": "shop"}}));
        assert_eq!((s["data"]["password"].as_str(), s["stringData"]["user"].as_str()), (Some("(hidden)"), Some("(hidden)")));
        assert!(s["metadata"].get("managedFields").is_none());
        let c = readable(json!({"kind": "ConfigMap", "data": {"a": "1"}}));
        assert_eq!(c["data"]["a"], "1");
    }

    #[test]
    fn which_node_and_which_pods_go() {
        let n = |name: &str, hostname: &str| json!({"metadata": {"name": name, "labels": {"kubernetes.io/hostname": hostname}}});
        let nodes = [n("ip-10-0-1-5.eu-west-1.compute.internal", "ip-10-0-1-5"), n("node-2.acme.example", "node-2"), n("node-3", "node-3")];
        assert_eq!(name_of(match_node(&nodes, "node-3").unwrap()), "node-3");
        assert_eq!(name_of(match_node(&nodes, "node-2").unwrap()), "node-2.acme.example");
        assert_eq!(name_of(match_node(&nodes, "IP-10-0-1-5").unwrap()), "ip-10-0-1-5.eu-west-1.compute.internal");
        assert!(match_node(&nodes, "node-9").unwrap_err().contains("Its nodes: ip-10-0-1-5"));
        let twins = [n("web.a.example", "web"), n("web.b.example", "web")];
        assert!(match_node(&twins, "web").unwrap_err().contains("could be several"));

        let owned = |kind: &str| json!({"metadata": {"ownerReferences": [{"kind": kind, "controller": true}]}, "spec": {"volumes": [{"configMap": {}}]}, "status": {"phase": "Running"}});
        assert_eq!(fate(&owned("ReplicaSet"), false, false), Fate::Evict);
        assert!(matches!(fate(&owned("DaemonSet"), true, true), Fate::Leave(_)));
        let bare = json!({"metadata": {}, "status": {"phase": "Running"}});
        assert!(matches!(fate(&bare, false, false), Fate::Refuse(w) if w.contains("no controller")));
        assert_eq!(fate(&bare, true, false), Fate::Evict);
        let scratch = json!({"metadata": {"ownerReferences": [{"kind": "ReplicaSet", "controller": true}]}, "spec": {"volumes": [{"emptyDir": {}}]}, "status": {"phase": "Running"}});
        assert!(matches!(fate(&scratch, false, false), Fate::Refuse(w) if w.contains("emptyDir")));
        assert_eq!(fate(&scratch, false, true), Fate::Evict);
        let mirror = json!({"metadata": {"annotations": {"kubernetes.io/config.mirror": "abc"}}, "status": {"phase": "Running"}});
        assert!(matches!(fate(&mirror, true, true), Fate::Leave(_)));
        let done = json!({"metadata": {}, "spec": {"volumes": [{"emptyDir": {}}]}, "status": {"phase": "Succeeded"}});
        assert_eq!(fate(&done, false, false), Fate::Evict);
    }
}
