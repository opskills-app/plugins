//! A runbook step: run a playbook, an inline playbook or one module with
//! `ansible-playbook`, on the hosts OpSkills gives the step.

use std::collections::BTreeMap;
use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

use crate::{inventory, program, real_home, setting, words};

/// Arguments that would choose the hosts or how to reach them. The runbook does that.
const REFUSED: &[(&str, &str)] = &[
    ("-l", "the runbook's targets choose the hosts"),
    ("--limit", "the runbook's targets choose the hosts"),
    ("-i", "the inventory is the hosts OpSkills gives this step"),
    ("--inventory", "the inventory is the hosts OpSkills gives this step"),
    ("--inventory-file", "the inventory is the hosts OpSkills gives this step"),
    ("-c", "hosts are reached through OpSkills"),
    ("--connection", "hosts are reached through OpSkills"),
    ("-k", "nobody is there to type a password; hosts are reached through OpSkills"),
    ("--ask-pass", "nobody is there to type a password; hosts are reached through OpSkills"),
    ("-K", "nobody is there to type a password; use the step's become password setting"),
    ("--ask-become-pass", "nobody is there to type a password; use the step's become password setting"),
    ("--ask-vault-pass", "nobody is there to type a password; use the step's Ansible Vault password setting"),
    ("--ask-vault-password", "nobody is there to type a password; use the step's Ansible Vault password setting"),
];

/// The extra arguments, checked.
pub fn extra_args(line: &str) -> Result<Vec<String>, String> {
    let args = words::split(line).map_err(|e| format!("The extra arguments can't be read: {e}."))?;
    for arg in &args {
        let flag = arg.split('=').next().unwrap_or(arg);
        let mut hit = REFUSED.iter().find(|(name, _)| *name == flag);
        // Short options can be written together, like -vK, or with their value, like
        // -lweb. Read them letter by letter, up to one whose value is the rest.
        if hit.is_none() && arg.starts_with('-') && !arg.starts_with("--") {
            for letter in arg[1..].chars() {
                if "etfuMT".contains(letter) {
                    break;
                }
                let short = format!("-{letter}");
                hit = REFUSED.iter().find(|(name, _)| *name == short);
                if hit.is_some() {
                    break;
                }
            }
        }
        if let Some((name, why)) = hit {
            return Err(format!("The extra arguments can't have {name}: {why}."));
        }
    }
    Ok(args)
}

/// A folder for this step's files, readable only by the user OpSkills runs as, and
/// removed when the step is done.
struct Work(PathBuf);

impl Work {
    fn new() -> Result<Work, String> {
        let dir = std::env::current_dir().map_err(|e| format!("Could not find the working folder: {e}"))?.join(format!(".opskills-ansible-{}", std::process::id()));
        std::fs::DirBuilder::new().mode(0o700).recursive(true).create(&dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
        Ok(Work(dir))
    }

    fn write(&self, name: &str, content: &str) -> Result<PathBuf, String> {
        use std::io::Write;
        let path = self.0.join(name);
        let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path).map_err(|e| format!("Could not write {}: {e}", path.display()))?;
        file.write_all(content.as_bytes()).map_err(|e| format!("Could not write {}: {e}", path.display()))?;
        Ok(path)
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The playbook for the module step: one task on every host of the step.
pub fn module_playbook(module: &str, args: Option<&str>) -> Result<Value, String> {
    if module.is_empty() || !module.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.') {
        return Err(format!("{module:?} is not a module name. Give one like ansible.builtin.service."));
    }
    // Arguments are key=value words, as on Ansible's command line, or a JSON object.
    let args = match args.map(str::trim).filter(|a| !a.is_empty()) {
        Some(text) if text.starts_with('{') => serde_json::from_str::<Value>(text).map_err(|e| format!("The module's arguments start like JSON but aren't: {e}."))?,
        Some(text) => json!(text),
        None => json!({}),
    };
    Ok(json!([{ "hosts": "all", "gather_facts": false, "tasks": [{ "name": module, module: args }] }]))
}

/// `value` put before what `name` already holds in the environment, as a path list.
fn before(name: &str, value: &Path) -> String {
    match std::env::var(name).ok().filter(|v| !v.is_empty()) {
        Some(rest) => format!("{}:{rest}", value.display()),
        None => value.display().to_string(),
    }
}

pub fn run(kind: &str) -> Result<u8, String> {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).map_err(|e| format!("Could not read the step's document: {e}"))?;
    let doc: Value = serde_json::from_str(&input).map_err(|e| format!("The step's document isn't JSON: {e}. This plugin is run by OpSkills 0.32 or later."))?;
    let hosts = doc["hosts"].as_array().cloned().unwrap_or_default();
    // Every host the step's token covers: its own hosts, and more when the step may
    // reach every host of the workspace.
    let reach = doc["reach"].as_array().cloned().unwrap_or_else(|| hosts.clone());
    if hosts.is_empty() {
        return Err("OpSkills gave this step no hosts.".into());
    }
    if std::env::var("OPSKILLS_BRIDGE_TOKEN").is_err() {
        return Err("OpSkills gave this step no way to its hosts. This plugin needs OpSkills 0.32 or later.".into());
    }
    let plugin_dir = PathBuf::from(std::env::var("OPSKILLS_PLUGIN_DIR").map_err(|_| "OPSKILLS_PLUGIN_DIR isn't set: this plugin is run by OpSkills.")?);
    let ansible_playbook = program("ansible-playbook")?;
    let work = Work::new()?;

    let (inventory, named) = inventory::build(&reach);
    let inventory_file = work.write("inventory.json", &inventory.to_string())?;
    // The plays run on the step's own hosts, whatever else the inventory holds.
    let mine: Vec<&inventory::Named> = named.iter().filter(|n| hosts.iter().any(|h| h["id"].as_str() == Some(n.id.as_str()))).collect();
    let limit_file = work.write("limit.txt", &mine.iter().map(|n| format!("{}\n", n.name)).collect::<String>())?;
    let ids: BTreeMap<&str, &str> = mine.iter().map(|n| (n.name.as_str(), n.id.as_str())).collect();
    let hosts_file = work.write("hosts.json", &json!(ids).to_string())?;
    let result_file = work.0.join("result.json");

    let project = setting("PROJECT_DIR").map(PathBuf::from);
    if let Some(dir) = &project
        && !dir.is_dir()
    {
        return Err(format!("The project folder {} isn't a folder on the OpSkills server.", dir.display()));
    }
    let (playbook, folder) = match kind {
        "playbook" => {
            let given = PathBuf::from(setting("PLAYBOOK").ok_or("Give the playbook's file.")?);
            let path = match (&project, given.is_absolute()) {
                (Some(dir), false) => dir.join(&given),
                _ => given,
            };
            if !path.is_file() {
                return Err(format!("There is no playbook {} on the OpSkills server.", path.display()));
            }
            let folder = project.clone().or_else(|| path.parent().map(Path::to_path_buf)).unwrap_or_else(|| work.0.clone());
            (path, folder)
        }
        "inline" => {
            let text = std::env::var("OPSKILLS_CONFIG_PLAYBOOK_TEXT").ok().filter(|t| !t.trim().is_empty()).ok_or("Write the playbook.")?;
            (work.write("playbook.yml", &text)?, project.clone().unwrap_or_else(|| work.0.clone()))
        }
        _ => {
            let play = module_playbook(&setting("MODULE").ok_or("Give the module's name.")?, setting("ARGS").as_deref())?;
            (work.write("playbook.json", &play.to_string())?, project.clone().unwrap_or_else(|| work.0.clone()))
        }
    };

    let mut cmd = Command::new(&ansible_playbook);
    cmd.arg("-i").arg(&inventory_file).arg("--limit").arg(format!("@{}", limit_file.display()));
    if let Ok(vars) = std::env::var("OPSKILLS_CONFIG_EXTRA_VARS")
        && !vars.trim().is_empty()
    {
        // Checked here, so a slip in it is named as the step's setting.
        serde_norway::from_str::<BTreeMap<String, serde_norway::Value>>(&vars).map_err(|e| format!("The extra variables must be YAML or JSON with names and values: {e}"))?;
        cmd.arg("-e").arg(format!("@{}", work.write("extra-vars.yml", &vars)?.display()));
    }
    for (key, flag) in [("TAGS", "--tags"), ("SKIP_TAGS", "--skip-tags")] {
        if let Some(tags) = setting(key) {
            cmd.arg(flag).arg(tags.split(',').map(str::trim).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(","));
        }
    }
    for (key, flag) in [("CHECK", "--check"), ("DIFF", "--diff"), ("BECOME", "--become")] {
        if setting(key).as_deref() == Some("true") {
            cmd.arg(flag);
        }
    }
    if setting("BECOME").as_deref() == Some("true") {
        if let Some(user) = setting("BECOME_USER") {
            cmd.arg("--become-user").arg(user);
        }
        if let Some(method) = setting("BECOME_METHOD") {
            cmd.arg("--become-method").arg(method);
        }
        if let Ok(password) = std::env::var("OPSKILLS_CONFIG_BECOME_PASSWORD")
            && !password.is_empty()
        {
            cmd.arg("-e").arg(format!("@{}", work.write("become.json", &json!({ "ansible_become_password": password }).to_string())?.display()));
        }
    }
    if let Ok(password) = std::env::var("OPSKILLS_CONFIG_VAULT_PASSWORD")
        && !password.is_empty()
    {
        cmd.arg("--vault-password-file").arg(work.write("vault-password", &password)?);
    }
    if let Some(forks) = setting("FORKS") {
        let n: u32 = forks.parse().ok().filter(|n| (1..=500).contains(n)).ok_or("Hosts at once must be a number from 1 to 500.")?;
        cmd.arg("--forks").arg(n.to_string());
    }
    if let Some(v @ ("1" | "2" | "3" | "4")) = setting("VERBOSITY").as_deref() {
        cmd.arg(format!("-{}", "v".repeat(v.parse().unwrap_or(1))));
    }
    cmd.args(extra_args(&setting("EXTRA_ARGS").unwrap_or_default())?);
    cmd.arg(&playbook);

    // Ansible sees its own settings and the way to the hosts, not the step's settings,
    // which hold the passwords just written to files only this user can read.
    for (name, _) in std::env::vars().filter(|(name, _)| name.starts_with("OPSKILLS_CONFIG_")) {
        cmd.env_remove(name);
    }
    cmd.env("ANSIBLE_CONNECTION_PLUGINS", before("ANSIBLE_CONNECTION_PLUGINS", &plugin_dir.join("connection_plugins")));
    cmd.env("ANSIBLE_CALLBACK_PLUGINS", before("ANSIBLE_CALLBACK_PLUGINS", &plugin_dir.join("callback_plugins")));
    let enabled = std::env::var("ANSIBLE_CALLBACKS_ENABLED").ok().filter(|v| !v.is_empty());
    cmd.env("ANSIBLE_CALLBACKS_ENABLED", enabled.map(|v| format!("{v},opskills_hosts")).unwrap_or_else(|| "opskills_hosts".into()));
    for (name, value) in [
        // One call to a host for most tasks, instead of three.
        ("ANSIBLE_PIPELINING", "True"),
        ("ANSIBLE_PYTHON_INTERPRETER", "auto_silent"),
        // An inventory that can't be read is an error, not a run on nothing.
        ("ANSIBLE_INVENTORY_UNPARSED_FAILED", "True"),
        ("ANSIBLE_LOCALHOST_WARNING", "False"),
        ("ANSIBLE_RETRY_FILES_ENABLED", "False"),
    ] {
        if std::env::var_os(name).is_none() {
            cmd.env(name, value);
        }
    }
    cmd.env("ANSIBLE_NOCOLOR", "1").env("ANSIBLE_FORCE_COLOR", "0").env("PYTHONUNBUFFERED", "1");
    cmd.env("OPSKILLS_ANSIBLE_HOSTS", &hosts_file).env("OPSKILLS_ANSIBLE_RESULT", &result_file);
    cmd.env("OPSKILLS_ANSIBLE_COMMAND_TIMEOUT", setting("COMMAND_TIMEOUT").filter(|t| t.parse::<u32>().is_ok_and(|n| n > 0)).unwrap_or_else(|| "600".into()));
    if let Some(config) = setting("CONFIG_FILE") {
        if !Path::new(&config).is_file() {
            return Err(format!("There is no Ansible config file {config} on the OpSkills server."));
        }
        cmd.env("ANSIBLE_CONFIG", config);
    }
    if let Some(dir) = setting("ANSIBLE_BIN") {
        cmd.env("PATH", before("PATH", Path::new(&dir)));
    }
    // Ansible's own home: where this user's collections and roles are installed.
    if let Some(home) = real_home() {
        cmd.env("HOME", &home);
    }
    // A playbook written in the step still finds the project's roles.
    if kind != "playbook"
        && let Some(dir) = &project
    {
        cmd.env("ANSIBLE_ROLES_PATH", before("ANSIBLE_ROLES_PATH", &dir.join("roles")));
    }
    let status = cmd.current_dir(&folder).stdin(Stdio::null()).status().map_err(|e| format!("Could not start {}: {e}", ansible_playbook.display()))?;
    let code = status.code().unwrap_or(1);
    // Ansible ends well when no play matched a host. For a runbook that is a mistake:
    // the step ran for these hosts and did nothing on any of them.
    let touched = std::fs::read_to_string(&result_file).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|r| r["hosts"].as_u64());
    if code == 0 && touched == Some(0) {
        eprintln!("No play ran on any of this step's hosts. Check each play's hosts: line: all is every host of the step, and a tag of the hosts is a group.");
        return Ok(3);
    }
    Ok(u8::try_from(code).unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extra_arguments_cant_choose_the_hosts() {
        assert_eq!(extra_args("--start-at-task 'Restart nginx' -vv --flush-cache").unwrap(), ["--start-at-task", "Restart nginx", "-vv", "--flush-cache"]);
        // A value written onto its option isn't read as more options.
        assert_eq!(extra_args("-tdeploy,click -eclick=like -f5 -CD").unwrap().len(), 4);
        for (line, want) in [
            ("-l web", "can't have -l"),
            ("--limit=web", "can't have --limit"),
            ("-i /etc/ansible/hosts", "can't have -i"),
            ("--inventory other", "can't have --inventory"),
            ("-c ssh", "can't have -c"),
            ("--connection=local", "can't have --connection"),
            ("-vK", "can't have -K"),
            ("-lweb", "can't have -l"),
            ("-vi/etc/ansible/hosts", "can't have -i"),
            ("--ask-vault-pass", "can't have --ask-vault-pass"),
            ("-e 'a=b", "can't be read"),
        ] {
            assert!(extra_args(line).unwrap_err().contains(want), "{line}");
        }
    }

    #[test]
    fn a_module_becomes_a_one_task_playbook() {
        let play = module_playbook("ansible.builtin.service", Some("name=nginx state=restarted")).unwrap();
        assert_eq!(play[0]["tasks"][0]["ansible.builtin.service"], "name=nginx state=restarted");
        assert_eq!((play[0]["hosts"].as_str(), play[0]["gather_facts"].as_bool()), (Some("all"), Some(false)));
        assert_eq!(module_playbook("ping", None).unwrap()[0]["tasks"][0]["ping"], json!({}));
        assert_eq!(module_playbook("copy", Some(r#"{"dest": "/etc/motd", "content": "hi\n"}"#)).unwrap()[0]["tasks"][0]["copy"]["dest"], "/etc/motd");
        assert!(module_playbook("rm -rf /", None).is_err() && module_playbook("copy", Some("{not json")).is_err());
    }
}
