//! A list of objects as a table for the run page: the columns the cluster itself
//! gives for the kind, written as CSV between `::view` lines.

use serde_json::Value;

/// One CSV field: quoted when it has a comma, a quote or a line break.
fn field(s: &str) -> String {
    let s: String = s.chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }).collect();
    if s.contains(',') || s.contains('"') || s.starts_with(' ') || s.ends_with(' ') { format!("\"{}\"", s.replace('"', "\"\"")) } else { s }
}

fn cell(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// The CSV lines of a cluster's `Table` answer: its main columns, with the namespace
/// in front when the list spans namespaces. None when the answer isn't a table.
pub fn csv(table: &Value, with_namespace: bool) -> Option<Vec<String>> {
    let columns = table.get("columnDefinitions")?.as_array()?;
    let rows = table.get("rows")?.as_array()?;
    // Columns with a priority above 0 are the ones `kubectl get -o wide` adds.
    let shown: Vec<usize> = columns.iter().enumerate().filter(|(_, c)| c.get("priority").and_then(Value::as_i64).unwrap_or(0) == 0).map(|(i, _)| i).collect();
    let mut lines = Vec::with_capacity(rows.len() + 1);
    let mut header: Vec<String> = if with_namespace { vec!["namespace".into()] } else { Vec::new() };
    header.extend(shown.iter().map(|i| field(&columns[*i].get("name").and_then(Value::as_str).unwrap_or("").to_lowercase())));
    lines.push(header.join(","));
    for row in rows {
        let cells = row.get("cells").and_then(Value::as_array)?;
        let mut line: Vec<String> = if with_namespace { vec![field(row.pointer("/object/metadata/namespace").and_then(Value::as_str).unwrap_or(""))] } else { Vec::new() };
        line.extend(shown.iter().map(|i| field(&cells.get(*i).map(cell).unwrap_or_default())));
        lines.push(line.join(","));
    }
    Some(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_table_as_csv() {
        let table = json!({"kind": "Table", "columnDefinitions": [{"name": "Name", "priority": 0}, {"name": "Ready", "priority": 0}, {"name": "Images", "priority": 1}, {"name": "Age", "priority": 0}],
            "rows": [{"cells": ["web", "3/3", "acme/shop:1", "5d"], "object": {"metadata": {"namespace": "shop"}}},
                     {"cells": ["api, v2", 2, "x", null], "object": {"metadata": {"namespace": "shop"}}}]});
        assert_eq!(csv(&table, false).unwrap(), ["name,ready,age", "web,3/3,5d", "\"api, v2\",2,"]);
        assert_eq!(csv(&table, true).unwrap()[1], "shop,web,3/3,5d");
        assert!(csv(&json!({"kind": "PodList", "items": []}), false).is_none());
        assert_eq!(field("say \"hi\"\nthere"), "\"say \"\"hi\"\" there\"");
    }
}
