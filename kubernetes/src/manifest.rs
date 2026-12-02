//! Manifests: the YAML someone pasted into a step, as the objects it names.

use serde::Deserialize;
use serde_json::Value;

use crate::{here, setting};

/// The most a manifest file may be.
const MAX_FILE: u64 = 8_000_000;

/// The step's manifest: the text in its settings, or the file it names.
pub fn from_settings() -> Result<Vec<Value>, String> {
    let text = match (setting("MANIFEST"), setting("FILE")) {
        (Some(_), Some(_)) => return Err("Both a manifest and a manifest file are set. Give one of them.".into()),
        (Some(t), None) => t,
        (None, Some(f)) => read_file(&f)?,
        (None, None) => return Err("There is no manifest. Paste one, or name a manifest file.".into()),
    };
    let docs = documents(&text)?;
    if docs.is_empty() {
        return Err("The manifest names no object: it is empty, or all comments.".into());
    }
    Ok(docs)
}

fn read_file(file: &str) -> Result<String, String> {
    let meta = std::fs::metadata(file).map_err(|e| format!("The manifest file {file} can't be read on {}: {e}.", here()))?;
    if !meta.is_file() {
        return Err(format!("{file} on {} isn't a file. Name one manifest file.", here()));
    }
    if meta.len() > MAX_FILE {
        return Err(format!("The manifest file {file} is larger than 8 MB."));
    }
    std::fs::read_to_string(file).map_err(|e| format!("The manifest file {file} can't be read on {}: {e}.", here()))
}

/// The objects in a manifest: its YAML documents, with lists taken apart. Each has an
/// `apiVersion`, a `kind` and a name.
pub fn documents(text: &str) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    for (i, doc) in serde_norway::Deserializer::from_str(text).enumerate() {
        let value = Value::deserialize(doc).map_err(|e| format!("The manifest isn't YAML (document {}): {e}.", i + 1))?;
        if value.is_null() {
            continue;
        }
        let is_list = value.get("kind").and_then(Value::as_str).is_some_and(|k| k.ends_with("List")) && value.get("items").is_some_and(Value::is_array);
        let objects = if is_list { value.get("items").and_then(Value::as_array).cloned().unwrap_or_default() } else { vec![value] };
        for object in objects {
            check(&object, i + 1)?;
            out.push(object);
        }
    }
    Ok(out)
}

fn check(object: &Value, number: usize) -> Result<(), String> {
    if !object.is_object() {
        return Err(format!("Document {number} of the manifest isn't an object with apiVersion and kind."));
    }
    let kind = object.get("kind").and_then(Value::as_str).unwrap_or("");
    let has = |key: &str| object.get(key).and_then(Value::as_str).is_some_and(|s| !s.is_empty());
    if !has("apiVersion") || !has("kind") {
        return Err(format!("Document {number} of the manifest has no apiVersion or no kind."));
    }
    let named = |key: &str| object.pointer(&format!("/metadata/{key}")).and_then(Value::as_str).is_some_and(|s| !s.is_empty());
    if !named("name") && !named("generateName") {
        return Err(format!("The {kind} in document {number} of the manifest has no metadata.name."));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents_lists_and_mistakes() {
        let text = "# a comment\n---\napiVersion: v1\nkind: ConfigMap\nmetadata: {name: one}\ndata: {a: \"1\", on: yes}\n---\n---\napiVersion: v1\nkind: List\nitems:\n  - {apiVersion: v1, kind: Service, metadata: {name: two}}\n  - {apiVersion: apps/v1, kind: Deployment, metadata: {name: three}}\n";
        let docs = documents(text).unwrap();
        let names: Vec<&str> = docs.iter().map(|d| d["metadata"]["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["one", "two", "three"]);
        // YAML 1.2: yes stays a word, as Kubernetes itself reads it for a ConfigMap.
        assert_eq!(docs[0]["data"]["on"], "yes");
        assert!(documents("").unwrap().is_empty() && documents("# nothing\n").unwrap().is_empty());

        for (text, want) in [
            ("kind: Pod\nmetadata: {name: a}", "no apiVersion or no kind"),
            ("apiVersion: v1\nkind: Pod\nmetadata: {}", "has no metadata.name"),
            ("- a\n- b", "isn't an object"),
            ("apiVersion: v1\nkind: Pod\n  bad: [", "isn't YAML (document 1)"),
            ("apiVersion: v1\nkind: Pod\nmetadata: {name: a}\n---\njust words", "Document 2"),
        ] {
            let e = documents(text).unwrap_err();
            assert!(e.contains(want), "{text:?}: {e}");
        }
        assert!(documents("apiVersion: batch/v1\nkind: Job\nmetadata: {generateName: nightly-}").is_ok());
    }
}
