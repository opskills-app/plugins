//! Calls to Compute Engine: every instance of a project.

use std::collections::BTreeMap;

use serde_json::Value;

/// One instance, with what OpSkills shows of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Instance {
    pub project: String,
    pub name: String,
    pub id: String,
    pub zone: String,
    /// RUNNING, TERMINATED (stopped), STOPPING, PROVISIONING, STAGING, SUSPENDED, ...
    pub status: String,
    pub machine_type: String,
    pub labels: BTreeMap<String, String>,
    pub network_tags: Vec<String>,
    pub internal_ip: String,
    pub external_ip: String,
    /// A host name of its own, when the instance was given one.
    pub hostname: String,
    pub network: String,
    pub subnetwork: String,
    pub cpu_platform: String,
    pub created: String,
    pub spot: bool,
}

/// The last part of a resource's address: `e2-small` of `.../machineTypes/e2-small`.
fn last(url: &str) -> String {
    url.rsplit('/').next().unwrap_or(url).to_string()
}

fn text(v: &Value, path: &str) -> String {
    v.pointer(path).and_then(Value::as_str).unwrap_or("").to_string()
}

/// An instance as the API describes it.
pub fn instance(project: &str, v: &Value) -> Instance {
    let nic = v.pointer("/networkInterfaces/0").cloned().unwrap_or(Value::Null);
    // The first external address of any interface.
    let external = v
        .get("networkInterfaces")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .flat_map(|n| n.get("accessConfigs").and_then(Value::as_array).into_iter().flatten())
        .find_map(|a| a.get("natIP").and_then(Value::as_str).filter(|ip| !ip.is_empty()))
        .unwrap_or("")
        .to_string();
    let model = text(v, "/scheduling/provisioningModel");
    Instance {
        project: project.to_string(),
        name: text(v, "/name"),
        // Ids are numbers too large for some readers, so the API sends them as text.
        id: v.get("id").map(|i| i.as_str().map(str::to_string).unwrap_or_else(|| i.to_string())).unwrap_or_default(),
        zone: last(&text(v, "/zone")),
        status: text(v, "/status"),
        machine_type: last(&text(v, "/machineType")),
        labels: v.get("labels").and_then(Value::as_object).into_iter().flatten().filter_map(|(k, val)| Some((k.clone(), val.as_str()?.to_string()))).collect(),
        network_tags: v.pointer("/tags/items").and_then(Value::as_array).into_iter().flatten().filter_map(|t| t.as_str().map(str::to_string)).collect(),
        internal_ip: text(&nic, "/networkIP"),
        external_ip: external,
        hostname: text(v, "/hostname"),
        network: last(&text(&nic, "/network")),
        subnetwork: last(&text(&nic, "/subnetwork")),
        // A stopped instance has "Unknown CPU Platform": nothing worth showing.
        cpu_platform: Some(text(v, "/cpuPlatform")).filter(|p| !p.starts_with("Unknown")).unwrap_or_default(),
        created: text(v, "/creationTimestamp"),
        spot: model == "SPOT" || v.pointer("/scheduling/preemptible").and_then(Value::as_bool) == Some(true),
    }
}

/// Is a zone one of the wanted ones? A region names all its zones: `europe-west1`
/// takes `europe-west1-b`. Nothing wanted means everywhere.
pub fn in_zones(zone: &str, wanted: &[String]) -> bool {
    wanted.is_empty() || wanted.iter().any(|w| zone == w || zone.strip_prefix(w.as_str()).is_some_and(|rest| rest.starts_with('-') && rest.len() == 2))
}

fn encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// Why Google refused, in its own words.
fn refusal(project: &str, status: u16, doc: &Value) -> String {
    let said = doc.pointer("/error/message").and_then(Value::as_str).unwrap_or("").trim();
    // Google goes on with a link to its console and advice to wait: the first sentence
    // says what is wrong.
    let said = said.lines().next().unwrap_or("");
    let said = said.split(" Enable it by visiting ").next().unwrap_or(said);
    match status {
        401 => format!("Google didn't accept the sign-in for the project {project} (401). {said}"),
        403 => format!("The project {project}: {said} The account OpSkills signs in with needs the role Compute Viewer (compute.instances.list) in the project, and the Compute Engine API must be on there."),
        404 => format!("There is no project {project}, or this account can't see it. {said}"),
        _ if !said.is_empty() => format!("The project {project}: {said}"),
        _ => format!("The project {project}: Google answered HTTP {status}."),
    }
}

/// Every instance of a project, in every zone, all pages.
pub fn instances(agent: &ureq::Agent, endpoint: &str, token: &str, project: &str, filter: Option<&str>) -> Result<Vec<Instance>, String> {
    if project.is_empty() || !project.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | ':' | '_')) {
        return Err(format!("{project:?} isn't a project ID. Use the ID, like acme-prod, not the project's name or number with spaces."));
    }
    let mut out = Vec::new();
    let mut page: Option<String> = None;
    loop {
        let mut url = format!("{endpoint}/compute/v1/projects/{project}/aggregated/instances?maxResults=500");
        if let Some(f) = filter {
            url.push_str(&format!("&filter={}", encode(f)));
        }
        if let Some(p) = &page {
            url.push_str(&format!("&pageToken={}", encode(p)));
        }
        let mut res = agent.get(&url).header("authorization", format!("Bearer {token}")).header("accept", "application/json").call().map_err(|e| format!("The project {project}: Compute Engine at {endpoint} can't be reached: {e}."))?;
        let status = res.status().as_u16();
        let body = res.body_mut().with_config().limit(64_000_000).read_to_string().map_err(|e| format!("The project {project}: the answer couldn't be read: {e}."))?;
        let doc: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        if !(200..300).contains(&status) {
            return Err(refusal(project, status, &doc));
        }
        // The answer is by zone; a zone without instances has a note in their place.
        for zone in doc.get("items").and_then(Value::as_object).into_iter().flat_map(|m| m.values()) {
            out.extend(zone.get("instances").and_then(Value::as_array).into_iter().flatten().map(|i| instance(project, i)));
        }
        page = doc.get("nextPageToken").and_then(Value::as_str).filter(|t| !t.is_empty()).map(str::to_string);
        if page.is_none() {
            return Ok(out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_instance_from_the_api() {
        let v = json!({
            "id": "4567890123456789012", "name": "web-1", "status": "RUNNING", "hostname": "web-1.acme.example",
            "zone": "https://www.googleapis.com/compute/v1/projects/acme-prod/zones/europe-west1-b",
            "machineType": "https://www.googleapis.com/compute/v1/projects/acme-prod/zones/europe-west1-b/machineTypes/e2-small",
            "labels": {"env": "prod", "role": "web"}, "tags": {"items": ["http-server", "ssh"]},
            "cpuPlatform": "Intel Broadwell", "creationTimestamp": "2026-11-02T09:15:00.000-08:00",
            "scheduling": {"provisioningModel": "SPOT"},
            "networkInterfaces": [{"networkIP": "10.132.0.5", "network": "https://www.googleapis.com/compute/v1/projects/acme-prod/global/networks/default",
                                    "subnetwork": "https://www.googleapis.com/compute/v1/projects/acme-prod/regions/europe-west1/subnetworks/apps",
                                    "accessConfigs": [{"name": "External NAT", "natIP": "203.0.113.20"}]}]});
        let i = instance("acme-prod", &v);
        assert_eq!((i.name.as_str(), i.id.as_str(), i.zone.as_str(), i.status.as_str()), ("web-1", "4567890123456789012", "europe-west1-b", "RUNNING"));
        assert_eq!((i.machine_type.as_str(), i.internal_ip.as_str(), i.external_ip.as_str()), ("e2-small", "10.132.0.5", "203.0.113.20"));
        assert_eq!((i.network.as_str(), i.subnetwork.as_str(), i.hostname.as_str(), i.spot), ("default", "apps", "web-1.acme.example", true));
        assert_eq!(i.labels["role"], "web");
        assert_eq!(i.network_tags, ["http-server", "ssh"]);
        let bare = instance("p", &json!({"name": "x", "id": 12, "cpuPlatform": "Unknown CPU Platform"}));
        assert_eq!(bare.cpu_platform, "");
        assert_eq!((bare.id.as_str(), bare.internal_ip.as_str(), bare.external_ip.as_str(), bare.spot), ("12", "", "", false));
    }

    #[test]
    fn zones_regions_and_refusals() {
        let w = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(in_zones("europe-west1-b", &[]));
        assert!(in_zones("europe-west1-b", &w(&["europe-west1"])) && in_zones("europe-west1-b", &w(&["us-east1-c", "europe-west1-b"])));
        assert!(!in_zones("europe-west10-b", &w(&["europe-west1"])) && !in_zones("europe-west1-b", &w(&["europe-west1-c"])));

        // Google's words as they come: one line, with a link and advice after the first sentence.
        let said = json!({"error": {"code": 403, "message": "Compute Engine API has not been used in project acme before or it is disabled. Enable it by visiting https://console.developers.google.com/apis/api/compute.googleapis.com/overview?project=acme then retry. If you enabled this API recently, wait a few minutes for the action to propagate to our systems and retry."}});
        let e = refusal("acme", 403, &said);
        assert!(e.starts_with("The project acme: Compute Engine API has not been used in project acme before or it is disabled. The account OpSkills signs in with needs the role Compute Viewer"), "{e}");
        assert!(!e.contains("Enable it by visiting") && !e.contains("console.developers"), "{e}");
        assert!(refusal("nope", 404, &json!({})).contains("There is no project nope"));
        assert_eq!(refusal("p", 500, &json!({})), "The project p: Google answered HTTP 500.");
        assert_eq!(encode("labels.env=prod AND name:web-*"), "labels.env%3Dprod%20AND%20name%3Aweb-%2A");
    }
}
