#!/bin/bash
# The plugin against a stand-in for Google (fake.py): signing in three ways, listing
# instances over several pages and projects, the filters, and what it says when Google
# refuses. The service account's key is made here, for this run only.
#
#   cargo build -p opskills-gcp
#   gcp/tests/local.sh target/debug/opskills-gcp
#
# Needs python3 and openssl.
set -euo pipefail
bin=$(cd "$(dirname "${1:?usage: local.sh <path to opskills-gcp>}")" && pwd)/$(basename "$1")
here=$(cd "$(dirname "$0")" && pwd)
port=${PORT:-18085}
work=$(mktemp -d)
fake=""
cleanup() {
  if [ -n "$fake" ]; then
    kill "$fake" 2> /dev/null || true
    wait "$fake" 2> /dev/null || true
  fi
  rm -rf "${work:?}"
}
trap cleanup EXIT

openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 -out "$work/key.pem" 2> /dev/null
openssl pkey -in "$work/key.pem" -pubout -out "$work/pub.pem"
openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 -out "$work/other.pem" 2> /dev/null
python3 "$here/fake.py" "$port" "$work/pub.pem" "$work/requests.log" &
fake=$!
base="http://127.0.0.1:$port"
for _ in $(seq 1 50); do
  curl -fs -o /dev/null "$base/computeMetadata/v1/project/project-id" -H 'Metadata-Flavor: Google' && break
  sleep 0.1
done

# A service account's key file, as Google gives it, with the stand-in as its sign-in.
key_file() { # key_file <private key .pem>
  python3 - "$1" "$base" << 'PY'
import json, sys
print(json.dumps({"type": "service_account", "project_id": "acme-prod", "client_email": "opskills@acme-prod.iam.gserviceaccount.com",
                  "private_key": open(sys.argv[1]).read(), "token_uri": sys.argv[2] + "/token"}))
PY
}
key=$(key_file "$work/key.pem")
wrong_key=$(key_file "$work/other.pem")

# Two home folders: one with nothing in it, one where a person has signed in.
mkdir -p "$work/empty-home" "$work/signed-in-home/.config/gcloud"
printf '{"type": "authorized_user", "client_id": "client-1", "client_secret": "client-secret-1", "refresh_token": "refresh-1", "token_uri": "%s/token", "quota_project_id": "acme-stage"}\n' "$base" > "$work/adc.json"
cp "$work/adc.json" "$work/signed-in-home/.config/gcloud/application_default_credentials.json"
home="$work/empty-home"

checks=0
out=""
code=0
# run KEY=VALUE ...: the settings become OPSKILLS_CONFIG_KEY; RAW:NAME=VALUE is a plain variable.
run() {
  local env=("OPSKILLS_CONFIG_ENDPOINT=$base")
  for pair in "$@"; do
    case "$pair" in RAW:*) env+=("${pair#RAW:}") ;; *) env+=("OPSKILLS_CONFIG_$pair") ;; esac
  done
  : > "$work/requests.log"
  code=0
  out=$(env -i PATH="$PATH" HOME="$home" "${env[@]}" "$bin" 2>&1) || code=$?
}
fail() {
  echo "FAIL: $1"
  echo "--- exit $code, output:"
  echo "$out"
  echo "--- requests:"
  cat "$work/requests.log"
  exit 1
}
ok() {
  [ "$code" = 0 ] || fail "$1: expected success"
  checks=$((checks + 1))
}
fails() {
  [ "$code" != 0 ] || fail "$1: expected a failure"
  checks=$((checks + 1))
}
has() {
  grep -qF -- "$1" <<< "$out" || fail "the output lacks: $1"
  checks=$((checks + 1))
}
hasnt() {
  ! grep -qF -- "$1" <<< "$out" || fail "the output has: $1"
  checks=$((checks + 1))
}
asked() {
  grep -qF -- "$1" "$work/requests.log" || fail "the plugin didn't ask for: $1"
  checks=$((checks + 1))
}
# names: the hosts' names, sorted, on one line.
names() { python3 -c 'import json,sys; print(" | ".join(sorted(h["name"] for h in json.load(sys.stdin)["hosts"])))' <<< "$out"; }
named() {
  [ "$(names)" = "$1" ] || fail "the hosts are: $(names); expected: $1"
  checks=$((checks + 1))
}

echo "a service account's key"
run "KEY=$key"
ok "the key's own project, running instances"
named "web-1 (europe-west1-b) | web-1 (us-east1-c) | web-2"
asked '"token": "token-of-the-service-account"'
asked '"page": "1"'
has '"tags":["gcp","http-server"]'
has '"ssh":{"address":"10.132.0.5","user":"deploy"}'
has '"gcp.zone":"europe-west1-b"'
hasnt "db-1"

run "KEY=$key" STATES=all ZONES=us-east1 LABEL_KEYS=role ADDRESS=internal_dns
ok "every state, one region, labels as tags"
named "db-1 | web-1"
has '"hostname":"db-1.acme.example"'
has '"tags":["gcp","db"]'
has '"address":"db-1.us-east1-c.c.acme-prod.internal"'
has '"gcp.status":"TERMINATED"'

run "KEY=$key" PROJECTS=acme-prod,acme-stage "FILTER=labels.env=prod AND name:web-*" EXTRA_TAGS= NETWORK_TAGS=false STATES=running,terminated
ok "two projects, a filter passed on, two states"
has "stage-1"
has "db-1"
asked '"filter": "labels.env=prod AND name:web-*"'
asked '"project": "acme-stage"'
has '"tags":[]'

echo "refusals"
run "KEY=$wrong_key"
fails "a key Google doesn't know"
has "Google didn't accept the service account opskills@acme-prod.iam.gserviceaccount.com: Invalid JWT Signature"
run "KEY=not a key file"
fails "a secret that isn't a key file"
has "isn't a Google credentials file"
run "KEY=$key" PROJECTS=acme-prod,acme-noapi
fails "a project where the API is off fails the whole list"
has "has not been used in project acme-noapi"
has "Compute Viewer"
hasnt "Enable it by visiting"
hasnt '"hosts"'
run "KEY=$key" PROJECTS=acme-nowhere
fails "a project that isn't there"
has "There is no project acme-nowhere"
run "KEY=$key" "PROJECTS=Acme Production"
fails "a project's name in place of its ID"
has "isn't a project ID"
run "KEY=$key" ENDPOINT=http://compute.acme.example
fails "an endpoint without https"
has "must start with https://"
run "KEY=$key" ADDRESS=ipv6
fails "an address kind it doesn't know"
has "isn't internal_ip, external_ip or internal_dns"

echo "the server's own identity"
run "RAW:GOOGLE_APPLICATION_CREDENTIALS=$work/adc.json"
ok "the file GOOGLE_APPLICATION_CREDENTIALS names"
named "stage-1"
asked '"token": "token-of-the-person"'
home="$work/signed-in-home"
run PROJECTS=acme-prod
ok "the file a person's sign-in leaves in the home folder"
asked '"token": "token-of-the-person"'
home="$work/empty-home"
run "RAW:GCE_METADATA_HOST=127.0.0.1:$port"
ok "the identity of the VM it runs on, and that VM's project"
named "stage-1"
asked '"token": "token-of-the-vm"'
run "RAW:GCE_METADATA_HOST=127.0.0.1:1"
fails "no identity anywhere"
has "No Google identity was found"
run "RAW:GOOGLE_APPLICATION_CREDENTIALS=$work/nope.json"
fails "a credentials file that isn't there"
has "can't be read"

echo "gcp: ok, $checks checks"
