#!/bin/bash
# Try the templates on the OpSkills server they say they need (min_opskills in
# templates.toml), started here in a container and removed afterwards: every template
# through the server's own reader, and the ones that need nothing special run on the
# server itself. Needs Docker and python3. More hosts: see rig.sh.
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(sed -n 's/^min_opskills = "\(.*\)"/\1/p' templates.toml)
image="${OPSKILLS_IMAGE:-opskills/opskills:$version}"
name=opskills-templates-test
port="${PORT:-18700}"
docker rm -f "$name" > /dev/null 2>&1 || true
docker run -d --name "$name" -p "127.0.0.1:$port:8080" "$image" > /dev/null
trap 'docker rm -f "$name" > /dev/null 2>&1 || true' EXIT
password=""
for _ in $(seq 1 60); do
  password=$(docker logs "$name" 2>&1 | sed -n 's/.*Admin password: \([^" ]*\).*/\1/p' | head -1)
  if [ -n "$password" ] && wget -q -O /dev/null "http://127.0.0.1:$port/healthz" 2> /dev/null; then break; fi
  if [ -n "$password" ] && curl -fsS -o /dev/null "http://127.0.0.1:$port/healthz" 2> /dev/null; then break; fi
  sleep 1
done
[ -n "$password" ] || { echo "The server didn't start:"; docker logs "$name" 2>&1 | tail -20; exit 1; }
echo "OpSkills $image is up."
# The server's own host is Alpine, runs steps as its own user, and has no openssl, aws,
# Ansible, Docker or kubectl.
python3 tests/run.py --url "http://127.0.0.1:$port" --password "$password" \
  --local notroot,noopenssl,noaws,noansible,nodocker,nokubectl,apk \
  --var server_host=127.0.0.1 --var server_port=8080 "$@"
