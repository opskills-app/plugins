# Amazon EC2 inventory

Lists your EC2 instances as OpSkills hosts: one inventory source can cover several
regions, or all of them. Instances with the OpSkills agent show up as those hosts, with
their AWS tags added; the others are reached over SSH if the source has SSH settings, or
listed.

Needs OpSkills 0.19.0 or later.

## Set it up

1. **Install the plugin:** in OpSkills, a server admin opens **Settings > Plugins** and
   installs **Amazon EC2**.
2. **Give it AWS access** with `ec2:DescribeInstances` (and `ec2:DescribeRegions` to list
   all regions). For example, this IAM policy:

   ```json
   {
     "Version": "2012-10-17",
     "Statement": [
       { "Effect": "Allow", "Action": ["ec2:DescribeInstances", "ec2:DescribeRegions"], "Resource": "*" }
     ]
   }
   ```

   Attach it to **the OpSkills server's own role** (an EC2 instance profile, an ECS task
   role, or an EKS service account) and leave the access key settings empty. Or create an
   IAM user with it, put its access key ID and secret in the OpSkills vault, and pick them
   in the source.
3. **Add a source:** **Hosts > Inventory sources > Add source**, type **Amazon EC2**.
   Choose the regions and, if you like, filters, then save. The first refresh runs right
   away.

To list instances in other accounts, give each account a role that trusts yours and has
the policy above, and set **Role to assume** (and **External ID** if its trust policy asks
for one). The plugin then needs `sts:AssumeRole` on that role.

## Settings

| Setting | Default | |
|---|---|---|
| Regions | `us-east-1` | Comma separated, or `all` for every region enabled in the account |
| Instance states | `running` | Comma separated, like `running, stopped`, or `all` for every state |
| EC2 filters | | `Name=Value1,Value2` pairs separated by `;`, like `tag:Environment=prod;instance-type=t3.*` ([filter names](https://docs.aws.amazon.com/AWSEC2/latest/APIReference/API_DescribeInstances.html)) |
| Connect to | `private_ip` | The address SSH uses: `private_ip`, `private_dns`, `public_ip` or `public_dns` |
| AWS tags that become OpSkills tags | | Tag keys like `Role`; a value `web,api` gives the tags `web` and `api` |
| Tags for every instance | `ec2` | |
| Access key ID, secret access key, session token | | Vault secrets; empty to use the server's own identity |
| Role to assume, external ID | | For other accounts |
| Endpoint | | Another EC2 and STS endpoint, for VPC endpoints or testing |
| HTTPS proxy | | Like `http://proxy.example:3128` |

Without access keys, the plugin uses the server's identity the way the AWS SDKs do:
`AWS_ACCESS_KEY_ID` and friends, then web identity (`AWS_WEB_IDENTITY_TOKEN_FILE`, EKS),
then container credentials (ECS and EKS Pod Identity), then the EC2 instance profile
(IMDSv2).

## What each instance becomes

| Host field | From |
|---|---|
| Name | The `Name` tag, or the instance ID. Two instances with the same name get their IDs added, like `web (i-0abc...)` |
| Hostname | The private DNS name (or private IP). An agent on the instance with that hostname, or with its short form like `ip-10-0-0-5`, is the same host |
| Tags | **Tags for every instance**, plus the values of the chosen AWS tags |
| Attributes | `ec2.instance_id`, `ec2.instance_type`, `ec2.state`, `ec2.region`, `ec2.az`, `ec2.vpc_id`, `ec2.subnet_id`, `ec2.image_id`, `ec2.private_ip`, `ec2.public_ip`, `ec2.private_dns`, `ec2.public_dns`, `ec2.platform`, `ec2.arch`; then every AWS tag, its key lowercased (`Environment` is `environment`, `aws:cloudformation:stack-name` is `aws.cloudformation.stack-name`), up to 50 attributes |
| SSH | The **Connect to** address, and the user and port from the AWS tags `opskills:ssh-user` and `opskills:ssh-port` |

So runbooks can target `environment:prod`, `ec2.region:eu-*` or a tag, and commands can
use `{{ host.attr.ec2.instance_id }}`.

The credential for SSH always comes from the source's SSH settings in OpSkills, never
from instance tags.

## When something fails

If any region fails (no permission, a network problem), the whole refresh fails with the
reason, and OpSkills keeps the hosts from the last good refresh; it doesn't drop that
region's instances. More than 5,000 instances in one source is an error too: narrow the
filters or split the regions over several sources.

## Not yet

Host keys from the instance console output (to pin SSH keys before the first
connection), and other clouds.
