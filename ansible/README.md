# Ansible

Run Ansible playbooks and modules as steps of an OpSkills runbook, on the hosts the
runbook targets. Ansible reaches the hosts **through OpSkills**: through the agent on
enrolled hosts, and over SSH for the hosts OpSkills reaches that way, with the keys it has
pinned. Ansible needs no login of its own on any host, and no SSH key leaves the vault.

The plugin also lists the hosts of an Ansible inventory as OpSkills hosts.

Needs OpSkills 0.32.0 or later, and agents of 0.32.0 or later on the hosts. Running
Ansible on a host instead of the server needs OpSkills and that host's agent at 0.33.0.

## Set it up

1. **Install Ansible where it will run.** That is the OpSkills server, where the plugin
   runs `ansible-playbook` as the user OpSkills runs as; or, from OpSkills 0.33.0, a
   host with the agent that you pick in the step (see
   [Running Ansible on another host](#running-ansible-on-another-host)), and then the
   server needs no Ansible at all. ansible-core 2.17 or later is tested.

   - **Packages (.deb):** `apt install ansible-core` on Debian and Ubuntu, or
     `dnf install ansible-core`. For a newer Ansible, install it in a folder of its own
     (`python3 -m venv /opt/ansible && /opt/ansible/bin/pip install ansible-core`) and
     set the step's **Ansible's folder** to `/opt/ansible/bin`.
   - **The container image:** it has no Python. Build your own on top of it:

     ```dockerfile
     FROM opskills/opskills:latest
     USER root
     RUN apk add --no-cache ansible-core
     USER 65532:65532
     ```

     Mount your playbooks into it, for example at `/srv/ansible`.

2. **Install the plugin:** in OpSkills, a server admin opens **Settings > Plugins** and
   installs **Ansible**.
3. **Python on the hosts.** Most Ansible modules need Python 3 on the host they run on,
   as always with Ansible.
4. **Add a step:** in a runbook, pick **Ansible** as the step's type and one of its
   steps.

## The steps

| Step | What it runs |
|---|---|
| **Run a playbook** | A playbook file on the OpSkills server, like `/srv/ansible/site.yml`. With a **project folder**, the path is inside it and Ansible runs there, so the project's `ansible.cfg`, `roles/` and the `group_vars/` next to the playbook apply |
| **Run an inline playbook** | A playbook written in the step |
| **Run a module** | One module on every host of the step, like `ansible.builtin.service` with `name=nginx state=restarted` |

Each is one run of `ansible-playbook` for **the hosts that go together**: all of the
run's hosts when the runbook's rollout is "all at once", each batch when it runs in
batches, one host at a time otherwise. So a runbook's canary, batches and pauses work
for playbooks too.

### Which hosts Ansible sees

- **`hosts: all` is the hosts the step runs for.** The plays never run on another host:
  the runbook's targets choose the hosts, not the playbook. `--limit`, `--inventory` and
  `--connection` in the extra arguments are refused.
- **A tag is a group.** A host tagged `web` and `eu-west` is in the groups `web` and
  `eu_west` (a character Ansible doesn't take in a group name becomes `_`), so
  `hosts: web` and `group_vars/web.yml` work.
- **Attributes are variables.** A host's attribute `env` is the variable `env`. An
  attribute named like one of Ansible's own settings is that setting: set
  `ansible_python_interpreter` as an attribute to choose a host's Python.
- **Every host of the workspace, to delegate to.** Turn on **Reach every host of the
  workspace** in the step, and the inventory holds all of the workspace's hosts. The
  plays still run only on the step's hosts, but a task can `delegate_to` another host,
  like a load balancer.
- A host's name in the inventory is its OpSkills name; a character Ansible doesn't take
  in a host name becomes `-`. `opskills_host_name`, `opskills_host_id` and
  `opskills_host_kind` (`agent`, `ssh` or `server`) are variables of every host.

### How each host is reached

| Host | Tasks run as |
|---|---|
| Enrolled, with the agent | root |
| Reached over SSH | the SSH user, or root when the host's inventory source says to use sudo |
| The OpSkills server itself | the user OpSkills runs as |

**Become** changes the user from there, with `sudo`, `su` or `doas` on the host. Through
an agent, tasks already run as root, so most playbooks need no become.

### Results

- **Each host has its own result.** A task that fails on one host fails that host's
  step; the others succeed, and **Retry** runs the playbook again on the failed hosts
  only. The output is under the first host of the group.
- **A playbook that matches none of its hosts fails.** If no play's `hosts:` matches any
  host of the step, the step fails and says so, instead of ending well having done
  nothing.
- The step's timeout, retries and cancel work as for any step: a cancel stops
  `ansible-playbook` and the commands it started on the hosts.

### Settings

| Setting | |
|---|---|
| **Playbook** | The file, or the playbook's text for an inline playbook |
| **Module**, **Arguments** | For the module step. Arguments are `name=value` words, or a JSON object |
| **Project folder** | A folder on the OpSkills server to run in |
| **Extra variables** | YAML or JSON. They can use the runbook's inputs and secrets: `version: "{{ inputs.version }}"` |
| **Tags**, **Skip tags** | Run only, or leave out, the plays and tasks with these tags |
| **Check mode**, **Show differences** | `--check` and `--diff` |
| **Become another user**, **Become user**, **Become method**, **Become password** | The password is one of the runbook's secrets |
| **Ansible Vault password** | One of the runbook's secrets, for files and values encrypted with Ansible Vault |
| **Hosts at once** | Ansible's forks; 5 when left empty |
| **Verbosity** | 0 to 4, like `-v` to `-vvvv` |
| **Command timeout** | Seconds one command on a host may take; 600 when left empty |
| **Extra arguments** | More arguments for `ansible-playbook`, like `--start-at-task 'Restart nginx'` |
| **Ansible config file** | An `ansible.cfg` to use instead of the project folder's |
| **Ansible's folder** | Where `ansible-playbook` is, when it isn't on the server's PATH |

Server variables that start with `ANSIBLE_` reach Ansible, so a setting like
`ANSIBLE_STDOUT_CALLBACK=yaml` in the OpSkills server's environment applies to every
step.

### Good to know

- **Speed.** Each task is a call through the OpSkills server instead of a command on an
  open SSH connection. A playbook that gathers facts and runs 20 tasks on one host took
  about 5 seconds through OpSkills and 3 to 4 seconds with Ansible's own SSH, on the
  same machines.
- **Files.** A file a task copies to a host or fetches from one can be up to 32 MB. For
  larger ones, have the host download the file (`ansible.builtin.get_url`).
- **Secrets.** A secret used in the step's settings is hidden in the run's output, like
  any of the runbook's secrets. `no_log: true` in a task works as usual.
- **Collections and roles** installed for the user OpSkills runs as
  (`ansible-galaxy collection install ...`) are found, as are those in a project folder.

## Running Ansible on another host

From OpSkills 0.33.0, a step's **Run the plugin on** picks where `ansible-playbook`
runs: the OpSkills server, or one of the workspace's hosts with the agent. Use it when
you'd rather not install Ansible on the OpSkills server (the container image has no
Python), or when your playbooks and their project already live on a host.

- **That host needs** Ansible and an agent of 0.33.0 or later, and it must be the same
  kind of machine as the OpSkills server (both amd64, or both arm64), because OpSkills
  sends it the plugin it has installed. The first run sends the plugin; later runs find
  it there, under `~/.opskills/plugins` of the agent's user.
- **Paths are that host's.** The playbook, the project folder, the config file and
  Ansible's folder are looked for on that host. Ansible runs there as root, like any
  step the agent runs.
- **The hosts are still reached through OpSkills.** The host that runs Ansible needs no
  SSH key and no way to the other hosts: each task goes to the OpSkills server, at the
  address the host's agent uses, and from there to the hosts as always.
- **It need not be one of the run's hosts.** The runbook's targets say which hosts the
  playbook is for; this says only where Ansible itself runs.

## The inventory source

**Hosts > Inventory sources > Add source > Ansible inventory** lists the hosts of an
inventory file or folder on the OpSkills server, and refreshes them on the source's
interval.

| In the inventory | In OpSkills |
|---|---|
| A host | A host, by its inventory name |
| Its groups, also through groups of groups | Tags |
| Its variables, with its groups' | Attributes, when they are plain values |
| `ansible_host`, `ansible_user`, `ansible_port` | The address, user and port for SSH |

Variables that say how Ansible connects, and any whose name has `pass`, `secret`,
`token`, `vault`, `private_key`, `credential` or `api_key` in it, don't become
attributes.

Give the source **SSH settings** (a user and a key from the vault) and OpSkills reaches
the listed hosts over SSH; a host that also has the agent is reached through the agent.

**Read it with:** `auto` uses `ansible-inventory` when Ansible is installed on the
server, which reads everything Ansible reads, dynamic inventories and inventory folders
with `group_vars` included. Without Ansible, the plugin reads one plain file itself: the
INI layout or the YAML layout (a file ending in `.yml`, `.yaml` or `.json`), with host
ranges like `web[01:20]`, group variables and groups of groups.

## Trying it

`tests/local.sh` runs the plugin with a real `ansible-playbook` against a stand-in for
OpSkills (`tests/fake_bridge.py`), which runs each host's commands in a folder of its
own:

```bash
cargo build -p opskills-ansible
ansible/tests/local.sh target/debug/opskills-ansible
```
