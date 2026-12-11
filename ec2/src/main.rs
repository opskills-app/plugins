//! OpSkills inventory plugin for Amazon EC2: prints the instances as an OpSkills hosts
//! document. Settings come from OPSKILLS_CONFIG_* variables (see opskills-plugin.toml);
//! errors go to standard error with a non-zero exit, so OpSkills keeps the last good
//! hosts and shows why.

mod aws;
mod mapping;
mod sigv4;
mod xml;

use std::process::ExitCode;

use sigv4::Credentials;

/// OpSkills accepts at most this many hosts from one source.
const MAX_HOSTS: usize = 5000;

fn setting(key: &str) -> Option<String> {
    std::env::var(format!("OPSKILLS_CONFIG_{key}")).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn list(key: &str, default: &str) -> Vec<String> {
    setting(key).unwrap_or_else(|| default.to_string()).split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

/// `Name=V1,V2;Name2=V3` to EC2 API filters.
fn parse_filters(text: &str) -> Result<Vec<(String, Vec<String>)>, String> {
    let mut out = Vec::new();
    for part in text.split(';').map(str::trim).filter(|p| !p.is_empty()) {
        let (name, values) = part.split_once('=').ok_or_else(|| format!("The filter {part:?} needs Name=Value."))?;
        let values: Vec<String> = values.split(',').map(|v| v.trim().to_string()).filter(|v| !v.is_empty()).collect();
        if name.trim().is_empty() || values.is_empty() {
            return Err(format!("The filter {part:?} needs Name=Value."));
        }
        out.push((name.trim().to_string(), values));
    }
    Ok(out)
}

fn run() -> Result<String, String> {
    let client = aws::Client::new(setting("ENDPOINT"), setting("PROXY").as_deref())?;
    let regions = list("REGIONS", "us-east-1");
    let all = regions.iter().any(|r| r == "all");
    // STS and DescribeRegions need a region; the first one named, or the server's.
    let home = regions
        .iter()
        .find(|r| *r != "all")
        .cloned()
        .or_else(|| std::env::var("AWS_REGION").ok())
        .or_else(|| std::env::var("AWS_DEFAULT_REGION").ok())
        .unwrap_or_else(|| "us-east-1".into());

    let mut creds = match (setting("ACCESS_KEY_ID"), setting("SECRET_ACCESS_KEY")) {
        (Some(id), Some(secret)) => Credentials { access_key_id: id, secret_access_key: secret, session_token: setting("SESSION_TOKEN") },
        (Some(_), None) | (None, Some(_)) => return Err("Set both the access key ID and the secret access key, or neither to use the server's own AWS identity.".into()),
        (None, None) => client.ambient_credentials(&home)?,
    };
    if let Some(role) = setting("ROLE_ARN") {
        creds = client.assume_role(&creds, &home, &role, setting("EXTERNAL_ID").as_deref())?;
    }

    let regions = if all { client.describe_regions(&creds, &home)? } else { regions };
    let mut filters = parse_filters(&setting("FILTERS").unwrap_or_default())?;
    // "all" is every state: OpSkills gives a cleared setting its default again, so empty
    // can't say it.
    let states: Vec<String> = list("STATES", "running").iter().map(|s| s.to_lowercase()).collect();
    if !states.is_empty() && !states.iter().any(|s| s == "all") && !filters.iter().any(|(n, _)| n == "instance-state-name") {
        filters.push(("instance-state-name".into(), states));
    }

    // Every region at once; any failure fails the whole list, so no region's hosts vanish.
    let results: Vec<Result<Vec<xml::Instance>, String>> = std::thread::scope(|s| {
        let handles: Vec<_> = regions.iter().map(|r| s.spawn(|| client.describe_instances(&creds, r, &filters))).collect();
        handles.into_iter().map(|h| h.join().unwrap_or_else(|_| Err("a region's query crashed".into()))).collect()
    });
    let mut instances = Vec::new();
    let mut errors = Vec::new();
    for r in results {
        match r {
            Ok(list) => instances.extend(list),
            Err(e) => errors.push(e),
        }
    }
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    instances.sort_by(|a, b| (&a.region, &a.id).cmp(&(&b.region, &b.id)));
    let options = mapping::Options {
        address: mapping::Address::parse(&setting("ADDRESS").unwrap_or_default())?,
        tag_keys: list("TAG_KEYS", ""),
        extra_tags: list("EXTRA_TAGS", "ec2"),
    };
    let hosts = mapping::hosts(&instances, &options);
    if hosts.len() > MAX_HOSTS {
        return Err(format!("Found {} instances; OpSkills takes at most {MAX_HOSTS} from one source. Narrow the filters or split the regions over several sources.", hosts.len()));
    }
    serde_json::to_string(&serde_json::json!({ "hosts": hosts })).map_err(|e| e.to_string())
}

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
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("opskills-ec2 {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    match run() {
        Ok(doc) => {
            println!("{doc}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_parse() {
        assert_eq!(
            parse_filters("tag:Environment=prod, stage; instance-type=t3.*").unwrap(),
            vec![("tag:Environment".to_string(), vec!["prod".to_string(), "stage".to_string()]), ("instance-type".to_string(), vec!["t3.*".to_string()])]
        );
        assert!(parse_filters("nonsense").is_err());
        assert!(parse_filters("").unwrap().is_empty());
    }
}
