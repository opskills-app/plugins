//! What the steps and notifications do with issues, through Jira's REST API version 2.

use serde_json::{Map, Value, json};

use crate::encode;
use crate::site::{Refusal, Site};

/// Jira refuses a longer summary.
pub const MAX_SUMMARY: usize = 255;

/// A summary Jira takes: one line, cut to its limit.
pub fn summary_line(text: &str) -> String {
    let one: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= MAX_SUMMARY {
        return one;
    }
    let cut: String = one.chars().take(MAX_SUMMARY - 3).collect();
    format!("{}...", cut.trim_end())
}

/// An issue key someone gave, like OPS-123, checked so it can go in a URL.
pub fn issue_key(text: &str, label: &str) -> Result<String, String> {
    let key = text.trim().to_uppercase();
    let ok = key.split_once('-').is_some_and(|(project, number)| {
        !project.is_empty() && project.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && project.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !number.is_empty() && number.chars().all(|c| c.is_ascii_digit())
    });
    if ok { Ok(key) } else { Err(format!("\"{label}\" is {text:?} for this run, which isn't an issue key like OPS-123.")) }
}

/// The JSON object of "Other fields".
pub fn extra_fields(text: Option<&str>) -> Result<Map<String, Value>, String> {
    match text {
        None => Ok(Map::new()),
        Some(t) => match serde_json::from_str::<Value>(t) {
            Ok(Value::Object(m)) => Ok(m),
            Ok(_) => Err("\"Other fields\" must be a JSON object, like {\"customfield_10020\": 5}.".into()),
            Err(e) => Err(format!("\"Other fields\" isn't JSON: {e}.")),
        },
    }
}

/// A field's value as text: a name for an object, names separated by commas for a list.
pub fn field_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Array(items) => items.iter().map(field_text).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", "),
        Value::Object(o) => ["displayName", "name", "value", "key", "emailAddress"].iter().find_map(|k| o.get(*k).and_then(Value::as_str)).map(str::to_string).unwrap_or_else(|| v.to_string()),
    }
}

/// A field of the site, by its ID or its name.
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub id: String,
    pub name: String,
}

/// The fields someone named, as the site knows them: by ID, or by name without case.
pub fn resolve_fields(site: &Site, wanted: &[String]) -> Result<Vec<Field>, String> {
    if wanted.is_empty() {
        return Ok(vec![]);
    }
    let all = site.get("/rest/api/2/field", "The list of fields").map_err(|r| r.message)?;
    let all: Vec<Field> = all
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| Some(Field { id: f.get("id")?.as_str()?.to_string(), name: f.get("name").and_then(Value::as_str).unwrap_or("").to_string() }))
        .collect();
    wanted
        .iter()
        .map(|w| {
            all.iter()
                .find(|f| f.id == *w)
                .or_else(|| all.iter().find(|f| f.name.eq_ignore_ascii_case(w)))
                .or_else(|| all.iter().find(|f| f.id.eq_ignore_ascii_case(w)))
                .cloned()
                .ok_or_else(|| format!("This Jira has no field called {w:?}. Name a field as Jira shows it, like Story Points, or by its ID, like customfield_10020."))
        })
        .collect()
}

/// A user as Jira takes one in a field: on Jira Cloud an account ID (found by email when
/// given one), on Jira Data Center a user name. `none` is no one.
pub fn user(site: &Site, who: &str) -> Result<Value, String> {
    let who = who.trim();
    if who.eq_ignore_ascii_case("none") {
        return Ok(Value::Null);
    }
    if !site.is_cloud().map_err(|r| r.message)? {
        return Ok(json!({ "name": who }));
    }
    if !who.contains('@') {
        return Ok(json!({ "accountId": who }));
    }
    let found = site.get(&format!("/rest/api/2/user/search?query={}", encode(who)), "Finding the assignee").map_err(|r| r.message)?;
    let people: Vec<&Value> = found.as_array().into_iter().flatten().filter(|u| u.get("accountType").and_then(Value::as_str) != Some("app")).collect();
    let exact = people.iter().find(|u| u.get("emailAddress").and_then(Value::as_str).is_some_and(|e| e.eq_ignore_ascii_case(who)));
    let one = exact.or(if people.len() == 1 { people.first() } else { None });
    match one.and_then(|u| u.get("accountId")).and_then(Value::as_str) {
        Some(id) => Ok(json!({ "accountId": id })),
        None => Err(format!("No Jira user with the email {who} can be found. The account may hide its email: give its account ID instead.")),
    }
}

/// What a new issue gets.
#[derive(Default)]
pub struct NewIssue {
    pub project: String,
    pub kind: String,
    pub summary: String,
    pub description: Option<String>,
    pub priority: Option<String>,
    pub labels: Vec<String>,
    pub assignee: Option<String>,
    pub parent: Option<String>,
    pub extra: Map<String, Value>,
}

/// An issue Jira made.
pub struct Created {
    pub key: String,
    pub id: String,
}

/// Labels can't hold spaces: Jira refuses them.
pub fn check_labels(labels: &[String]) -> Result<(), String> {
    match labels.iter().find(|l| l.contains(char::is_whitespace)) {
        Some(l) => Err(format!("The label {l:?} has a space; Jira's labels can't.")),
        None => Ok(()),
    }
}

pub fn create(site: &Site, new: &NewIssue) -> Result<Created, String> {
    check_labels(&new.labels)?;
    let mut fields = new.extra.clone();
    fields.insert("project".into(), json!({ "key": new.project.trim().to_uppercase() }));
    fields.insert("issuetype".into(), json!({ "name": new.kind }));
    fields.insert("summary".into(), json!(summary_line(&new.summary)));
    if let Some(d) = &new.description {
        fields.insert("description".into(), json!(d));
    }
    if let Some(p) = &new.priority {
        fields.insert("priority".into(), json!({ "name": p }));
    }
    if !new.labels.is_empty() {
        fields.insert("labels".into(), json!(new.labels));
    }
    if let Some(a) = &new.assignee {
        fields.insert("assignee".into(), user(site, a)?);
    }
    if let Some(p) = &new.parent {
        fields.insert("parent".into(), json!({ "key": issue_key(p, "Parent issue")? }));
    }
    let made = site.post("/rest/api/2/issue", &json!({ "fields": fields }), &format!("Creating an issue in {}", new.project)).map_err(|r| r.message)?;
    let key = made.get("key").and_then(Value::as_str).ok_or("Jira made the issue but didn't say its key.")?.to_string();
    let id = made.get("id").and_then(Value::as_str).unwrap_or("").to_string();
    Ok(Created { key, id })
}

/// The issue, with the fields asked for. A missing issue says so plainly.
pub fn issue(site: &Site, key: &str, fields: &str) -> Result<Value, String> {
    site.get(&format!("/rest/api/2/issue/{}?fields={}", encode(key), encode(fields)), &format!("Reading {key}")).map_err(|r| missing(key, r))
}

fn missing(key: &str, r: Refusal) -> String {
    if r.status == 404 { format!("There is no issue {key}, or the connection's account can't see it.") } else { r.message }
}

/// Adds a comment; the comment's ID.
pub fn comment(site: &Site, key: &str, body: &str) -> Result<String, String> {
    let made = site.post(&format!("/rest/api/2/issue/{}/comment", encode(key)), &json!({ "body": body }), &format!("Commenting on {key}")).map_err(|r| missing(key, r))?;
    Ok(made.get("id").and_then(Value::as_str).unwrap_or("").to_string())
}

/// A link to one comment of an issue.
pub fn comment_link(site: &Site, key: &str, id: &str) -> String {
    if id.is_empty() { site.browse(key) } else { format!("{}?focusedCommentId={id}", site.browse(key)) }
}

/// One way out of an issue's status.
#[derive(Clone, Debug, PartialEq)]
pub struct Transition {
    pub id: String,
    pub name: String,
    pub to: String,
    /// The fields its screen has, like resolution.
    pub fields: Vec<String>,
}

pub fn transitions(site: &Site, key: &str) -> Result<Vec<Transition>, String> {
    let doc = site.get(&format!("/rest/api/2/issue/{}/transitions?expand=transitions.fields", encode(key)), &format!("Reading how {key} can move")).map_err(|r| missing(key, r))?;
    Ok(doc
        .get("transitions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|t| Transition {
            id: t.get("id").and_then(Value::as_str).unwrap_or("").to_string(),
            name: t.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
            to: t.pointer("/to/name").and_then(Value::as_str).unwrap_or("").to_string(),
            fields: t.get("fields").and_then(Value::as_object).map(|f| f.keys().cloned().collect()).unwrap_or_default(),
        })
        .collect())
}

/// The transition that gets to `wanted`: one that leads to a status of that name, or else
/// one of that name.
pub fn pick<'a>(list: &'a [Transition], wanted: &str) -> Option<&'a Transition> {
    list.iter().find(|t| t.to.eq_ignore_ascii_case(wanted)).or_else(|| list.iter().find(|t| t.name.eq_ignore_ascii_case(wanted)))
}

/// What a move did.
#[derive(Debug, PartialEq)]
pub enum Moved {
    /// The issue was in that status already.
    Already(String),
    /// From one status to another; whether the resolution asked for was set.
    Done { from: String, to: String, resolution_set: bool },
}

pub struct Move<'a> {
    pub key: &'a str,
    pub status: &'a str,
    pub resolution: Option<&'a str>,
    pub comment: Option<&'a str>,
}

pub fn move_issue(site: &Site, m: &Move) -> Result<Moved, String> {
    let now = issue(site, m.key, "status")?;
    let from = now.pointer("/fields/status/name").and_then(Value::as_str).unwrap_or("").to_string();
    if from.eq_ignore_ascii_case(m.status) {
        return Ok(Moved::Already(from));
    }
    let list = transitions(site, m.key)?;
    let Some(t) = pick(&list, m.status) else {
        let ways: Vec<String> = list.iter().filter(|t| !t.to.eq_ignore_ascii_case(&from)).map(|t| if t.name.eq_ignore_ascii_case(&t.to) { t.to.clone() } else { format!("{} ({})", t.to, t.name) }).collect();
        let ways = if ways.is_empty() { "nowhere, for this account".to_string() } else { ways.join(", ") };
        return Err(format!("{} is in {from}, and its workflow has no way from there to {:?}. From {from} it can go to: {ways}.", m.key, m.status));
    };
    let mut body = json!({ "transition": { "id": t.id } });
    let resolution_set = match m.resolution {
        Some(r) if t.fields.iter().any(|f| f == "resolution") => {
            body["fields"] = json!({ "resolution": { "name": r } });
            true
        }
        _ => false,
    };
    site.post(&format!("/rest/api/2/issue/{}/transitions", encode(m.key)), &body, &format!("Moving {} to {}", m.key, t.to)).map_err(|r| missing(m.key, r))?;
    // A comment sent with a transition that has no screen is dropped without a word, so
    // it goes on its own, once the issue has moved.
    if let Some(c) = m.comment {
        comment(site, m.key, c).map_err(|e| format!("{} moved from {from} to {}, but the comment wasn't added: {e}", m.key, t.to))?;
    }
    Ok(Moved::Done { from, to: t.to.clone(), resolution_set })
}

/// The changes "Update an issue" makes.
#[derive(Default)]
pub struct Changes {
    pub summary: Option<String>,
    pub description: Option<String>,
    pub priority: Option<String>,
    pub assignee: Option<String>,
    pub add_labels: Vec<String>,
    pub remove_labels: Vec<String>,
    pub extra: Map<String, Value>,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.summary.is_none() && self.description.is_none() && self.priority.is_none() && self.assignee.is_none() && self.add_labels.is_empty() && self.remove_labels.is_empty() && self.extra.is_empty()
    }
}

/// Changes an issue; the names of what it changed.
pub fn update(site: &Site, key: &str, c: &Changes) -> Result<Vec<String>, String> {
    check_labels(&c.add_labels)?;
    let mut fields = c.extra.clone();
    let mut changed: Vec<String> = c.extra.keys().cloned().collect();
    if let Some(s) = &c.summary {
        fields.insert("summary".into(), json!(summary_line(s)));
        changed.push("summary".into());
    }
    if let Some(d) = &c.description {
        fields.insert("description".into(), json!(d));
        changed.push("description".into());
    }
    if let Some(p) = &c.priority {
        fields.insert("priority".into(), json!({ "name": p }));
        changed.push("priority".into());
    }
    if let Some(a) = &c.assignee {
        fields.insert("assignee".into(), user(site, a)?);
        changed.push("assignee".into());
    }
    let mut labels: Vec<Value> = c.add_labels.iter().map(|l| json!({ "add": l })).collect();
    labels.extend(c.remove_labels.iter().map(|l| json!({ "remove": l })));
    let mut body = json!({ "fields": fields });
    if !labels.is_empty() {
        body["update"] = json!({ "labels": labels });
        changed.push("labels".into());
    }
    site.put(&format!("/rest/api/2/issue/{}", encode(key)), &body, &format!("Updating {key}")).map_err(|r| missing(key, r))?;
    Ok(changed)
}

/// Jira Cloud's search finds nothing, without a word, for a field, project or status
/// that doesn't exist, so a typo in a query that guards a deploy would always pass. Its
/// strict check says what is wrong. (Jira Data Center's search refuses such a query.)
pub fn check_jql(site: &Site, jql: &str) -> Result<(), String> {
    if !site.is_cloud().map_err(|r| r.message)? {
        return Ok(());
    }
    let doc = site.post("/rest/api/2/jql/parse?validation=strict", &json!({ "queries": [jql] }), "Checking the JQL").map_err(|r| r.message)?;
    let errors: Vec<String> = doc.pointer("/queries/0/errors").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
    if errors.is_empty() { Ok(()) } else { Err(format!("The JQL isn't right: {}", errors.join(" "))) }
}

/// Issues a JQL query finds, at most `limit`, and whether there are more.
pub fn search(site: &Site, jql: &str, fields: &[String], limit: usize) -> Result<(Vec<Value>, bool), String> {
    let fields = if fields.is_empty() { "summary".to_string() } else { fields.join(",") };
    let mut found: Vec<Value> = Vec::new();
    let cloud = site.is_cloud().map_err(|r| r.message)?;
    // Jira Cloud pages with a token; Jira Data Center with a count. Jira Cloud's
    // /rest/api/2/search answers 410 Gone.
    let mut token: Option<String> = None;
    loop {
        let page = (limit - found.len()).clamp(1, 100);
        let path = if cloud {
            let mut p = format!("/rest/api/2/search/jql?jql={}&fields={}&maxResults={page}", encode(jql), encode(&fields));
            if let Some(t) = &token {
                p.push_str(&format!("&nextPageToken={}", encode(t)));
            }
            p
        } else {
            format!("/rest/api/2/search?jql={}&fields={}&maxResults={page}&startAt={}", encode(jql), encode(&fields), found.len())
        };
        let doc = site.get(&path, "The search").map_err(|r| if r.status == 400 { r.message.replace("The search: Jira said:", "The JQL isn't right:") } else { r.message })?;
        let issues = doc.get("issues").and_then(Value::as_array).cloned().unwrap_or_default();
        let got = issues.len();
        found.extend(issues);
        let more = if cloud {
            token = doc.get("nextPageToken").and_then(Value::as_str).map(str::to_string);
            token.is_some() && doc.get("isLast").and_then(Value::as_bool) != Some(true)
        } else {
            let total = doc.get("total").and_then(Value::as_u64).unwrap_or(0) as usize;
            found.len() < total
        };
        if !more || got == 0 {
            return Ok((found, false));
        }
        if found.len() >= limit {
            return Ok((found, true));
        }
    }
}

/// A JQL string literal.
pub fn jql_text(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_summaries_and_fields() {
        assert_eq!(issue_key(" ops-12 ", "Issue").unwrap(), "OPS-12");
        assert_eq!(issue_key("AB_2-7", "Issue").unwrap(), "AB_2-7");
        for bad in ["", "OPS", "OPS-", "12-3", "OPS-1/../x", "OPS 1"] {
            assert!(issue_key(bad, "Issue").is_err(), "{bad}");
        }
        assert_eq!(summary_line("Deploy\n  2.4.1   to prod"), "Deploy 2.4.1 to prod");
        let long = summary_line(&"x".repeat(400));
        assert_eq!((long.chars().count(), long.ends_with("...")), (MAX_SUMMARY, true));
        assert_eq!(field_text(&json!([{"name": "web"}, {"name": "db"}])), "web, db");
        assert_eq!(field_text(&json!({"displayName": "Maria", "name": "maria"})), "Maria");
        assert_eq!(field_text(&json!({"value": "Red"})), "Red");
        assert_eq!(field_text(&json!(5.5)), "5.5");
        assert!(extra_fields(Some("[1]")).unwrap_err().contains("JSON object"));
        assert!(extra_fields(Some("{x")).unwrap_err().contains("isn't JSON"));
        assert_eq!(extra_fields(Some(r#"{"customfield_1": 2}"#)).unwrap().len(), 1);
        assert!(check_labels(&["a b".into()]).is_err());
        assert_eq!(jql_text(r#"say "hi" \ there"#), r#""say \"hi\" \\ there""#);
    }

    #[test]
    fn the_way_to_a_status() {
        let t = |id: &str, name: &str, to: &str| Transition { id: id.into(), name: name.into(), to: to.into(), fields: vec![] };
        let list = vec![t("11", "Start work", "In Progress"), t("31", "Resolve", "Done"), t("41", "Done", "Closed")];
        assert_eq!(pick(&list, "done").unwrap().id, "31");
        assert_eq!(pick(&list, "start work").unwrap().id, "11");
        assert_eq!(pick(&list, "Closed").unwrap().id, "41");
        assert!(pick(&list, "Backlog").is_none());
    }
}
