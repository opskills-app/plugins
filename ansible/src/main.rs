//! OpSkills plugin for Ansible.
//!
//! `opskills-ansible step <playbook|inline|module>` is a runbook step: it reads the
//! step's document on standard input, writes an inventory of the hosts the step can
//! reach, and runs `ansible-playbook`, which reaches them through OpSkills with the
//! connection plugin that comes with this one. `opskills-ansible inventory` is an
//! inventory source: it prints the hosts of an Ansible inventory.

mod ini;
mod inventory;
mod source;
mod step;
mod words;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match (args.first().map(String::as_str), args.get(1).map(String::as_str)) {
        (Some("step"), Some(kind @ ("playbook" | "inline" | "module"))) => step::run(kind),
        (Some("inventory"), None) => source::run(),
        _ => Err("usage: opskills-ansible step <playbook|inline|module>, or opskills-ansible inventory. OpSkills runs this plugin; see its README.".to_string()),
    };
    match result {
        Ok(code) => ExitCode::from(code),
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

/// Where one of Ansible's programs is: in the folder the settings name, or on the PATH.
pub fn program(name: &str) -> Result<std::path::PathBuf, String> {
    let folders: Vec<std::path::PathBuf> = match setting("ANSIBLE_BIN") {
        Some(dir) => vec![dir.into()],
        None => std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).collect(),
    };
    folders.iter().map(|d| d.join(name)).find(|p| p.is_file()).ok_or_else(|| match setting("ANSIBLE_BIN") {
        Some(dir) => format!("There is no {name} in {dir} on {}. Check the \"Ansible's folder\" setting.", here()),
        None => format!("{name} isn't installed on {} (it isn't on the PATH). Install Ansible there, or set \"Ansible's folder\" to where it is. The plugin's README has the steps.", here()),
    })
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
/// its run's folder as HOME, and Ansible keeps its collections and roles in the real one.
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
