//! A command in a pod's container, over the cluster's own channel for it (a WebSocket
//! on the API server), with what it prints handed on as it comes.

use std::io::Write;
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use serde_json::Value;
use tungstenite::Message;
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;

use crate::cluster::Cluster;
use crate::{encode, here};

/// The command's address may be this long; a script goes in the address.
pub const MAX_COMMAND: usize = 32_000;

/// How a command ended.
#[derive(Debug, PartialEq)]
pub enum Ended {
    Code(i32),
    /// The cluster couldn't run it: no such shell, a container that isn't running.
    Refused(String),
}

/// What the cluster says on the status channel when the command is over.
pub fn ending(status: &Value) -> Ended {
    if status.get("status").and_then(Value::as_str) == Some("Success") {
        return Ended::Code(0);
    }
    let code = status
        .pointer("/details/causes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|c| c.get("reason").and_then(Value::as_str) == Some("ExitCode"))
        .and_then(|c| c.get("message").and_then(Value::as_str))
        .and_then(|m| m.trim().parse::<i32>().ok());
    match code {
        Some(c) => Ended::Code(c),
        None => Ended::Refused(status.get("message").and_then(Value::as_str).unwrap_or("the cluster gave no reason").to_string()),
    }
}

/// Run `command` (a program and its arguments) in a container. Standard output goes to
/// `out`, standard error to `err`, as they arrive.
pub fn run(c: &Cluster, namespace: &str, pod: &str, container: &str, command: &[String], out: &mut dyn Write, err: &mut dyn Write) -> Result<Ended, String> {
    let (host, port) = c.access.host_port();
    let words: String = command.iter().map(|w| format!("&command={}", encode(w))).collect();
    let path = format!("/api/v1/namespaces/{}/pods/{}/exec?container={}&stdout=true&stderr=true{words}", encode(namespace), encode(pod), encode(container));
    let shown_host = if host.contains(':') { format!("[{host}]") } else { host.clone() };
    let mut request = format!("wss://{shown_host}:{port}{path}").into_client_request().map_err(|e| format!("The command's address can't be built: {e}."))?;
    let headers = request.headers_mut();
    headers.insert("Sec-WebSocket-Protocol", HeaderValue::from_static("v4.channel.k8s.io"));
    if let Some(token) = &c.access.token {
        headers.insert("Authorization", HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| "The token has characters a token can't have.".to_string())?);
    }

    let unreachable = |e: &dyn std::fmt::Display| format!("The cluster at {} can't be reached from {}: {e}.", c.access.server, here());
    let addr = (host.as_str(), port).to_socket_addrs().map_err(|e| unreachable(&e))?.next().ok_or_else(|| unreachable(&"its name has no address"))?;
    let tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(15)).map_err(|e| unreachable(&e))?;
    let _ = tcp.set_nodelay(true);
    let name = rustls_pki_types::ServerName::try_from(host.clone()).map_err(|_| format!("{host} isn't a host name."))?;
    let session = rustls::ClientConnection::new(c.access.tls()?, name).map_err(|e| unreachable(&e))?;
    let stream = rustls::StreamOwned::new(session, tcp);

    let (mut socket, _) = tungstenite::client(request, stream).map_err(|e| match e {
        tungstenite::HandshakeError::Failure(tungstenite::Error::Http(res)) => {
            let body = res.body().as_deref().map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default();
            let said = serde_json::from_str::<Value>(&body).ok().and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_string)).unwrap_or(body);
            match res.status().as_u16() {
                401 => "The cluster didn't accept the sign-in (401 Unauthorized). Check the token.".to_string(),
                403 => format!("{}. The account OpSkills signs in with needs the right to run commands in pods (get and create on pods/exec).", said.trim()),
                code if said.trim().is_empty() => format!("The cluster refused to run the command in pod {pod}: HTTP {code}."),
                _ => format!("The cluster refused to run the command in pod {pod}: {}", said.trim()),
            }
        }
        other => unreachable(&other),
    })?;

    let mut status: Option<Value> = None;
    loop {
        match socket.read() {
            Ok(Message::Binary(data)) => {
                let Some((channel, rest)) = data.split_first() else { continue };
                match channel {
                    1 => {
                        let _ = out.write_all(rest);
                        let _ = out.flush();
                    }
                    2 => {
                        let _ = err.write_all(rest);
                        let _ = err.flush();
                    }
                    3 if !rest.is_empty() => status = serde_json::from_slice(rest).ok().or_else(|| Some(serde_json::json!({ "message": String::from_utf8_lossy(rest) }))),
                    _ => {}
                }
            }
            Ok(Message::Close(_)) | Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => break,
            Ok(_) => {}
            // Some clusters drop the connection without a goodbye once the command is over.
            Err(_) if status.is_some() => break,
            Err(e) => return Err(format!("The connection to the command in pod {pod} broke: {e}.")),
        }
    }
    Ok(match status {
        Some(s) => ending(&s),
        None => Ended::Refused("the cluster closed the connection without saying how the command ended".into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn how_a_command_ended() {
        assert_eq!(ending(&json!({"status": "Success", "metadata": {}})), Ended::Code(0));
        let failed = json!({"status": "Failure", "message": "command terminated with non-zero exit code: error executing command [sh -c exit 3], exit code 3", "reason": "NonZeroExitCode", "details": {"causes": [{"reason": "ExitCode", "message": "3"}]}});
        assert_eq!(ending(&failed), Ended::Code(3));
        let refused = json!({"status": "Failure", "message": "container not found (\"web\")"});
        assert_eq!(ending(&refused), Ended::Refused("container not found (\"web\")".into()));
    }
}
