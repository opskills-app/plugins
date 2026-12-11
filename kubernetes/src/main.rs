//! OpSkills plugin for Kubernetes.
//!
//! `opskills-kubernetes step <name>` is a runbook step: it talks to the cluster's API
//! itself, so nothing else has to be installed. `opskills-kubernetes nodes` is an
//! inventory source: it prints the cluster's nodes as hosts.

mod api;
mod cluster;
mod exec;
mod kubeconfig;
mod manifest;
mod nodes;
mod pods;
mod ready;
mod steps;
mod table;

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
        (Some("step"), Some(name)) => steps::run(name),
        (Some("nodes"), None) => nodes::run(),
        _ => Err("usage: opskills-kubernetes step <name>, or opskills-kubernetes nodes. OpSkills runs this plugin; see its README.".to_string()),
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

/// A setting that is on or off.
pub fn flag(key: &str, default: bool) -> bool {
    match setting(key).as_deref() {
        Some("true") => true,
        Some("false") => false,
        _ => default,
    }
}

/// A setting that is a whole number.
pub fn number(key: &str, label: &str) -> Result<Option<u64>, String> {
    match setting(key) {
        None => Ok(None),
        Some(v) => v.parse::<u64>().map(Some).map_err(|_| format!("\"{label}\" must be a whole number, not {v:?}.")),
    }
}

/// A setting with several values, separated by commas.
pub fn list(key: &str) -> Vec<String> {
    setting(key).map(|v| v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()).unwrap_or_default()
}

/// A value for later steps. OpSkills reads these lines and doesn't show them.
pub fn output(name: &str, value: &str) {
    let line: String = value.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    println!("::output {name}={}", line.trim());
}

/// The machine this runs on, for messages: the OpSkills server, or the enrolled host a
/// step runs the plugin on (there the agent says which server it belongs to).
pub fn here() -> String {
    if std::env::var_os("OPSKILLS_AGENT_SERVER").is_none() {
        return "the OpSkills server".into();
    }
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname").map(|h| h.trim().to_string()).unwrap_or_default();
    if name.is_empty() { "the host this step runs the plugin on".into() } else { format!("{name}, the host this step runs the plugin on") }
}

/// The home folder of the user this runs as, whatever HOME says: OpSkills gives a step
/// its run's folder as HOME, and a kubeconfig's sign-in program keeps its files in the
/// real one.
pub fn real_home() -> Option<std::path::PathBuf> {
    let mut buf = vec![0 as libc::c_char; 4096];
    let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
    let mut found: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: the buffers are valid for their lengths and outlive the read of pw_dir.
    let dir = unsafe {
        if libc::getpwuid_r(libc::geteuid(), &mut pw, buf.as_mut_ptr(), buf.len(), &mut found) == 0 && !found.is_null() && !pw.pw_dir.is_null() {
            Some(std::path::PathBuf::from(std::ffi::CStr::from_ptr(pw.pw_dir).to_string_lossy().into_owned()))
        } else {
            None
        }
    };
    dir.filter(|d| d.is_dir())
}

/// The time now as Kubernetes writes times: 2026-12-02T16:10:26Z.
pub fn now_rfc3339() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    rfc3339(secs)
}

/// Seconds since 1970 as a UTC time.
pub fn rfc3339(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rest = secs % 86_400;
    // Days to a date in the Gregorian calendar (Howard Hinnant's civil_from_days).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", rest / 3_600, rest % 3_600 / 60, rest % 60)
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
    fn times_and_urls() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(1_796_227_826), "2026-12-02T16:10:26Z");
        assert_eq!(rfc3339(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(encode("app=web,tier in (a, b)"), "app%3Dweb%2Ctier%20in%20%28a%2C%20b%29");
    }
}
