//! The runbook steps. Each runs once for the whole run (scope = "run" in the manifest)
//! and hands on what later steps and conditions need as outputs.

use std::fmt::Write as _;

use serde_json::Value;

use crate::issues::{self, Changes, Move, Moved, NewIssue};
use crate::site::Site;
use crate::{list, output, required, setting};

pub fn run(name: &str) -> Result<(), String> {
    let site = Site::from_settings()?;
    match name {
        "create" => create(&site),
        "comment" => comment(&site),
        "move" => move_step(&site),
        "update" => update(&site),
        "get" => get(&site),
        "search" => search(&site),
        _ => Err(format!("This Jira plugin has no step called {name:?}. It has create, comment, move, update, get and search.")),
    }
}

fn issue_setting() -> Result<String, String> {
    issues::issue_key(&required("ISSUE", "Issue")?, "Issue")
}

fn create(site: &Site) -> Result<(), String> {
    let new = NewIssue {
        project: required("PROJECT", "Project")?,
        kind: setting("TYPE").unwrap_or_else(|| "Task".into()),
        summary: required("SUMMARY", "Summary")?,
        description: setting("DESCRIPTION"),
        priority: setting("PRIORITY"),
        labels: list("LABELS"),
        assignee: setting("ASSIGNEE"),
        parent: setting("PARENT"),
        extra: issues::extra_fields(setting("FIELDS").as_deref())?,
    };
    let made = issues::create(site, &new)?;
    let url = site.browse(&made.key);
    println!("Created {}: {}", made.key, issues::summary_line(&new.summary));
    println!("{url}");
    output("key", &made.key);
    output("id", &made.id);
    output("url", &url);
    Ok(())
}

fn comment(site: &Site) -> Result<(), String> {
    let key = issue_setting()?;
    let id = issues::comment(site, &key, &required("TEXT", "Comment")?)?;
    let url = issues::comment_link(site, &key, &id);
    println!("Commented on {key}.");
    println!("{url}");
    output("comment_id", &id);
    output("url", &url);
    Ok(())
}

fn move_step(site: &Site) -> Result<(), String> {
    let key = issue_setting()?;
    let status = required("STATUS", "Status")?;
    let resolution = setting("RESOLUTION");
    let comment = setting("COMMENT");
    let moved = issues::move_issue(site, &Move { key: &key, status: &status, resolution: resolution.as_deref(), comment: comment.as_deref() })?;
    let now = match moved {
        Moved::Already(now) => {
            println!("{key} is in {now} already: nothing to do.");
            if let Some(c) = &comment {
                issues::comment(site, &key, c)?;
                println!("Added the comment.");
            }
            now
        }
        Moved::Done { from, to, resolution_set } => {
            println!("Moved {key} from {from} to {to}.");
            if resolution.is_some() && !resolution_set {
                println!("Its transition has no resolution to set, so Jira's workflow set it, if it does.");
            }
            to
        }
    };
    println!("{}", site.browse(&key));
    output("status", &now);
    Ok(())
}

fn update(site: &Site) -> Result<(), String> {
    let key = issue_setting()?;
    let changes = Changes {
        summary: setting("SUMMARY"),
        description: setting("DESCRIPTION"),
        priority: setting("PRIORITY"),
        assignee: setting("ASSIGNEE"),
        add_labels: list("LABELS_ADD"),
        remove_labels: list("LABELS_REMOVE"),
        extra: issues::extra_fields(setting("FIELDS").as_deref())?,
    };
    if changes.is_empty() {
        return Err("Nothing to change: fill in at least one of the step's fields.".into());
    }
    let changed = issues::update(site, &key, &changes)?;
    println!("Updated {key}: {}.", changed.join(", "));
    println!("{}", site.browse(&key));
    Ok(())
}

/// To do, in progress or done, from the key of a status's category.
pub fn category(key: &str) -> &'static str {
    match key {
        "new" => "todo",
        "indeterminate" => "in_progress",
        "done" => "done",
        _ => "unknown",
    }
}

fn get(site: &Site) -> Result<(), String> {
    let key = issue_setting()?;
    let more = issues::resolve_fields(site, &list("FIELDS"))?;
    let mut wanted = String::from("summary,status,assignee,priority,resolution,issuetype,labels,reporter,created,updated");
    for f in &more {
        let _ = write!(wanted, ",{}", f.id);
    }
    let doc = issues::issue(site, &key, &wanted)?;
    let field = |id: &str| doc.pointer(&format!("/fields/{id}")).map(issues::field_text).unwrap_or_default();
    let key = doc.get("key").and_then(Value::as_str).unwrap_or(&key).to_string();
    let mut values: Vec<(String, String)> = vec![
        ("key".into(), key.clone()),
        ("summary".into(), field("summary")),
        ("status".into(), doc.pointer("/fields/status/name").and_then(Value::as_str).unwrap_or("").into()),
        ("category".into(), category(doc.pointer("/fields/status/statusCategory/key").and_then(Value::as_str).unwrap_or("")).into()),
        ("assignee".into(), field("assignee")),
        ("priority".into(), field("priority")),
        ("resolution".into(), field("resolution")),
        ("type".into(), field("issuetype")),
        ("labels".into(), field("labels")),
        ("reporter".into(), field("reporter")),
        ("created".into(), field("created")),
        ("updated".into(), field("updated")),
        ("url".into(), site.browse(&key)),
    ];
    for f in &more {
        values.push((f.id.clone(), field(&f.id)));
    }
    println!("::view keyvalue");
    for (k, v) in &values {
        let label = more.iter().find(|f| f.id == *k).map(|f| format!("{} ({})", f.name, f.id)).unwrap_or_else(|| k.clone());
        println!("{label}={}", v.replace(['\n', '\r'], " "));
    }
    println!("::endview");
    for (k, v) in &values {
        output(k, v);
    }
    Ok(())
}

/// A CSV cell.
pub fn csv(s: &str) -> String {
    let s = s.replace(['\n', '\r'], " ");
    if s.contains([',', '"']) || s.starts_with(' ') || s.ends_with(' ') { format!("\"{}\"", s.replace('"', "\"\"")) } else { s }
}

fn search(site: &Site) -> Result<(), String> {
    let jql = required("JQL", "JQL")?;
    let limit = match setting("LIMIT") {
        None => 50,
        Some(v) => v.parse::<usize>().ok().filter(|n| (1..=1000).contains(n)).ok_or_else(|| format!("\"At most\" must be a whole number from 1 to 1000, not {v:?}."))?,
    };
    let fail_when = setting("FAIL_WHEN").unwrap_or_else(|| "never".into());
    if !matches!(fail_when.as_str(), "never" | "found" | "none_found") {
        return Err(format!("\"Fail the step when\" is {fail_when:?}; it can be never, found or none_found."));
    }
    let mut named = list("FIELDS");
    if named.is_empty() {
        named = vec!["summary".into(), "status".into(), "assignee".into()];
    }
    let columns = issues::resolve_fields(site, &named)?;
    issues::check_jql(site, &jql)?;
    let ids: Vec<String> = columns.iter().map(|f| f.id.clone()).collect();
    let (found, more) = issues::search(site, &jql, &ids, limit)?;
    let keys: Vec<String> = found.iter().filter_map(|i| i.get("key").and_then(Value::as_str)).map(str::to_string).collect();
    let count = keys.len();
    println!("{}", match (count, more) {
        (0, _) => "Found no issues.".to_string(),
        (1, _) => "Found 1 issue.".to_string(),
        (n, false) => format!("Found {n} issues."),
        (n, true) => format!("Found more than {n} issues; read the first {n}."),
    });
    if count > 0 {
        let mut table = vec![std::iter::once("Key".to_string()).chain(columns.iter().map(|f| csv(&f.name))).collect::<Vec<_>>().join(",")];
        for i in &found {
            let mut row = vec![csv(i.get("key").and_then(Value::as_str).unwrap_or(""))];
            row.extend(columns.iter().map(|f| csv(&i.pointer(&format!("/fields/{}", f.id)).map(issues::field_text).unwrap_or_default())));
            table.push(row.join(","));
        }
        println!("::view csv\n{}\n::endview", table.join("\n"));
    }
    output("count", &count.to_string());
    output("keys", &keys.join(","));
    output("first", keys.first().map(String::as_str).unwrap_or(""));
    match fail_when.as_str() {
        "found" if count > 0 => Err(format!("The search found {}: {}. The step fails when it finds any.", if count == 1 { "an issue".to_string() } else { format!("{count} issues") }, keys.iter().take(10).cloned().collect::<Vec<_>>().join(", "))),
        "none_found" if count == 0 => Err("The search found no issues. The step fails when it finds none.".into()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_and_categories() {
        assert_eq!(csv("plain"), "plain");
        assert_eq!(csv("a, b"), "\"a, b\"");
        assert_eq!(csv("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv("two\nlines"), "two lines");
        assert_eq!(category("indeterminate"), "in_progress");
        assert_eq!(category("done"), "done");
    }
}
