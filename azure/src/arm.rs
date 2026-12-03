//! Calls to the Azure Resource Manager: the subscriptions an account sees, and every
//! virtual machine of a subscription with its power state and addresses.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use serde_json::Value;

const SUBSCRIPTIONS_API: &str = "2022-12-01";
const COMPUTE_API: &str = "2024-07-01";
const NETWORK_API: &str = "2024-05-01";
const GROUPS_API: &str = "2021-04-01";
/// How often a call is tried when Azure says it is busy.
const TRIES: u32 = 4;
/// The longest wait Azure can ask for before the next try.
const MAX_WAIT: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, PartialEq)]
pub struct Subscription {
    pub id: String,
    pub name: String,
    /// Enabled, Warned, PastDue, Disabled, Deleted.
    pub state: String,
}

/// One virtual machine, with what OpSkills shows of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Machine {
    /// The subscription's name.
    pub subscription: String,
    pub subscription_id: String,
    pub resource_group: String,
    pub name: String,
    pub vm_id: String,
    pub location: String,
    pub zone: String,
    pub size: String,
    /// running, deallocated, stopped, starting, stopping, deallocating, unknown.
    pub power_state: String,
    pub tags: BTreeMap<String, String>,
    /// What the machine calls itself.
    pub computer_name: String,
    /// Linux or Windows.
    pub os_type: String,
    /// publisher:offer:sku of the image it was made from.
    pub image: String,
    pub private_ip: String,
    pub public_ip: String,
    /// The DNS name of its public address, when that has a label.
    pub public_dns: String,
    pub network: String,
    pub subnet: String,
    pub created: String,
    pub spot: bool,
}

fn text(v: &Value, path: &str) -> String {
    v.pointer(path).and_then(Value::as_str).unwrap_or("").to_string()
}

/// The part of a resource's ID after a keyword: `shop` after `resourceGroups` in
/// `/subscriptions/1/resourceGroups/shop/providers/...`. Azure doesn't keep the case of
/// the keywords the same everywhere.
pub fn id_part(id: &str, after: &str) -> String {
    let mut parts = id.split('/');
    while let Some(p) = parts.next() {
        if p.eq_ignore_ascii_case(after) {
            return parts.next().unwrap_or("").to_string();
        }
    }
    String::new()
}

/// IDs are compared without case: one answer says `resourceGroups/SHOP` where another
/// says `resourceGroups/shop`.
fn key(id: &str) -> String {
    id.trim().to_lowercase()
}

/// The one marked primary, or the first.
fn primary(list: &[Value]) -> Option<&Value> {
    list.iter().find(|v| v.pointer("/properties/primary").and_then(Value::as_bool) == Some(true)).or_else(|| list.first())
}

/// The power state in a machine's status: `running` of `PowerState/running`.
pub fn power_state(status: &Value) -> String {
    status
        .pointer("/properties/instanceView/statuses")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|s| s.get("code").and_then(Value::as_str))
        .find_map(|c| c.strip_prefix("PowerState/"))
        .unwrap_or("unknown")
        .to_lowercase()
}

/// What a subscription's lists hold besides the machines themselves, each by lowercase
/// ID (the resource groups by lowercase name).
#[derive(Default)]
pub struct Around {
    pub statuses: HashMap<String, Value>,
    pub nics: HashMap<String, Value>,
    pub addresses: HashMap<String, Value>,
    /// The resource groups' names as they were written when they were made.
    pub groups: HashMap<String, String>,
}

/// A machine from the lists of its subscription.
pub fn machine(sub: &Subscription, vm: &Value, around: &Around) -> Machine {
    let Around { statuses, nics, addresses, groups } = around;
    let id = text(vm, "/id");
    let status = statuses.get(&key(&id));
    let image = ["publisher", "offer", "sku"].map(|k| text(vm, &format!("/properties/storageProfile/imageReference/{k}")));
    // The list of machines writes a resource group's name in capitals, whatever it is.
    let group = id_part(&id, "resourceGroups");
    let group = groups.get(&group.to_lowercase()).cloned().unwrap_or(group);

    // The machine's interfaces, the primary one first; in each, the primary address first.
    let refs: Vec<Value> = vm.pointer("/properties/networkProfile/networkInterfaces").and_then(Value::as_array).cloned().unwrap_or_default();
    let first = primary(&refs).map(|r| key(&text(r, "/id")));
    let mut mine: Vec<&Value> = refs.iter().filter_map(|r| nics.get(&key(&text(r, "/id")))).collect();
    mine.sort_by_key(|n| Some(key(&text(n, "/id"))) != first);
    let configs: Vec<&Value> = mine
        .iter()
        .flat_map(|n| {
            let list = n.pointer("/properties/ipConfigurations").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
            let main = primary(list);
            main.into_iter().chain(list.iter().filter(move |c| Some(*c) != main))
        })
        .collect();
    let config = configs.first().copied().cloned().unwrap_or(Value::Null);
    let subnet = text(&config, "/properties/subnet/id");
    // The first public address of any of them.
    let public = configs.iter().filter_map(|c| addresses.get(&key(&text(c, "/properties/publicIPAddress/id")))).find(|a| !text(a, "/properties/ipAddress").is_empty());

    Machine {
        subscription: sub.name.clone(),
        subscription_id: sub.id.clone(),
        resource_group: group,
        name: text(vm, "/name"),
        vm_id: text(vm, "/properties/vmId"),
        location: text(vm, "/location"),
        zone: text(vm, "/zones/0"),
        size: text(vm, "/properties/hardwareProfile/vmSize"),
        power_state: status.map(power_state).unwrap_or_else(|| "unknown".into()),
        tags: vm.get("tags").and_then(Value::as_object).into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect(),
        computer_name: text(vm, "/properties/osProfile/computerName"),
        os_type: text(vm, "/properties/storageProfile/osDisk/osType"),
        image: if image.iter().all(|p| p.is_empty()) { String::new() } else { image.join(":") },
        private_ip: text(&config, "/properties/privateIPAddress"),
        public_ip: public.map(|a| text(a, "/properties/ipAddress")).unwrap_or_default(),
        public_dns: public.map(|a| text(a, "/properties/dnsSettings/fqdn")).unwrap_or_default(),
        network: id_part(&subnet, "virtualNetworks"),
        subnet: id_part(&subnet, "subnets"),
        created: text(vm, "/properties/timeCreated"),
        spot: text(vm, "/properties/priority").eq_ignore_ascii_case("Spot"),
    }
}

/// Why Azure refused, in its own words.
pub fn refusal(what: &str, status: u16, doc: &Value) -> String {
    let said = doc.pointer("/error/message").and_then(Value::as_str).unwrap_or("").trim();
    let said = said.lines().next().unwrap_or("");
    match status {
        401 => format!("Azure didn't accept the sign-in for {what} (401). {said}"),
        403 => format!("{what}: {said} The account OpSkills signs in with needs the role Reader on the subscription, or on the resource groups it should list."),
        404 => format!("{what} isn't there, or this account can't see it. {said}"),
        _ if !said.is_empty() => format!("{what}: {said}"),
        _ => format!("{what}: Azure answered HTTP {status}."),
    }
}

/// How long to wait before the next try: what Azure asked for, within reason.
pub fn wait(retry_after: Option<&str>, tried: u32) -> Duration {
    retry_after.and_then(|s| s.trim().parse::<u64>().ok()).map(Duration::from_secs).unwrap_or_else(|| Duration::from_secs(1 << tried.min(4))).min(MAX_WAIT)
}

pub struct Arm<'a> {
    pub agent: &'a ureq::Agent,
    pub endpoint: &'a str,
    pub token: &'a str,
}

impl Arm<'_> {
    /// Every item of a list, all pages. `what` names it in messages.
    fn all(&self, path: &str, what: &str) -> Result<Vec<Value>, String> {
        let mut url = format!("{}{path}", self.endpoint);
        let mut out = Vec::new();
        loop {
            let mut tried = 0;
            let doc = loop {
                tried += 1;
                let mut res = self
                    .agent
                    .get(&url)
                    .header("authorization", format!("Bearer {}", self.token))
                    .header("accept", "application/json")
                    .call()
                    .map_err(|e| format!("{what}: Azure at {} can't be reached: {e}.", self.endpoint))?;
                let status = res.status().as_u16();
                if (status == 429 || status >= 500) && tried < TRIES {
                    let asked = res.headers().get("retry-after").and_then(|v| v.to_str().ok()).map(str::to_string);
                    std::thread::sleep(wait(asked.as_deref(), tried));
                    continue;
                }
                let body = res.body_mut().with_config().limit(64_000_000).read_to_string().map_err(|e| format!("{what}: the answer couldn't be read: {e}."))?;
                let doc: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                if !(200..300).contains(&status) {
                    return Err(refusal(what, status, &doc));
                }
                break doc;
            };
            out.extend(doc.get("value").and_then(Value::as_array).cloned().unwrap_or_default());
            match doc.get("nextLink").and_then(Value::as_str).filter(|l| !l.is_empty()) {
                None => return Ok(out),
                // The next page's address comes from the answer. The token goes only to
                // the Resource Manager it was asked for.
                Some(next) if next.strip_prefix(self.endpoint).is_some_and(|rest| rest.starts_with('/')) => url = next.to_string(),
                Some(next) => return Err(format!("{what}: Azure's answer points to another address for its next page ({}), which OpSkills doesn't follow.", next.split('?').next().unwrap_or(next))),
            }
        }
    }

    /// The subscriptions this account can see.
    pub fn subscriptions(&self) -> Result<Vec<Subscription>, String> {
        let list = self.all(&format!("/subscriptions?api-version={SUBSCRIPTIONS_API}"), "The list of subscriptions")?;
        Ok(list.iter().map(|s| Subscription { id: text(s, "/subscriptionId"), name: text(s, "/displayName"), state: text(s, "/state") }).filter(|s| !s.id.is_empty()).collect())
    }

    /// Every virtual machine of a subscription. Five lists, asked for at once.
    pub fn machines(&self, sub: &Subscription) -> Result<Vec<Machine>, String> {
        let what = format!("The subscription {}", if sub.name.is_empty() { &sub.id } else { &sub.name });
        let base = format!("/subscriptions/{}/providers", sub.id);
        let paths = [
            format!("{base}/Microsoft.Compute/virtualMachines?api-version={COMPUTE_API}"),
            format!("{base}/Microsoft.Compute/virtualMachines?api-version={COMPUTE_API}&statusOnly=true"),
            format!("{base}/Microsoft.Network/networkInterfaces?api-version={NETWORK_API}"),
            format!("{base}/Microsoft.Network/publicIPAddresses?api-version={NETWORK_API}"),
            format!("/subscriptions/{}/resourcegroups?api-version={GROUPS_API}", sub.id),
        ];
        let mut lists: Vec<Result<Vec<Value>, String>> = std::thread::scope(|s| {
            let handles: Vec<_> = paths.iter().map(|p| s.spawn(|| self.all(p, &what))).collect();
            handles.into_iter().map(|h| h.join().unwrap_or_else(|_| Err(format!("{what}: a query crashed")))).collect()
        });
        let by_id = |list: Vec<Value>| -> HashMap<String, Value> { list.into_iter().map(|v| (key(&text(&v, "/id")), v)).collect() };
        // The resource groups are only for how their names are written: an account that
        // may not list them still gets its machines.
        let groups = lists.pop().and_then(Result::ok).unwrap_or_default().iter().map(|g| text(g, "/name")).filter(|n| !n.is_empty()).map(|n| (n.to_lowercase(), n)).collect();
        let mut next = || lists.pop().unwrap_or_else(|| Ok(Vec::new()));
        let addresses = by_id(next()?);
        let nics = by_id(next()?);
        let statuses = by_id(next()?);
        let vms = next()?;
        let around = Around { statuses, nics, addresses, groups };
        Ok(vms.iter().map(|vm| machine(sub, vm, &around)).filter(|m| !m.name.is_empty()).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn by_id(list: Vec<Value>) -> HashMap<String, Value> {
        list.into_iter().map(|v| (key(v["id"].as_str().unwrap()), v)).collect()
    }

    #[test]
    fn a_machine_from_the_lists() {
        let sub = Subscription { id: "1111".into(), name: "Acme production".into(), state: "Enabled".into() };
        let rg = "/subscriptions/1111/resourceGroups/shop/providers";
        let vm = json!({
            "id": "/subscriptions/1111/resourceGroups/SHOP/providers/Microsoft.Compute/virtualMachines/web-1",
            "name": "web-1", "location": "westeurope", "zones": ["2"], "tags": {"Role": "web", "env": "prod"},
            "properties": {
                "vmId": "0b0f0e1c-1111-4222-8333-444455556666", "priority": "Spot", "timeCreated": "2026-11-02T09:15:00.123+00:00",
                "hardwareProfile": {"vmSize": "Standard_B1s"},
                "storageProfile": {"imageReference": {"publisher": "Canonical", "offer": "ubuntu-24_04-lts", "sku": "server", "version": "latest"}, "osDisk": {"osType": "Linux"}},
                "osProfile": {"computerName": "web-1"},
                "networkProfile": {"networkInterfaces": [
                    {"id": format!("{rg}/Microsoft.Network/networkInterfaces/web-1-admin"), "properties": {"primary": false}},
                    {"id": format!("{rg}/Microsoft.Network/networkInterfaces/WEB-1-nic"), "properties": {"primary": true}}]}}});
        let statuses = by_id(vec![json!({"id": format!("{rg}/Microsoft.Compute/virtualMachines/web-1"), "name": "web-1",
            "properties": {"instanceView": {"statuses": [{"code": "ProvisioningState/succeeded"}, {"code": "PowerState/running", "displayStatus": "VM running"}]}}})]);
        let nics = by_id(vec![
            json!({"id": format!("{rg}/Microsoft.Network/networkInterfaces/web-1-admin"), "properties": {"ipConfigurations": [
                {"properties": {"privateIPAddress": "10.9.0.4", "primary": true, "subnet": {"id": format!("{rg}/Microsoft.Network/virtualNetworks/admin/subnets/default")},
                                "publicIPAddress": {"id": format!("{rg}/Microsoft.Network/publicIPAddresses/web-1-ip")}}}]}}),
            json!({"id": format!("{rg}/Microsoft.Network/networkInterfaces/web-1-nic"), "properties": {"ipConfigurations": [
                {"properties": {"privateIPAddress": "10.1.0.9", "primary": false, "subnet": {"id": format!("{rg}/Microsoft.Network/virtualNetworks/shop/subnets/other")}}},
                {"properties": {"privateIPAddress": "10.1.0.4", "primary": true, "subnet": {"id": format!("{rg}/Microsoft.Network/virtualNetworks/shop/subnets/web")}}}]}}),
        ]);
        let addresses = by_id(vec![json!({"id": format!("{rg}/Microsoft.Network/publicIPAddresses/WEB-1-IP"), "properties": {"ipAddress": "203.0.113.20", "dnsSettings": {"fqdn": "acme-web-1.westeurope.cloudapp.azure.com"}}})]);
        let mut around = Around { statuses, nics, addresses, groups: HashMap::new() };
        let m = machine(&sub, &vm, &around);
        assert_eq!((m.subscription.as_str(), m.subscription_id.as_str(), m.resource_group.as_str(), m.name.as_str()), ("Acme production", "1111", "SHOP", "web-1"));
        around.groups.insert("shop".into(), "Shop".into());
        assert_eq!(machine(&sub, &vm, &around).resource_group, "Shop", "the name as the resource group has it");
        assert_eq!((m.location.as_str(), m.zone.as_str(), m.size.as_str(), m.power_state.as_str()), ("westeurope", "2", "Standard_B1s", "running"));
        assert_eq!((m.os_type.as_str(), m.image.as_str(), m.spot), ("Linux", "Canonical:ubuntu-24_04-lts:server", true));
        assert_eq!((m.private_ip.as_str(), m.network.as_str(), m.subnet.as_str()), ("10.1.0.4", "shop", "web"), "the primary interface's primary address");
        assert_eq!((m.public_ip.as_str(), m.public_dns.as_str()), ("203.0.113.20", "acme-web-1.westeurope.cloudapp.azure.com"), "a public address of any interface");
        assert_eq!((m.tags["Role"].as_str(), m.computer_name.as_str(), m.created.as_str()), ("web", "web-1", "2026-11-02T09:15:00.123+00:00"));

        let bare = machine(&sub, &json!({"id": "/subscriptions/1111/resourceGroups/data/providers/Microsoft.Compute/virtualMachines/db-1", "name": "db-1"}), &Around::default());
        assert_eq!((bare.resource_group.as_str(), bare.power_state.as_str(), bare.private_ip.as_str(), bare.image.as_str(), bare.spot), ("data", "unknown", "", "", false));
    }

    #[test]
    fn states_ids_refusals_and_waits() {
        assert_eq!(power_state(&json!({"properties": {"instanceView": {"statuses": [{"code": "ProvisioningState/succeeded"}, {"code": "PowerState/deallocated"}]}}})), "deallocated");
        assert_eq!(power_state(&json!({"properties": {"instanceView": {"statuses": [{"code": "ProvisioningState/creating"}]}}})), "unknown");
        assert_eq!(id_part("/subscriptions/1/resourcegroups/Shop/providers/x", "resourceGroups"), "Shop");
        assert_eq!(id_part("/subscriptions/1", "resourceGroups"), "");

        let said = json!({"error": {"code": "AuthorizationFailed", "message": "The client 'abc' with object id 'abc' does not have authorization to perform action 'Microsoft.Compute/virtualMachines/read' over scope '/subscriptions/1111' or the scope is invalid. If access was recently granted, please refresh your credentials."}});
        let e = refusal("The subscription Acme production", 403, &said);
        assert!(e.starts_with("The subscription Acme production: The client 'abc'") && e.contains("needs the role Reader"), "{e}");
        assert!(refusal("The subscription x", 404, &json!({})).starts_with("The subscription x isn't there"));
        assert_eq!(refusal("The subscription x", 500, &json!({})), "The subscription x: Azure answered HTTP 500.");
        assert_eq!(refusal("The subscription x", 400, &json!({"error": {"message": "Bad.\nMore."}})), "The subscription x: Bad.");

        assert_eq!(wait(Some("3"), 1), Duration::from_secs(3));
        assert_eq!(wait(Some("600"), 1), MAX_WAIT);
        assert_eq!((wait(None, 1), wait(None, 2), wait(Some("soon"), 3)), (Duration::from_secs(2), Duration::from_secs(4), Duration::from_secs(8)));
    }
}
