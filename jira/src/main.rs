//! OpSkills plugin for Jira.
//!
//! `opskills-jira step <name>` is a runbook step, `opskills-jira notify <name>` a
//! runbook notification, and `opskills-jira check` the connection's check. It talks to
//! Jira's REST API itself (version 2, which Jira Cloud and Jira Data Center both have).

mod issues;
mod notify;
mod site;
mod steps;
mod text;

use std::process::ExitCode;

/// TLS with ring. ureq is built without a crypto provider of its own, because the one
/// its `rustls` feature picks (aws-lc-rs since ureq 3.6) needs a C compiler and cmake to
/// build. So the provider is named here, once, before the first request.
fn use_ring() {
    // rustls 0.23.48 marks its ring provider as deprecated, because ring has no
    // post-quantum key exchange. The plugins stay on ring: one static program each.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    // An error means a provider is already set, which is as good.
    let _ = provider.install_default();
}

fn main() -> ExitCode {
    use_ring();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match (args.first().map(String::as_str), args.get(1).map(String::as_str)) {
        (Some("check"), None) => site::check(),
        (Some("step"), Some(name)) => steps::run(name),
        (Some("notify"), Some(name)) => notify::run(name),
        _ => Err("usage: opskills-jira check, opskills-jira step <name>, or opskills-jira notify <name>. OpSkills runs this plugin; see its README.".to_string()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("{why}");
            ExitCode::from(1)
        }
    }
}

/// A setting OpSkills passed, when it has a value.
pub fn setting(key: &str) -> Option<String> {
    std::env::var(format!("OPSKILLS_CONFIG_{key}")).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// A setting that must have a value.
pub fn required(key: &str, label: &str) -> Result<String, String> {
    setting(key).ok_or_else(|| format!("\"{label}\" is empty for this run."))
}

/// A setting that is on or off.
pub fn flag(key: &str, default: bool) -> bool {
    match setting(key).as_deref() {
        Some("true") => true,
        Some("false") => false,
        _ => default,
    }
}

/// A setting with several values, separated by commas.
pub fn list(key: &str) -> Vec<String> {
    setting(key).map(|v| split_list(&v)).unwrap_or_default()
}

pub fn split_list(v: &str) -> Vec<String> {
    v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

/// A value for later steps. OpSkills reads these lines and doesn't show them.
pub fn output(name: &str, value: &str) {
    let line: String = value.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    println!("::output {name}={}", line.trim());
}

/// What a notification did, for the run's page.
pub fn notice(text: &str) {
    let line: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    println!("::notice {}", line.trim());
}

/// A value safe to put in a URL's path or query.
pub fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_and_urls() {
        assert_eq!(split_list(" a, b,,c "), ["a", "b", "c"]);
        assert_eq!(encode("project = OPS AND labels = \"x y\""), "project%20%3D%20OPS%20AND%20labels%20%3D%20%22x%20y%22");
    }
}
