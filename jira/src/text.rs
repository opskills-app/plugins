//! Text for Jira, in its wiki markup: what a notification writes when its settings leave
//! the words to the plugin.

use serde_json::Value;

/// Text with Jira's markup characters taken literally.
pub fn plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '|' | '[' | ']' | '{' | '}' | '*' | '_') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Lines shown as they are, in a {noformat} block.
pub fn block(lines: &[String]) -> String {
    let body: Vec<String> = lines.iter().map(|l| l.replace("{noformat}", "{ noformat}")).collect();
    format!("{{noformat}}\n{}\n{{noformat}}", body.join("\n"))
}

/// 3725 seconds as 1h 2m 5s.
pub fn duration(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, secs % 3600 / 60, secs % 60);
    match (h, m) {
        (0, 0) => format!("{s}s"),
        (0, _) => format!("{m}m {s}s"),
        _ => format!("{h}h {m}m {s}s"),
    }
}

fn text<'a>(doc: &'a Value, path: &str) -> &'a str {
    doc.pointer(path).and_then(Value::as_str).unwrap_or("")
}

/// The run's last lines of output, when it has some.
fn tail(doc: &Value) -> Vec<String> {
    doc.get("output_tail").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
}

/// The run's one-line message, like "Deploy the shop failed (run 000123)", without the
/// link to the run that OpSkills puts at its end: an issue's summary has no room for it,
/// and comments and descriptions link the run on a line of their own.
pub fn headline(doc: &Value) -> String {
    let first = text(doc, "/text").trim().lines().next().unwrap_or("");
    let url = text(doc, "/run/url");
    let first = if url.is_empty() { first } else { first.strip_suffix(url).unwrap_or(first) }.trim();
    if first.is_empty() { format!("{} {}", text(doc, "/runbook/name"), text(doc, "/event")) } else { first.to_string() }
}

/// A link to the run, in markup, when OpSkills knows its own address.
fn run_link(doc: &Value, words: &str) -> Option<String> {
    let url = text(doc, "/run/url");
    (!url.is_empty()).then(|| format!("[{}|{url}]", plain(words)))
}

/// A comment about the run: its message, a link to it, and the end of a failed run's
/// output.
pub fn comment(doc: &Value) -> String {
    let mut out = plain(&headline(doc));
    if let Some(link) = run_link(doc, "Open the run in OpSkills") {
        out.push_str(&format!("\n{link}"));
    }
    if text(doc, "/event") == "failed" {
        let lines = tail(doc);
        if !lines.is_empty() {
            out.push_str(&format!("\n\nLast output:\n{}", block(&lines)));
        }
    }
    out
}

/// What an issue about the run says: the runbook, who started it, how long it took,
/// what failed and the end of its output.
pub fn description(doc: &Value) -> String {
    let event = text(doc, "/event");
    let runbook = text(doc, "/runbook/name");
    let mut out = format!("{}\n", plain(&headline(doc)));
    let mut rows: Vec<(String, String)> = vec![("Runbook".into(), plain(runbook))];
    let number = text(doc, "/run/number");
    match run_link(doc, &format!("Run {number}")) {
        Some(link) => rows.push(("Run".into(), link)),
        None if !number.is_empty() => rows.push(("Run".into(), plain(number))),
        None => {}
    }
    rows.push(("Event".into(), plain(event)));
    let by = text(doc, "/run/started_by");
    if !by.is_empty() {
        rows.push(("Started by".into(), plain(by)));
    }
    if let Some(secs) = doc.pointer("/run/duration_seconds").and_then(Value::as_u64) {
        rows.push(("Took".into(), duration(secs)));
    }
    if let Some(step) = doc.pointer("/run/failed_step").filter(|s| s.is_object()) {
        let mut what = plain(text(step, "/name"));
        let host = text(step, "/host");
        if !host.is_empty() {
            what.push_str(&format!(" on {}", plain(host)));
        }
        if let Some(code) = step.get("exit_code").and_then(Value::as_i64) {
            what.push_str(&format!(" (exit code {code})"));
        }
        rows.push(("Failed step".into(), what));
    }
    let error = text(doc, "/run/error");
    if !error.is_empty() {
        rows.push(("Error".into(), plain(error)));
    }
    let failed: Vec<String> = doc.get("hosts").and_then(Value::as_array).into_iter().flatten().filter(|h| text(h, "/status") == "failed").map(|h| plain(text(h, "/name"))).collect();
    if !failed.is_empty() {
        rows.push(("Failed hosts".into(), failed.join(", ")));
    }
    if let Some(inputs) = doc.pointer("/run/inputs").and_then(Value::as_object).filter(|i| !i.is_empty()) {
        let list: Vec<String> = inputs.iter().map(|(k, v)| format!("{} = {}", plain(k), plain(v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()).as_str()))).collect();
        rows.push(("Inputs".into(), list.join(", ")));
    }
    out.push('\n');
    for (k, v) in rows {
        out.push_str(&format!("||{k}|{v}|\n"));
    }
    let lines = tail(doc);
    if !lines.is_empty() {
        out.push_str(&format!("\nLast output:\n{}\n", block(&lines)));
    }
    out.push_str("\n_Opened by OpSkills._");
    out
}

/// The label "Open an issue" puts on the issues it opens for a runbook, so it finds the
/// one still open: opskills- and the runbook's ID.
pub fn runbook_label(doc: &Value) -> String {
    let id: String = text(doc, "/runbook/id").chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
    format!("opskills-{}", if id.is_empty() { "runbook" } else { &id })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn failed_run() -> Value {
        json!({
            "event": "failed", "text": "Deploy the shop failed (run 000042) https://ops.acme.example/#/runs/abc",
            "runbook": {"id": "0193a6f0-5b1e-7c2a-9d3e-acme00000001", "name": "Deploy the shop"},
            "run": {"number": "000042", "started_by": "maria", "duration_seconds": 75, "url": "https://ops.acme.example/#/runs/abc",
                    "failed_step": {"name": "Restart [web]", "host": "web-2", "exit_code": 3}, "error": null, "inputs": {"version": "2.4.1"}},
            "hosts": [{"id": "1", "name": "web-1", "status": "succeeded"}, {"id": "2", "name": "web-2", "status": "failed"}],
            "output_tail": ["starting", "error: port 8080 {noformat} busy"]
        })
    }

    #[test]
    fn markup_and_times() {
        assert_eq!(plain("a|b [c] *d*"), "a\\|b \\[c\\] \\*d\\*");
        assert_eq!(duration(5), "5s");
        assert_eq!(duration(75), "1m 15s");
        assert_eq!(duration(3725), "1h 2m 5s");
    }

    #[test]
    fn the_headline_leaves_the_link_out() {
        let mut doc = failed_run();
        assert_eq!(headline(&doc), "Deploy the shop failed (run 000042)");
        doc["text"] = json!("Deploy the shop failed (run 000042)");
        assert_eq!(headline(&doc), "Deploy the shop failed (run 000042)");
        doc["text"] = json!("");
        assert_eq!(headline(&doc), "Deploy the shop failed");
    }

    #[test]
    fn what_a_failed_run_writes() {
        let doc = failed_run();
        let c = comment(&doc);
        assert!(c.starts_with("Deploy the shop failed (run 000042)\n[Open the run in OpSkills|https://ops.acme.example/#/runs/abc]"), "{c}");
        assert!(c.contains("{noformat}\nstarting\nerror: port 8080 { noformat} busy\n{noformat}"), "{c}");
        let d = description(&doc);
        assert!(d.contains("||Run|[Run 000042|https://ops.acme.example/#/runs/abc]|"), "{d}");
        assert!(d.contains("||Took|1m 15s|"), "{d}");
        assert!(d.contains("||Failed step|Restart \\[web\\] on web-2 (exit code 3)|"), "{d}");
        assert!(d.contains("||Failed hosts|web-2|"), "{d}");
        assert!(d.contains("||Inputs|version = 2.4.1|"), "{d}");
        assert!(!d.contains("||Error|"), "{d}");
        assert_eq!(runbook_label(&doc), "opskills-0193a6f0-5b1e-7c2a-9d3e-acme00000001");
        let ok = json!({"event": "succeeded", "text": "Deploy the shop succeeded", "run": {}, "output_tail": ["fine"]});
        assert_eq!(comment(&ok), "Deploy the shop succeeded");
    }
}
