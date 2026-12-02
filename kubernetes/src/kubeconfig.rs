//! A kubeconfig file: which cluster a context names and how to sign in to it.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};

use crate::cluster::{Access, server_address};
use crate::{here, real_home};

/// How long a kubeconfig's sign-in program gets.
const EXEC_SECONDS: u64 = 60;

fn named<'a>(doc: &'a Value, list: &str, name: &str, inner: &str) -> Option<&'a Value> {
    doc.get(list)?.as_array()?.iter().find(|e| e.get("name").and_then(Value::as_str) == Some(name))?.get(inner)
}

fn names(doc: &Value, list: &str) -> String {
    let all: Vec<&str> = doc.get(list).and_then(Value::as_array).map(|a| a.iter().filter_map(|e| e.get("name").and_then(Value::as_str)).collect()).unwrap_or_default();
    if all.is_empty() { "none".into() } else { all.join(", ") }
}

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

/// What a `-data` field holds (base64), or the file its sibling names.
fn bytes(v: &Value, data: &str, file: &str, dir: &Path, what: &str) -> Result<Option<Vec<u8>>, String> {
    if let Some(d) = text(v, data) {
        let packed: String = d.chars().filter(|c| !c.is_whitespace()).collect();
        return base64::engine::general_purpose::STANDARD.decode(packed).map(Some).map_err(|_| format!("The kubeconfig's {data} isn't base64."));
    }
    match text(v, file) {
        Some(f) => {
            let path = resolve(dir, f);
            std::fs::read(&path).map(Some).map_err(|e| format!("The kubeconfig names {} as {what}, which can't be read on {}: {e}.", path.display(), here()))
        }
        None => Ok(None),
    }
}

fn resolve(dir: &Path, file: &str) -> PathBuf {
    let p = Path::new(file);
    if p.is_absolute() { p.to_path_buf() } else { dir.join(p) }
}

/// The access a kubeconfig file gives for a context (its current one when none is named).
pub fn read(file: &Path, context: Option<&str>) -> Result<Access, String> {
    let content = std::fs::read_to_string(file).map_err(|e| format!("The kubeconfig file {} can't be read on {}: {e}.", file.display(), here()))?;
    let dir = file.parent().map(Path::to_path_buf).unwrap_or_default();
    parse(&content, &dir, context)
}

pub fn parse(content: &str, dir: &Path, context: Option<&str>) -> Result<Access, String> {
    let doc: Value = serde_norway::from_str(content).map_err(|e| format!("The kubeconfig file isn't YAML: {e}."))?;
    let wanted = match context {
        Some(c) => c.to_string(),
        None => text(&doc, "current-context").ok_or_else(|| format!("The kubeconfig file has no current context. Name one: {}.", names(&doc, "contexts")))?.to_string(),
    };
    let ctx = named(&doc, "contexts", &wanted, "context").ok_or_else(|| format!("The kubeconfig file has no context {wanted:?}. It has: {}.", names(&doc, "contexts")))?;
    let cluster_name = text(ctx, "cluster").ok_or_else(|| format!("The context {wanted:?} names no cluster."))?;
    let cluster = named(&doc, "clusters", cluster_name, "cluster").ok_or_else(|| format!("The kubeconfig file has no cluster {cluster_name:?}, which the context {wanted:?} names."))?;
    let server = server_address(text(cluster, "server").ok_or_else(|| format!("The cluster {cluster_name:?} in the kubeconfig file has no server address."))?)?;
    if cluster.get("insecure-skip-tls-verify").and_then(Value::as_bool) == Some(true) {
        return Err(format!("The kubeconfig file turns the certificate check off for {cluster_name:?} (insecure-skip-tls-verify). This plugin always checks: put the cluster's CA certificate in the file (certificate-authority-data)."));
    }
    let ca = bytes(cluster, "certificate-authority-data", "certificate-authority", dir, "the cluster's CA certificate")?;
    let mut access = Access { server, ca, token: None, cert: None, namespace: text(ctx, "namespace").map(str::to_string) };

    let Some(user_name) = text(ctx, "user") else {
        return Ok(access);
    };
    let user = named(&doc, "users", user_name, "user").ok_or_else(|| format!("The kubeconfig file has no user {user_name:?}, which the context {wanted:?} names."))?;
    if let Some(t) = text(user, "token") {
        access.token = Some(t.to_string());
    } else if let Some(f) = text(user, "tokenFile") {
        let path = resolve(dir, f);
        let t = std::fs::read_to_string(&path).map_err(|e| format!("The kubeconfig names the token file {}, which can't be read on {}: {e}.", path.display(), here()))?;
        access.token = Some(t.trim().to_string());
    }
    let cert = bytes(user, "client-certificate-data", "client-certificate", dir, "the client certificate")?;
    let key = bytes(user, "client-key-data", "client-key", dir, "the client key")?;
    match (cert, key) {
        (Some(c), Some(k)) => access.cert = Some((c, k)),
        (None, None) => {}
        _ => return Err(format!("The user {user_name:?} in the kubeconfig file has a client certificate without its key, or a key without its certificate.")),
    }
    if access.token.is_none()
        && access.cert.is_none()
        && let Some(exec) = user.get("exec").filter(|e| e.is_object())
    {
        let got = credential(exec, dir)?;
        access.token = got.0;
        access.cert = got.1;
    }
    if access.token.is_none() && access.cert.is_none() {
        if user.get("auth-provider").is_some() {
            return Err(format!("The user {user_name:?} in the kubeconfig file signs in with an auth-provider, which Kubernetes itself has dropped. Use a service account's token, or a kubeconfig with an exec sign-in program."));
        }
        if user.get("username").is_some() {
            return Err(format!("The user {user_name:?} in the kubeconfig file signs in with a user name and password, which clusters no longer take. Use a service account's token."));
        }
    }
    Ok(access)
}

type Credential = (Option<String>, Option<(Vec<u8>, Vec<u8>)>);

/// Run a kubeconfig's sign-in program (as cloud clusters use) and read what it prints:
/// a token, or a certificate with its key.
fn credential(exec: &Value, dir: &Path) -> Result<Credential, String> {
    let command = text(exec, "command").ok_or("The kubeconfig's exec sign-in names no command.")?;
    // A path with a folder in it is relative to the kubeconfig file, as kubectl has it.
    let program = if command.contains('/') { resolve(dir, command) } else { PathBuf::from(command) };
    let api_version = text(exec, "apiVersion").unwrap_or("client.authentication.k8s.io/v1");
    let mut cmd = Command::new(&program);
    for a in exec.get("args").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        cmd.arg(a);
    }
    for e in exec.get("env").and_then(Value::as_array).into_iter().flatten() {
        if let (Some(k), Some(v)) = (e.get("name").and_then(Value::as_str), e.get("value").and_then(Value::as_str)) {
            cmd.env(k, v);
        }
    }
    // The program keeps its own settings (like ~/.aws) in the user's real home, not in
    // the run's folder that OpSkills gives a step as HOME.
    if let Some(home) = real_home() {
        cmd.env("HOME", home);
    }
    cmd.env("KUBERNETES_EXEC_INFO", json!({"apiVersion": api_version, "kind": "ExecCredential", "spec": {"interactive": false}}).to_string());
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| {
        let hint = text(exec, "installHint").map(|h| format!(" {h}")).unwrap_or_default();
        format!("The kubeconfig signs in with the program {command}, which couldn't be started on {}: {e}. Install it there, or use a service account's token.{hint}", here())
    })?;
    let (mut out, mut err) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
    let read_out = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        s
    });
    let read_err = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = err.read_to_string(&mut s);
        s
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if started.elapsed() > Duration::from_secs(EXEC_SECONDS) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("The kubeconfig's sign-in program {command} didn't finish in {EXEC_SECONDS} seconds."));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(format!("The kubeconfig's sign-in program {command} couldn't be waited for: {e}.")),
        }
    };
    let (stdout, stderr) = (read_out.join().unwrap_or_default(), read_err.join().unwrap_or_default());
    if !status.success() {
        let said: String = stderr.trim().lines().rev().take(3).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" ");
        return Err(format!("The kubeconfig's sign-in program {command} failed on {}: {}", here(), if said.is_empty() { status.to_string() } else { said }));
    }
    let doc: Value = serde_json::from_str(stdout.trim()).map_err(|_| format!("The kubeconfig's sign-in program {command} didn't print a credential."))?;
    let status = doc.get("status").cloned().unwrap_or(Value::Null);
    let token = text(&status, "token").map(str::to_string);
    let cert = match (text(&status, "clientCertificateData"), text(&status, "clientKeyData")) {
        (Some(c), Some(k)) => Some((c.as_bytes().to_vec(), k.as_bytes().to_vec())),
        _ => None,
    };
    if token.is_none() && cert.is_none() {
        return Err(format!("The kubeconfig's sign-in program {command} printed neither a token nor a certificate."));
    }
    Ok((token, cert))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = r#"
apiVersion: v1
kind: Config
current-context: prod
clusters:
  - name: prod
    cluster:
      server: https://k8s.acme.example:6443/
      certificate-authority-data: LS0tLS1CRUdJTiBDRVJUSUZJQ0FURS0tLS0tCg==
  - name: lab
    cluster:
      server: https://10.0.0.9:6443
      insecure-skip-tls-verify: true
  - name: files
    cluster:
      server: https://10.0.0.10:6443
      certificate-authority: ca.crt
contexts:
  - name: prod
    context: {cluster: prod, user: deployer, namespace: shop}
  - name: lab
    context: {cluster: lab, user: deployer}
  - name: cert
    context: {cluster: prod, user: cert}
  - name: files
    context: {cluster: files, user: files}
  - name: old
    context: {cluster: prod, user: old}
  - name: exec
    context: {cluster: prod, user: exec}
  - name: half
    context: {cluster: prod, user: half}
users:
  - name: deployer
    user: {token: "tok-123"}
  - name: cert
    user:
      client-certificate-data: Y2VydA==
      client-key-data: a2V5
  - name: files
    user: {tokenFile: token.txt}
  - name: old
    user:
      auth-provider: {name: gcp}
  - name: exec
    user:
      exec:
        apiVersion: client.authentication.k8s.io/v1
        command: ./sign-in.sh
        args: ["--cluster", "prod"]
        env:
          - {name: REGION, value: eu-west-1}
  - name: half
    user:
      client-certificate-data: Y2VydA==
"#;

    #[test]
    fn contexts_users_and_files() {
        let dir = std::env::temp_dir().join(format!("osk-k8s-kubeconfig-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ca.crt"), "CA").unwrap();
        std::fs::write(dir.join("token.txt"), "from-file\n").unwrap();

        let a = parse(FILE, &dir, None).unwrap();
        assert_eq!(a.server, "https://k8s.acme.example:6443");
        assert_eq!(a.ca.as_deref(), Some(&b"-----BEGIN CERTIFICATE-----\n"[..]));
        assert_eq!((a.token.as_deref(), a.namespace.as_deref()), (Some("tok-123"), Some("shop")));

        let c = parse(FILE, &dir, Some("cert")).unwrap();
        assert_eq!(c.cert, Some((b"cert".to_vec(), b"key".to_vec())));
        assert!(c.token.is_none() && c.namespace.is_none());

        let f = parse(FILE, &dir, Some("files")).unwrap();
        assert_eq!((f.ca.as_deref(), f.token.as_deref()), (Some(&b"CA"[..]), Some("from-file")));

        for (context, want) in [("lab", "always checks"), ("nope", "It has: prod, lab, cert"), ("old", "auth-provider"), ("half", "without its key")] {
            let e = parse(FILE, &dir, Some(context)).unwrap_err();
            assert!(e.contains(want), "{context}: {e}");
        }
        assert!(parse("clusters: []", &dir, None).unwrap_err().contains("no current context"));
        assert!(parse(": : :", &dir, None).unwrap_err().contains("isn't YAML"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_sign_in_program_gives_the_token() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("osk-k8s-exec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("sign-in.sh");
        std::fs::write(&script, "#!/bin/sh\n[ \"$1 $2\" = \"--cluster prod\" ] || exit 9\ncase \"$KUBERNETES_EXEC_INFO\" in *ExecCredential*) ;; *) exit 8 ;; esac\necho \"{\\\"kind\\\":\\\"ExecCredential\\\",\\\"status\\\":{\\\"token\\\":\\\"tok-$REGION\\\"}}\"\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let a = parse(FILE, &dir, Some("exec")).unwrap();
        assert_eq!(a.token.as_deref(), Some("tok-eu-west-1"));

        std::fs::write(&script, "#!/bin/sh\necho 'no session: run acme login' >&2\nexit 1\n").unwrap();
        let e = parse(FILE, &dir, Some("exec")).unwrap_err();
        assert!(e.contains("no session: run acme login"), "{e}");
        std::fs::remove_file(&script).unwrap();
        let e = parse(FILE, &dir, Some("exec")).unwrap_err();
        assert!(e.contains("couldn't be started"), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
