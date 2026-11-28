//! Reading the XML answers of the EC2 and STS Query APIs.

use std::collections::BTreeMap;

use quick_xml::Reader;
use quick_xml::events::Event;

/// An EC2 instance, with the fields this plugin uses.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Instance {
    pub id: String,
    pub state: String,
    pub instance_type: String,
    pub private_dns: String,
    pub public_dns: String,
    pub private_ip: String,
    pub public_ip: String,
    pub az: String,
    pub vpc_id: String,
    pub subnet_id: String,
    pub image_id: String,
    pub arch: String,
    pub platform: String,
    pub tags: BTreeMap<String, String>,
    pub region: String,
}

/// Walk `xml`, calling `on(path, Some(text))` for text inside an element, where `path` is
/// the element names from the root, and `on(path, None)` when an element ends. Text can
/// come in several pieces (around entities like `&amp;`).
fn walk(xml: &str, mut on: impl FnMut(&[String], Option<&str>)) -> Result<(), String> {
    let mut reader = Reader::from_str(xml);
    let mut path: Vec<String> = Vec::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => path.push(e.local_name().as_ref().to_string()),
            Ok(Event::End(_)) => {
                on(&path, None);
                path.pop();
            }
            Ok(Event::Text(t)) => {
                let text: &str = t.as_ref();
                // Whitespace between elements; text next to an entity keeps its spaces.
                if !text.trim().is_empty() {
                    on(&path, Some(text));
                }
            }
            Ok(Event::GeneralRef(r)) => {
                let ch: Option<char> = match r.as_ref() {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    _ => r.resolve_char_ref().ok().flatten(),
                };
                if let Some(c) = ch {
                    on(&path, Some(c.encode_utf8(&mut [0; 4])));
                }
            }
            Ok(Event::Eof) => return Ok(()),
            Ok(_) => {}
            Err(e) => return Err(format!("bad XML from AWS: {e}")),
        }
    }
}

fn ends_with(path: &[String], tail: &[&str]) -> bool {
    path.len() >= tail.len() && path[path.len() - tail.len()..].iter().zip(tail).all(|(a, b)| a == b)
}

/// The instances in a `DescribeInstances` answer, and the token for the next page.
pub fn instances(xml: &str, region: &str) -> Result<(Vec<Instance>, Option<String>), String> {
    // An instance is DescribeInstancesResponse/reservationSet/item/instancesSet/item.
    const DEPTH: usize = 5;
    let mut out = Vec::new();
    let mut cur = Instance::default();
    let mut tag_key = String::new();
    let mut tag_value = String::new();
    let mut next = None;
    let in_instance = |p: &[String]| p.len() > DEPTH && p[1] == "reservationSet" && p[3] == "instancesSet";
    walk(xml, |p, text| {
        let Some(text) = text else {
            if p.len() == DEPTH + 2 && in_instance(p) && ends_with(p, &["tagSet", "item"]) {
                if !tag_key.is_empty() {
                    cur.tags.insert(std::mem::take(&mut tag_key).trim().to_string(), std::mem::take(&mut tag_value).trim().to_string());
                }
                tag_key.clear();
                tag_value.clear();
            } else if p.len() == DEPTH && p[1] == "reservationSet" && p[3] == "instancesSet" && p[4] == "item" {
                let mut done = std::mem::take(&mut cur);
                done.region = region.to_string();
                out.push(done);
            }
            return;
        };
        {
            if p.len() == 2 && p[1] == "nextToken" {
                next = Some(text.to_string());
                return;
            }
            if !in_instance(p) {
                return;
            }
            let rel: Vec<&str> = p[DEPTH..].iter().map(String::as_str).collect();
            let field = match rel.as_slice() {
                ["instanceId"] => &mut cur.id,
                ["instanceState", "name"] => &mut cur.state,
                ["instanceType"] => &mut cur.instance_type,
                ["privateDnsName"] => &mut cur.private_dns,
                ["dnsName"] => &mut cur.public_dns,
                ["privateIpAddress"] => &mut cur.private_ip,
                ["ipAddress"] => &mut cur.public_ip,
                ["placement", "availabilityZone"] => &mut cur.az,
                ["vpcId"] => &mut cur.vpc_id,
                ["subnetId"] => &mut cur.subnet_id,
                ["imageId"] => &mut cur.image_id,
                ["architecture"] => &mut cur.arch,
                ["platformDetails"] => &mut cur.platform,
                ["tagSet", "item", "key"] => &mut tag_key,
                ["tagSet", "item", "value"] => &mut tag_value,
                _ => return,
            };
            field.push_str(text);
        }
    })?;
    Ok((out, next))
}

/// Region names from a `DescribeRegions` answer.
pub fn regions(xml: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    walk(xml, |p, text| {
        if let Some(text) = text
            && ends_with(p, &["regionInfo", "item", "regionName"])
        {
            out.push(text.trim().to_string());
        }
    })?;
    Ok(out)
}

/// The credentials in an STS `AssumeRole` or `AssumeRoleWithWebIdentity` answer.
pub fn sts_credentials(xml: &str) -> Result<(String, String, String), String> {
    let (mut id, mut secret, mut token) = (String::new(), String::new(), String::new());
    walk(xml, |p, text| {
        let Some(text) = text else { return };
        if ends_with(p, &["Credentials", "AccessKeyId"]) {
            id.push_str(text.trim());
        } else if ends_with(p, &["Credentials", "SecretAccessKey"]) {
            secret.push_str(text.trim());
        } else if ends_with(p, &["Credentials", "SessionToken"]) {
            token.push_str(text.trim());
        }
    })?;
    if id.is_empty() || secret.is_empty() {
        return Err("STS answered without credentials".into());
    }
    Ok((id, secret, token))
}

/// `Code: Message` from an AWS error answer, if it is one.
pub fn error(xml: &str) -> Option<String> {
    let (mut code, mut message) = (String::new(), String::new());
    let _ = walk(xml, |p, text| {
        let Some(text) = text else { return };
        if ends_with(p, &["Error", "Code"]) {
            code.push_str(text.trim());
        } else if ends_with(p, &["Error", "Message"]) {
            message.push_str(text);
        }
    });
    let message = message.trim().to_string();
    (!code.is_empty()).then(|| if message.is_empty() { code } else { format!("{code}: {message}") })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<DescribeInstancesResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/">
  <requestId>r-1</requestId>
  <reservationSet>
    <item>
      <reservationId>r-0a</reservationId>
      <instancesSet>
        <item>
          <instanceId>i-0aaa</instanceId>
          <imageId>ami-1</imageId>
          <instanceState><code>16</code><name>running</name></instanceState>
          <privateDnsName>ip-10-0-0-5.ec2.internal</privateDnsName>
          <dnsName/>
          <instanceType>t3.micro</instanceType>
          <placement><availabilityZone>us-east-1a</availabilityZone><tenancy>default</tenancy></placement>
          <subnetId>subnet-1</subnetId>
          <vpcId>vpc-1</vpcId>
          <privateIpAddress>10.0.0.5</privateIpAddress>
          <architecture>x86_64</architecture>
          <platformDetails>Linux/UNIX</platformDetails>
          <networkInterfaceSet><item><privateIpAddress>10.9.9.9</privateIpAddress></item></networkInterfaceSet>
          <tagSet>
            <item><key>Name</key><value>web &amp; api</value></item>
            <item><key>Environment</key><value>prod</value></item>
          </tagSet>
        </item>
        <item>
          <instanceId>i-0bbb</instanceId>
          <instanceState><code>80</code><name>stopped</name></instanceState>
          <privateIpAddress>10.0.0.6</privateIpAddress>
        </item>
      </instancesSet>
    </item>
  </reservationSet>
  <nextToken>page-2</nextToken>
</DescribeInstancesResponse>"#;

    #[test]
    fn instances_are_read_with_their_tags_and_the_next_page() {
        let (list, next) = instances(PAGE, "us-east-1").unwrap();
        assert_eq!(next.as_deref(), Some("page-2"));
        assert_eq!(list.len(), 2);
        let a = &list[0];
        assert_eq!((a.id.as_str(), a.state.as_str(), a.private_ip.as_str(), a.az.as_str()), ("i-0aaa", "running", "10.0.0.5", "us-east-1a"));
        assert_eq!(a.tags.get("Name").map(String::as_str), Some("web & api"));
        assert_eq!(a.tags.get("Environment").map(String::as_str), Some("prod"));
        assert_eq!(a.region, "us-east-1");
        assert_eq!((list[1].id.as_str(), list[1].state.as_str(), list[1].tags.len()), ("i-0bbb", "stopped", 0));
    }

    #[test]
    fn errors_regions_and_sts() {
        assert_eq!(
            error("<Response><Errors><Error><Code>UnauthorizedOperation</Code><Message>You are not authorized.</Message></Error></Errors></Response>").as_deref(),
            Some("UnauthorizedOperation: You are not authorized.")
        );
        assert_eq!(regions("<DescribeRegionsResponse><regionInfo><item><regionName>eu-west-1</regionName></item><item><regionName>us-east-1</regionName></item></regionInfo></DescribeRegionsResponse>").unwrap(), ["eu-west-1", "us-east-1"]);
        let (id, secret, token) = sts_credentials("<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>ASIA1</AccessKeyId><SecretAccessKey>s</SecretAccessKey><SessionToken>t</SessionToken></Credentials></AssumeRoleResult></AssumeRoleResponse>").unwrap();
        assert_eq!((id.as_str(), secret.as_str(), token.as_str()), ("ASIA1", "s", "t"));
    }
}
