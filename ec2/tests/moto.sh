#!/bin/bash
# Integration test against moto, an EC2 and STS emulator:
#   docker run -d -p 127.0.0.1:5055:5000 motoserver/moto
#   MOTO=http://127.0.0.1:5055 ec2/tests/moto.sh target/debug/opskills-ec2
set -euo pipefail
bin="${1:?usage: moto.sh <path to opskills-ec2>}"
moto="${MOTO:-http://127.0.0.1:5055}"
export AWS_ACCESS_KEY_ID=testing AWS_SECRET_ACCESS_KEY=testing AWS_DEFAULT_REGION=us-east-1
unset AWS_SESSION_TOKEN
aws() { command aws --endpoint-url "$moto" "$@"; }
ami=$(aws ec2 describe-images --query 'Images[0].ImageId' --output text)
aws ec2 run-instances --image-id "$ami" --count 2 --instance-type t3.micro \
  --tag-specifications 'ResourceType=instance,Tags=[{Key=Name,Value=web},{Key=Role,Value="web,api"},{Key=Environment,Value=prod},{Key=opskills:ssh-user,Value=ubuntu}]' >/dev/null
aws ec2 run-instances --image-id "$ami" --count 1 --instance-type t3.nano \
  --tag-specifications 'ResourceType=instance,Tags=[{Key=Name,Value=db-1},{Key=Environment,Value=stage}]' >/dev/null
aws ec2 run-instances --image-id "$ami" --count 1 --instance-type t3.nano \
  --tag-specifications 'ResourceType=instance,Tags=[{Key=Name,Value=other},{Key=Environment,Value=dev}]' >/dev/null
out=$(OPSKILLS_CONFIG_ENDPOINT="$moto" OPSKILLS_CONFIG_TAG_KEYS=Role OPSKILLS_CONFIG_FILTERS='tag:Environment=prod,stage' \
  OPSKILLS_CONFIG_ROLE_ARN=arn:aws:iam::123456789012:role/inventory "$bin")
python3 - "$out" <<'PY'
import json, sys
hosts = json.loads(sys.argv[1])["hosts"]
names = sorted(h["name"] for h in hosts)
assert len(hosts) == 3, names
assert names[0] == "db-1" and all(n.startswith("web (i-") for n in names[1:]), names
web = next(h for h in hosts if h["name"].startswith("web"))
assert web["tags"] == ["ec2", "web", "api"], web["tags"]
assert web["attributes"]["environment"] == "prod" and web["attributes"]["ec2.state"] == "running", web["attributes"]
assert web["ssh"]["user"] == "ubuntu" and web["ssh"]["address"] == web["attributes"]["ec2.private_ip"], web["ssh"]
print("moto: ok,", names)
PY
