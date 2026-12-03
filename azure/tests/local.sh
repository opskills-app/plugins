#!/bin/bash
# The plugin against a stand-in for Azure (fake.py): signing in as an app registration
# and with the server's own identity in its forms, listing machines over several
# pages and subscriptions, the filters, and what it says when Azure refuses.
#
#   cargo build -p opskills-azure
#   azure/tests/local.sh target/debug/opskills-azure
#
# Needs python3.
set -euo pipefail
bin=$(cd "$(dirname "${1:?usage: local.sh <path to opskills-azure>}")" && pwd)/$(basename "$1")
here=$(cd "$(dirname "$0")" && pwd)
port=${PORT:-18086}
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

python3 "$here/fake.py" "$port" "$work/requests.log" &
fake=$!
base="http://127.0.0.1:$port"
for _ in $(seq 1 50); do
  curl -s -o /dev/null "$base/subscriptions" && break
  sleep 0.1
done
printf 'federated-token-1\n' > "$work/federated"
stage=22222222-2222-4222-8222-222222222222
app=(TENANT=tenant-1 CLIENT_ID=client-1 CLIENT_SECRET=secret-1)
other=(TENANT=tenant-1 CLIENT_ID=client-2 CLIENT_SECRET=secret-2)

checks=0
out=""
code=0
# run KEY=VALUE ...: the settings become OPSKILLS_CONFIG_KEY; RAW:NAME=VALUE is a plain
# variable. No identity service is in reach unless a run names one.
run() {
  local env=("OPSKILLS_CONFIG_ENDPOINT=$base" "OPSKILLS_CONFIG_SIGN_IN_ENDPOINT=$base" "AZURE_POD_IDENTITY_AUTHORITY_HOST=http://127.0.0.1:1")
  for pair in "$@"; do
    case "$pair" in RAW:*) env+=("${pair#RAW:}") ;; *) env+=("OPSKILLS_CONFIG_$pair") ;; esac
  done
  : > "$work/requests.log"
  code=0
  out=$(env -i PATH="$PATH" HOME="$work" "${env[@]}" "$bin" 2>&1) || code=$?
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
didnt_ask() {
  ! grep -qF -- "$1" "$work/requests.log" || fail "the plugin asked for: $1"
  checks=$((checks + 1))
}
# names: the hosts' names, sorted, on one line.
names() { python3 -c 'import json,sys; print(" | ".join(sorted(h["name"] for h in json.load(sys.stdin)["hosts"])))' <<< "$out"; }
named() {
  [ "$(names)" = "$1" ] || fail "the hosts are: $(names); expected: $1"
  checks=$((checks + 1))
}

echo "an app registration's client secret"
run "${app[@]}"
ok "every subscription in use, running machines"
named "stage-1 | web-1 (Shop) | web-1 (shop-us) | web-2 | win-1"
asked '"token": "token-of-the-app"'
asked '"page": 1'
asked '"status_only": "true"'
asked '"busy": true'
didnt_ask "33333333-3333"
has '"ssh":{"address":"10.1.0.4","user":"deploy"}'
has '"azure.subscription":"Acme production"'
has '"azure.resource_group":"shop-us"'
has '"azure.os_type":"Windows"'
has '"azure.resource_group":"Shop"'
hasnt "SHOP"
has '"azure.zone":"1"'
has '"azure.virtual_network":"Shop-net"'
has '"azure.public_dns":"acme-web-1.westeurope.cloudapp.azure.com"'
has '"tags":["azure"]'
hasnt "db-1"
hasnt "old-1"

run "${app[@]}" STATES=all "SUBSCRIPTIONS=acme PRODUCTION" "LOCATIONS=West Europe" TAG_KEYS=role ADDRESS=public_dns
ok "every state, one subscription by name, one location, Azure tags as tags"
named "db-1 | web-1 | web-2 | win-1"
has '"hostname":"db-1-primary"'
has '"tags":["azure","db"]'
has '"tags":["azure","web","api"]'
has '"address":"acme-web-1.westeurope.cloudapp.azure.com"'
has '"azure.power_state":"deallocated"'
didnt_ask "$stage"

run "${app[@]}" "SUBSCRIPTIONS=$stage, Old" EXTRA_TAGS=
ok "a subscription by its ID, and a switched-off one when it is named"
named "old-1 | stage-1"
has '"tags":[]'
has '"azure.resource_group":"ATTIC"'

run "${app[@]}" RESOURCE_GROUPS=SHOP,data "TAGS=env=prod, role" STATES=running,deallocated ADDRESS=public_ip
ok "resource groups, Azure tags a machine must have, two states"
named "db-1 | web-1 | web-2"
has '"address":"203.0.113.20"'

run TENANT=acme.onmicrosoft.com CLIENT_ID=client-1 CLIENT_SECRET=secret-1 SUBSCRIPTIONS=Old
ok "a tenant by its domain"
named "old-1"

echo "refusals"
run TENANT=tenant-1 CLIENT_ID=client-1 CLIENT_SECRET=wrong
fails "a wrong client secret"
has "Microsoft didn't accept the app client-1: AADSTS7000215: Invalid client secret provided."
hasnt "Trace ID"
run TENANT=tenant-9 CLIENT_ID=client-1 CLIENT_SECRET=secret-1
fails "a tenant that isn't there"
has "AADSTS90002: Tenant 'tenant-9' not found."
run TENANT=tenant-1 CLIENT_ID=client-1
fails "a sign-in without its secret"
has "needs all three"
run "${other[@]}"
fails "a subscription the account may not read fails the whole list"
has "The subscription Acme denied: The client 'client-2'"
has "needs the role Reader"
hasnt '"hosts"'
run "${other[@]}" "SUBSCRIPTIONS=Acme odd"
fails "a next page at another address"
has "points to another address"
run "${other[@]}" "SUBSCRIPTIONS=Acme production"
ok "the same account, a subscription it may read"
has "web-2"
run "${app[@]}" "SUBSCRIPTIONS=Acme nowhere"
fails "a subscription that isn't there"
has 'There is no subscription "Acme nowhere"'
has "It sees: Acme production, Acme staging, Old."
run "${app[@]}" ENDPOINT=http://management.acme.example
fails "an endpoint without https"
has "must start with https://"
run "${app[@]}" ADDRESS=ipv6
fails "an address kind it doesn't know"
has "isn't private_ip, public_ip or public_dns"
run "${app[@]}" CLOUD=mars
fails "a cloud it doesn't know"
has "isn't public, usgovernment or china"

echo "the server's own identity"
run RAW:AZURE_TENANT_ID=tenant-1 RAW:AZURE_CLIENT_ID=client-1 RAW:AZURE_CLIENT_SECRET=secret-1 SUBSCRIPTIONS=Old
ok "an app registration in the server's environment"
asked '"token": "token-of-the-app"'
run RAW:AZURE_TENANT_ID=tenant-1 RAW:AZURE_CLIENT_ID=client-1 "RAW:AZURE_FEDERATED_TOKEN_FILE=$work/federated" "RAW:AZURE_AUTHORITY_HOST=$base/" SUBSCRIPTIONS=Old
ok "an AKS pod with workload identity"
asked '"token": "token-of-the-pod"'
run RAW:AZURE_TENANT_ID=tenant-1 RAW:AZURE_CLIENT_ID=client-1 "RAW:AZURE_FEDERATED_TOKEN_FILE=$work/nope" SUBSCRIPTIONS=Old
fails "a token file that isn't there"
has "can't be read"
run "RAW:AZURE_POD_IDENTITY_AUTHORITY_HOST=$base"
ok "the managed identity of the VM it runs on"
named "stage-1"
asked '"token": "token-of-the-vm"'
run "RAW:AZURE_POD_IDENTITY_AUTHORITY_HOST=$base" CLIENT_ID=identity-1
ok "a user-assigned managed identity, by its client ID"
asked '"token": "token-of-the-identity"'
run "RAW:AZURE_POD_IDENTITY_AUTHORITY_HOST=$base" CLIENT_ID=identity-9
fails "a managed identity the machine doesn't have"
has "Azure gave no token for the managed identity identity-9: Identity not found."
run "RAW:IDENTITY_ENDPOINT=$base/msi/token" RAW:IDENTITY_HEADER=header-1
ok "the managed identity of a container app or app service"
asked '"token": "token-of-the-app-service"'
run
fails "no identity anywhere"
has "No Azure identity was found"

echo "azure: ok, $checks checks"
