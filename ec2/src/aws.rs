//! Calls to AWS: credentials (from settings or the server's own identity), STS, and EC2.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::sigv4::{self, Credentials};
use crate::xml;

const EC2_VERSION: &str = "2016-11-15";
const STS_VERSION: &str = "2011-06-15";

/// How to reach AWS.
pub struct Client {
    agent: ureq::Agent,
    /// Short timeouts for the instance metadata service, which only answers on EC2.
    local: ureq::Agent,
    /// Another endpoint for EC2 and STS (VPC endpoints, tests), instead of AWS's own.
    pub endpoint: Option<String>,
}

impl Client {
    pub fn new(endpoint: Option<String>, proxy: Option<&str>) -> Result<Client, String> {
        let mut config = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(30))).http_status_as_error(false).max_redirects(0);
        if let Some(p) = proxy {
            config = config.proxy(Some(ureq::Proxy::new(p).map_err(|e| format!("the proxy {p:?}: {e}"))?));
        }
        let local = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(3))).http_status_as_error(false).max_redirects(0).build().into();
        Ok(Client { agent: config.build().into(), local, endpoint: endpoint.map(|e| e.trim_end_matches('/').to_string()) })
    }

    fn url(&self, service: &str, region: &str) -> String {
        match &self.endpoint {
            Some(e) => e.clone(),
            None => format!("https://{service}.{region}.amazonaws.com"),
        }
    }

    /// A signed Query API call; the answer's XML, or AWS's error.
    fn query(&self, creds: &Credentials, service: &str, region: &str, params: &[(&str, String)]) -> Result<String, String> {
        let url = self.url(service, region);
        let host = url.split("://").nth(1).unwrap_or(&url).split('/').next().unwrap_or_default().to_string();
        let mut pairs: Vec<(String, String)> = params.iter().map(|(k, v)| (sigv4::encode(k), sigv4::encode(v))).collect();
        pairs.sort();
        let body = pairs.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&");
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let date = sigv4::amz_date(now);
        let content_type = "application/x-www-form-urlencoded; charset=utf-8".to_string();
        let mut headers = vec![("content-type", content_type.clone()), ("host", host), ("x-amz-date", date.clone())];
        if let Some(t) = &creds.session_token {
            headers.push(("x-amz-security-token", t.clone()));
        }
        let auth = sigv4::authorization(creds, region, service, &date, &sigv4::Request { method: "POST", path: "/", query: "", headers: &headers, body: body.as_bytes() });
        let mut req = self.agent.post(format!("{url}/")).header("content-type", content_type).header("x-amz-date", date).header("authorization", auth);
        if let Some(t) = &creds.session_token {
            req = req.header("x-amz-security-token", t);
        }
        let mut res = req.send(body).map_err(|e| format!("{service} in {region}: {e}"))?;
        let status = res.status();
        let text = res.body_mut().with_config().limit(32_000_000).read_to_string().map_err(|e| format!("{service} in {region}: {e}"))?;
        if !status.is_success() {
            let why = xml::error(&text).unwrap_or_else(|| format!("HTTP {status}"));
            return Err(format!("{service} in {region}: {why}"));
        }
        Ok(text)
    }

    /// Every instance in `region` matching `filters` (name and values), all pages.
    pub fn describe_instances(&self, creds: &Credentials, region: &str, filters: &[(String, Vec<String>)]) -> Result<Vec<xml::Instance>, String> {
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let mut params: Vec<(String, String)> = vec![("Action".into(), "DescribeInstances".into()), ("Version".into(), EC2_VERSION.into()), ("MaxResults".into(), "1000".into())];
            for (i, (name, values)) in filters.iter().enumerate() {
                params.push((format!("Filter.{}.Name", i + 1), name.clone()));
                for (j, v) in values.iter().enumerate() {
                    params.push((format!("Filter.{}.Value.{}", i + 1, j + 1), v.clone()));
                }
            }
            if let Some(t) = &token {
                params.push(("NextToken".into(), t.clone()));
            }
            let refs: Vec<(&str, String)> = params.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
            let (page, next) = xml::instances(&self.query(creds, "ec2", region, &refs)?, region)?;
            out.extend(page);
            match next {
                Some(t) if !t.is_empty() => token = Some(t),
                _ => return Ok(out),
            }
        }
    }

    /// The regions enabled for the account.
    pub fn describe_regions(&self, creds: &Credentials, region: &str) -> Result<Vec<String>, String> {
        xml::regions(&self.query(creds, "ec2", region, &[("Action", "DescribeRegions".into()), ("Version", EC2_VERSION.into())])?)
    }

    /// Credentials for `role_arn`, assumed with `creds`.
    pub fn assume_role(&self, creds: &Credentials, region: &str, role_arn: &str, external_id: Option<&str>) -> Result<Credentials, String> {
        let mut params = vec![
            ("Action", "AssumeRole".to_string()),
            ("Version", STS_VERSION.to_string()),
            ("RoleArn", role_arn.to_string()),
            ("RoleSessionName", "opskills-inventory".to_string()),
            ("DurationSeconds", "900".to_string()),
        ];
        if let Some(x) = external_id {
            params.push(("ExternalId", x.to_string()));
        }
        let (id, secret, token) = xml::sts_credentials(&self.query(creds, "sts", region, &params).map_err(|e| format!("assuming {role_arn}: {e}"))?)?;
        Ok(Credentials { access_key_id: id, secret_access_key: secret, session_token: Some(token).filter(|t| !t.is_empty()) })
    }

    /// The server's own AWS identity, as the AWS SDKs find it: environment variables, web
    /// identity (EKS), container credentials (ECS, EKS Pod Identity), then the instance
    /// profile (IMDSv2).
    pub fn ambient_credentials(&self, region: &str) -> Result<Credentials, String> {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        if let (Some(id), Some(secret)) = (env("AWS_ACCESS_KEY_ID"), env("AWS_SECRET_ACCESS_KEY")) {
            return Ok(Credentials { access_key_id: id, secret_access_key: secret, session_token: env("AWS_SESSION_TOKEN") });
        }
        if let (Some(file), Some(role)) = (env("AWS_WEB_IDENTITY_TOKEN_FILE"), env("AWS_ROLE_ARN")) {
            let token = std::fs::read_to_string(&file).map_err(|e| format!("reading the web identity token {file}: {e}"))?;
            return self.assume_role_with_web_identity(region, &role, token.trim(), env("AWS_ROLE_SESSION_NAME").as_deref().unwrap_or("opskills-inventory"));
        }
        let container_url = env("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI").map(|u| format!("http://169.254.170.2{u}")).or_else(|| env("AWS_CONTAINER_CREDENTIALS_FULL_URI"));
        if let Some(url) = container_url {
            let token = env("AWS_CONTAINER_AUTHORIZATION_TOKEN").or_else(|| env("AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE").and_then(|f| std::fs::read_to_string(f).ok()).map(|t| t.trim().to_string()));
            let mut req = self.local.get(&url);
            if let Some(t) = token {
                req = req.header("authorization", t);
            }
            let mut res = req.call().map_err(|e| format!("container credentials: {e}"))?;
            return parse_json_credentials(&res.body_mut().read_to_string().map_err(|e| format!("container credentials: {e}"))?, "container credentials");
        }
        self.instance_profile()
    }

    fn assume_role_with_web_identity(&self, region: &str, role: &str, token: &str, session: &str) -> Result<Credentials, String> {
        // Unsigned: the token is the proof.
        let url = self.url("sts", region);
        let body = [
            ("Action", "AssumeRoleWithWebIdentity"),
            ("Version", STS_VERSION),
            ("RoleArn", role),
            ("RoleSessionName", session),
            ("WebIdentityToken", token),
            ("DurationSeconds", "900"),
        ]
        .iter()
        .map(|(k, v)| format!("{}={}", sigv4::encode(k), sigv4::encode(v)))
        .collect::<Vec<_>>()
        .join("&");
        let mut res = self.agent.post(format!("{url}/")).header("content-type", "application/x-www-form-urlencoded; charset=utf-8").send(body).map_err(|e| format!("web identity: {e}"))?;
        let status = res.status();
        let text = res.body_mut().read_to_string().map_err(|e| format!("web identity: {e}"))?;
        if !status.is_success() {
            return Err(format!("assuming {role} with the web identity token: {}", xml::error(&text).unwrap_or_else(|| format!("HTTP {status}"))));
        }
        let (id, secret, t) = xml::sts_credentials(&text)?;
        Ok(Credentials { access_key_id: id, secret_access_key: secret, session_token: Some(t).filter(|t| !t.is_empty()) })
    }

    /// The instance profile's credentials, through IMDSv2.
    fn instance_profile(&self) -> Result<Credentials, String> {
        let none = || "No AWS credentials: set an access key in the source, or run OpSkills with an AWS role (an EC2 instance profile, ECS task role or EKS service account).".to_string();
        let base = "http://169.254.169.254/latest";
        let mut res = self.local.put(format!("{base}/api/token")).header("x-aws-ec2-metadata-token-ttl-seconds", "300").send("").map_err(|_| none())?;
        if !res.status().is_success() {
            return Err(none());
        }
        let token = res.body_mut().read_to_string().map_err(|_| none())?;
        let get = |path: &str| -> Result<String, String> {
            let mut r = self.local.get(format!("{base}/meta-data/iam/security-credentials/{path}")).header("x-aws-ec2-metadata-token", &token).call().map_err(|e| e.to_string())?;
            if !r.status().is_success() {
                return Err(format!("HTTP {}", r.status()));
            }
            r.body_mut().read_to_string().map_err(|e| e.to_string())
        };
        let role = get("").map_err(|_| "This EC2 instance has no instance profile (IAM role).".to_string())?;
        let role = role.lines().next().unwrap_or_default().trim().to_string();
        parse_json_credentials(&get(&role).map_err(|e| format!("instance profile {role}: {e}"))?, "the instance profile")
    }
}

fn parse_json_credentials(text: &str, from: &str) -> Result<Credentials, String> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Raw {
        access_key_id: String,
        secret_access_key: String,
        #[serde(default)]
        token: Option<String>,
    }
    let raw: Raw = serde_json::from_str(text).map_err(|e| format!("{from} answered something else: {e}"))?;
    Ok(Credentials { access_key_id: raw.access_key_id, secret_access_key: raw.secret_access_key, session_token: raw.token.filter(|t| !t.is_empty()) })
}
