#!/bin/bash
# The plugin with a real ansible-playbook and a stand-in for the OpSkills bridge
# (fake_bridge.py), which runs each host's commands in a folder of its own.
#
#   ansible/tests/local.sh <path to the opskills-ansible binary>
#
# Needs ansible-core and python3.
set -euo pipefail
bin=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
here=$(cd "$(dirname "$0")" && pwd)
t=$(mktemp -d)
port=$((20000 + RANDOM % 20000))
token=osb_test_token
python3 "$here/fake_bridge.py" "$port" "$token" "$t/hosts" &
bridge=$!
trap 'kill $bridge 2>/dev/null; rm -rf "$t"' EXIT
for _ in $(seq 1 50); do python3 -c "import socket; socket.create_connection(('127.0.0.1', $port), 1)" 2>/dev/null && break; sleep 0.1; done

# The plugin as OpSkills installs it: the program with the files beside it.
mkdir -p "$t/plugin" "$t/work"
cp -R "$here/../files/." "$t/plugin/"
fails=0
ok() { echo "  ok   $1"; }
bad() { echo "  FAIL $1"; fails=$((fails + 1)); }
check() { if eval "$2"; then ok "$1"; else bad "$1"; fi; }

host() { printf '{"id": "id-%s", "name": "%s", "kind": "agent", "tags": [%s], "attributes": {"env": "%s"}}' "$1" "$1" "$2" "$3"; }
web1=$(host web1 '"web", "eu-west"' prod); web2=$(host web2 '"web"' prod); db1=$(host db1 '"db"' staging)
down='{"id": "id-down", "name": "down1", "kind": "agent", "tags": ["web"], "attributes": {}}'

# step <kind> <hosts json list> <reach json list or ""> [NAME=value settings...]: runs
# the step, leaves its output in $t/out and its exit code in $code.
step() {
  local kind=$1 hosts=$2 reach=$3; shift 3
  local doc="{\"format\": 1, \"hosts\": [$hosts]${reach:+, \"reach\": [$reach]}, \"settings\": {}}"
  local settings=()
  for s in "$@"; do settings+=("OPSKILLS_CONFIG_$s"); done
  code=0
  (cd "$t/work" && printf '%s' "$doc" | env -i PATH="$PATH" HOME="$t/work" LANG=C.UTF-8 OPSKILLS_PLUGIN_DIR="$t/plugin" OPSKILLS_BRIDGE_URL="http://127.0.0.1:$port" OPSKILLS_BRIDGE_TOKEN="$token" \
    ANSIBLE_PYTHON_INTERPRETER="$(command -v python3)" "${settings[@]}" "$bin" step "$kind") > "$t/out" 2>&1 || code=$?
}

echo "A playbook on three hosts"
play='- hosts: all
  gather_facts: false
  tasks:
    - name: Write a file
      ansible.builtin.copy:
        dest: "~/hello.txt"
        content: "{{ inventory_hostname }} in {{ env }}, {{ greeting }}, groups {{ group_names | sort | join(\",\") }}\n"
- hosts: web
  gather_facts: false
  tasks:
    - name: Only web
      ansible.builtin.command: touch web-only
      args: {chdir: "~"}
'
step inline "$web1, $web2, $db1" "" "PLAYBOOK_TEXT=$play" 'EXTRA_VARS=greeting: hi there'
check "it ends well" "[ $code = 0 ]"
check "each host got its own file, with its attribute, the extra variable and its tags as groups" "[ \"\$(cat $t/hosts/web1/hello.txt)\" = 'web1 in prod, hi there, groups eu_west,web' ] && [ \"\$(cat $t/hosts/db1/hello.txt)\" = 'db1 in staging, hi there, groups db' ]"
check "a tag is a group" "[ -f $t/hosts/web1/web-only ] && [ -f $t/hosts/web2/web-only ] && [ ! -f $t/hosts/db1/web-only ]"
check "it tells OpSkills how each host fared" "[ \"\$(grep -c '^::host id-.* ok\$' $t/out)\" = 3 ]"
check "the step's settings stay out of Ansible's environment" "! grep -q OPSKILLS_CONFIG $t/hosts/calls.log"

echo "One host fails, one can't be reached"
play='- hosts: all
  gather_facts: false
  tasks:
    - name: Fails on db1
      ansible.builtin.command: test "{{ inventory_hostname }}" != db1
      changed_when: false
'
step inline "$web1, $db1, $down" "" "PLAYBOOK_TEXT=$play"
check "ansible-playbook's exit code is the step's" "[ $code != 0 ]"
check "each host has its own result" "grep -q '^::host id-web1 ok\$' $t/out && grep -q '^::host id-db1 failed 1 task failed on db1.\$' $t/out && grep -q '^::host id-down failed down1 could not be reached.\$' $t/out"
check "OpSkills' reason is in the output" "grep -q \"down1 didn't take the call\" $t/out"

echo "The step's hosts are the limit; the rest of what it can reach is there to delegate to"
rm -rf "$t/hosts"
play='- hosts: all
  gather_facts: false
  tasks:
    - name: Mark
      ansible.builtin.command: touch marked
      args: {chdir: "~"}
    - name: Tell the db host
      ansible.builtin.command: touch told-by-{{ inventory_hostname }}
      args: {chdir: "~"}
      delegate_to: db1
'
step inline "$web1" "$web1, $web2, $db1" "PLAYBOOK_TEXT=$play"
check "it ends well" "[ $code = 0 ]"
check "the play ran on the step's host only" "[ -f $t/hosts/web1/marked ] && [ ! -e $t/hosts/web2 ] && [ ! -f $t/hosts/db1/marked ]"
check "and delegated to a host it can reach" "[ -f $t/hosts/db1/told-by-web1 ]"
check "only the step's host is reported" "[ \"\$(grep -c '^::host ' $t/out)\" = 1 ]"

echo "A module, a playbook file in a project, check mode"
step module "$web1, $db1" "" MODULE=ansible.builtin.copy 'ARGS=dest=~/from-module content=x'
check "the module ran on both" "[ $code = 0 ] && [ -f $t/hosts/web1/from-module ] && [ -f $t/hosts/db1/from-module ]"
mkdir -p "$t/project/roles/hello/tasks"
printf -- '- hosts: all\n  gather_facts: false\n  roles: [hello]\n' > "$t/project/site.yml"
printf -- '- ansible.builtin.command: touch from-role\n  args: {chdir: "~"}\n' > "$t/project/roles/hello/tasks/main.yml"
step playbook "$web2" "" PLAYBOOK=site.yml "PROJECT_DIR=$t/project"
check "a playbook in a project finds its role" "[ $code = 0 ] && [ -f $t/hosts/web2/from-role ]"
step playbook "$web1" "" PLAYBOOK=site.yml "PROJECT_DIR=$t/project" CHECK=true
check "check mode changes nothing" "[ $code = 0 ] && [ ! -f $t/hosts/web1/from-role ]"

echo "What the step refuses or fails on"
step inline "$db1" "" 'PLAYBOOK_TEXT=- hosts: web
  gather_facts: false
  tasks:
    - ansible.builtin.ping:
'
check "a playbook that matches none of its hosts fails" "[ $code = 3 ] && grep -q 'No play ran on any of this step' $t/out"
step module "$web1" "" MODULE=ansible.builtin.ping 'EXTRA_ARGS=--limit web2'
check "--limit in the extra arguments" "[ $code = 1 ] && grep -q \"can't have --limit\" $t/out"
step playbook "$web1" "" PLAYBOOK=/nowhere/site.yml
check "a playbook that isn't there" "[ $code = 1 ] && grep -q 'There is no playbook /nowhere/site.yml' $t/out"
step inline "$web1" "" 'PLAYBOOK_TEXT=- hosts: all' 'EXTRA_VARS=- a list'
check "extra variables that aren't names and values" "[ $code = 1 ] && grep -q 'extra variables must be YAML or JSON' $t/out"
check "nothing of the step is left in its folder" "[ -z \"\$(ls -A $t/work | grep opskills-ansible || true)\" ]"

echo "A file both ways"
head -c 2000000 /dev/urandom > "$t/big"
play="- hosts: all
  gather_facts: false
  tasks:
    - ansible.builtin.copy: {src: $t/big, dest: '~/big'}
    - ansible.builtin.fetch: {src: '~/big', dest: $t/fetched, flat: true}
"
step inline "$web1" "" "PLAYBOOK_TEXT=$play"
check "2 MB arrives and comes back the same" "[ $code = 0 ] && cmp -s $t/big $t/hosts/web1/big && cmp -s $t/big $t/fetched"

echo "An inventory source"
printf '[web]\nweb[1:2].example.com ansible_user=deploy env=prod\n[db]\ndb1 ansible_host=10.0.0.7 ansible_port=2222 db_password=secret\n[prod:children]\nweb\ndb\n' > "$t/hosts.ini"
for reader in builtin ansible; do
  out=$(env -i PATH="$PATH" HOME="$t/work" OPSKILLS_CONFIG_PATH="$t/hosts.ini" OPSKILLS_CONFIG_READER=$reader "$bin" inventory)
  check "read with $reader: hosts, groups as tags, SSH address, user and port, no secrets" "printf '%s' '$out' | python3 -c '
import json, sys
hosts = {h[\"name\"]: h for h in json.load(sys.stdin)[\"hosts\"]}
assert sorted(hosts) == [\"db1\", \"web1.example.com\", \"web2.example.com\"], sorted(hosts)
db = hosts[\"db1\"]
assert (db[\"hostname\"], db[\"tags\"], db[\"ssh\"], db[\"attributes\"]) == (\"10.0.0.7\", [\"db\", \"prod\"], {\"port\": 2222}, {}), db
web = hosts[\"web1.example.com\"]
assert (web[\"tags\"], web[\"ssh\"], web[\"attributes\"]) == ([\"prod\", \"web\"], {\"user\": \"deploy\"}, {\"env\": \"prod\"}), web
'"
done

echo
if [ "$fails" = 0 ]; then
  echo "all checks passed"
else
  echo "$fails checks failed"
  echo "--- last output:"
  cat "$t/out"
  exit 1
fi
