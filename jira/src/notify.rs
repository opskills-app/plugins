//! The runbook notifications. OpSkills gives the run's document on stdin and the
//! settings, filled in, as variables; a `::notice` line says what was done.

use std::io::Read;

use serde_json::Value;

use crate::issues::{self, Move, Moved, NewIssue};
use crate::site::Site;
use crate::text;
use crate::{flag, list, notice, required, setting};

pub fn run(name: &str) -> Result<(), String> {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).map_err(|e| format!("The run's document can't be read: {e}."))?;
    let doc: Value = serde_json::from_str(&input).map_err(|e| format!("The run's document isn't JSON: {e}."))?;
    let site = Site::from_settings()?;
    match name {
        "comment" => comment(&site, &doc),
        "create" => create(&site, &doc),
        "move" => move_issue(&site, &doc),
        _ => Err(format!("This Jira plugin has no notification called {name:?}. It has comment, create and move.")),
    }
}

fn comment(site: &Site, doc: &Value) -> Result<(), String> {
    let key = issues::issue_key(&required("ISSUE", "Issue")?, "Issue")?;
    let body = setting("TEXT").unwrap_or_else(|| text::comment(doc));
    issues::comment(site, &key, &body)?;
    notice(&format!("Commented on {key}"));
    Ok(())
}

/// The open issues this notification opened for the runbook, newest first.
fn open_for_runbook(site: &Site, doc: &Value, project: Option<&str>, limit: usize) -> Result<Vec<String>, String> {
    let label = text::runbook_label(doc);
    let mut jql = format!("labels = {} AND statusCategory != Done ORDER BY created DESC", issues::jql_text(&label));
    if let Some(p) = project {
        jql = format!("project = {} AND {jql}", issues::jql_text(&p.trim().to_uppercase()));
    }
    let (found, _) = issues::search(site, &jql, &[], limit)?;
    Ok(found.iter().filter_map(|i| i.get("key").and_then(Value::as_str)).map(str::to_string).collect())
}

fn create(site: &Site, doc: &Value) -> Result<(), String> {
    let project = required("PROJECT", "Project")?;
    let label = text::runbook_label(doc);
    if flag("ONE_OPEN", true)
        && let Some(open) = open_for_runbook(site, doc, Some(&project), 1)?.into_iter().next()
    {
        issues::comment(site, &open, &text::comment(doc))?;
        notice(&format!("Commented on {open}, still open from an earlier run"));
        return Ok(());
    }
    let mut labels = list("LABELS");
    if !labels.contains(&label) {
        labels.push(label);
    }
    let new = NewIssue {
        project,
        kind: setting("TYPE").unwrap_or_else(|| "Task".into()),
        summary: setting("SUMMARY").unwrap_or_else(|| text::headline(doc)),
        description: Some(setting("DESCRIPTION").unwrap_or_else(|| text::description(doc))),
        priority: setting("PRIORITY"),
        labels,
        assignee: setting("ASSIGNEE"),
        parent: None,
        extra: issues::extra_fields(setting("FIELDS").as_deref())?,
    };
    let made = issues::create(site, &new)?;
    notice(&format!("Created {}", made.key));
    Ok(())
}

fn move_issue(site: &Site, doc: &Value) -> Result<(), String> {
    let status = setting("STATUS").unwrap_or_else(|| "Done".into());
    let resolution = setting("RESOLUTION");
    let comment = setting("COMMENT").unwrap_or_else(|| text::comment(doc));
    let keys = match setting("ISSUE") {
        Some(given) => vec![issues::issue_key(&given, "Issue")?],
        None => open_for_runbook(site, doc, None, 10)?,
    };
    if keys.is_empty() {
        notice("No open issue for this runbook: nothing to move");
        return Ok(());
    }
    let mut said = Vec::new();
    for key in &keys {
        match issues::move_issue(site, &Move { key, status: &status, resolution: resolution.as_deref(), comment: Some(&comment) })? {
            Moved::Already(now) => said.push(format!("{key} is in {now} already")),
            Moved::Done { from, to, .. } => said.push(format!("Moved {key} from {from} to {to}")),
        }
    }
    notice(&said.join("; "));
    Ok(())
}
