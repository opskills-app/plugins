#!/bin/bash
# The plugin against a stand-in for Jira (fake.py), Cloud and Data Center: the
# connection's check, every step and notification, Jira's error answers, paging and
# retries. The checks are in local.py.
#
#   cargo build -p opskills-jira
#   jira/tests/local.sh target/debug/opskills-jira
#
# Needs python3.
set -euo pipefail
bin=$(cd "$(dirname "${1:?usage: local.sh <path to opskills-jira>}")" && pwd)/$(basename "$1")
here=$(cd "$(dirname "$0")" && pwd)
port=${PORT:-18087}
fake=""
cleanup() {
  if [ -n "$fake" ]; then
    kill "$fake" 2> /dev/null || true
    wait "$fake" 2> /dev/null || true
  fi
}
trap cleanup EXIT

python3 -I "$here/fake.py" "$port" &
fake=$!
for _ in $(seq 1 50); do
  curl -s -o /dev/null "http://127.0.0.1:$port/_state" && break
  sleep 0.1
done
PORT=$port python3 -I "$here/local.py" "$bin"
