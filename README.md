# OpSkills plugins

Official plugins and runbook templates for [OpSkills](https://opskills.app), the
self-hosted runbook automation app. Each plugin is a small program that OpSkills runs on
its server, in its own folder here. Plugins and templates are licensed **Apache-2.0**
(the OpSkills core is AGPL-3.0-only).

| Plugin | Type | What it does |
|---|---|---|
| [`ansible`](ansible/) | Steps, inventory | Runs Ansible playbooks and modules on a runbook's hosts, through OpSkills' agents and SSH hosts; lists an Ansible inventory's hosts |
| [`azure`](azure/) | Inventory | Lists Azure virtual machines as hosts, with machine facts and Azure tags as attributes |
| [`ec2`](ec2/) | Inventory | Lists Amazon EC2 instances as hosts, with instance facts and AWS tags as attributes |
| [`gcp`](gcp/) | Inventory | Lists Google Compute Engine instances as hosts, with instance facts and labels as attributes |
| [`jira`](jira/) | Steps, notifications | Creates, comments on, moves, updates, reads and searches Jira issues from runbooks; comments on, opens or closes an issue when a run fails or succeeds. Jira Cloud and Data Center |
| [`kubernetes`](kubernetes/) | Steps, inventory | Applies manifests, rolls out, runs jobs and commands in pods and drains nodes, talking to the cluster's API itself; lists a cluster's nodes as hosts |

## Runbook templates

The [`templates`](templates/) folder holds runbooks for everyday jobs: files, Linux
hosts, network checks, certificates, Java keystores, Amazon S3, Puppet, Ansible, Docker,
and Kubernetes with kubectl and Helm.
OpSkills (0.39.0 or later) offers them under **Runbooks > Templates**, from the same
signed catalog as the plugins. Each one is a plain runbook file; its
[README](templates/README.md) says what a template may hold and how each is tried on
real hosts.

## Installing a plugin

In OpSkills (0.19.0 or later), a server admin opens **Settings > Plugins** and selects
**Install**. OpSkills downloads the plugin for its architecture from this repository's
releases, checks it against the signed catalog, and installs it in its data folder, where
it survives upgrades. Workspace Admins can then add an inventory source of that type, and
Editors can use the plugin's steps in runbooks (0.32.0 or later).

Servers without internet access can upload a plugin file on the same screen, or put an
unpacked plugin in the folder set as `plugins.dir` in the server's config.

Every release has checksums and a build provenance attestation:

```bash
gh attestation verify opskills-plugin-ec2-0.1.0-linux-amd64.tar.gz --repo opskills-app/plugins
```

## How plugins work

A plugin is a folder with a manifest, `opskills-plugin.toml`, and an executable.

```toml
name = "acme"                  # lowercase letters, digits and dashes
title = "Acme inventory"
version = "0.1.0"
type = "inventory"
description = "Lists Acme servers as hosts."
executable = "opskills-acme"   # in the same folder
min_opskills = "0.19.0"
license = "Apache-2.0"
env = ["ACME_*"]               # server environment variables it may receive

[[settings]]
key = "API_URL"                # passed as OPSKILLS_CONFIG_API_URL
label = "API URL"
type = "text"                  # text, number, boolean, choice, list or secret
required = true
help = "Where the Acme API is, like https://api.acme.example"

[[settings]]
key = "TOKEN"
label = "API token"
type = "secret"                # a vault secret; its value is passed, and hidden in errors
```

**Inventory plugins** are run on the source's interval with an empty environment except
`PATH`, `HOME`, `LANG`, `TMPDIR`, the server variables the manifest's `env` allows,
`OPSKILLS_WORKSPACE`, `OPSKILLS_SOURCE`, and one `OPSKILLS_CONFIG_<KEY>` per setting (a
list is comma separated). They print the hosts document on standard output and exit 0:

```json
{"hosts": [{"name": "web-1", "hostname": "web-1.internal", "tags": ["web"],
            "attributes": {"env": "prod"}, "ssh": {"address": "10.0.0.5", "user": "ops"}}]}
```

On failure they print the reason on standard error and exit non-zero; OpSkills keeps the
last good hosts and shows the error. They have 60 seconds and 4 MB of output. The
[OpSkills inventory guide](https://github.com/opskills-app/opskills/blob/main/docs/inventory.md)
has the document's limits.

### Several things in one plugin, and steps

From OpSkills 0.32.0 a plugin can list what it provides, each thing with its own
settings and the arguments its program gets for it. The `type` and `settings` at the top
are left out then:

```toml
name = "acme"
title = "Acme"
version = "0.2.0"
description = "Deploys with Acme and lists its servers."
executable = "opskills-acme"
min_opskills = "0.32.0"
license = "Apache-2.0"

[[provides]]
type = "step"                  # a runbook step
name = "deploy"                # what runbooks call it: plugin acme, step deploy
title = "Deploy a release"
args = ["deploy"]              # the program runs as: opskills-acme deploy
scope = "host"                 # host (the default): once for each host of the run
                               # group: once for the hosts that go together
                               # run: once for the whole run (OpSkills 0.43.0)
bridge = false                 # true: it runs commands on its hosts through OpSkills

[[provides.settings]]
key = "RELEASE"
label = "Release"
type = "text"                  # also block: text of many lines, like a script
required = true

[[provides]]
type = "inventory"
name = "servers"
title = "Acme servers"
args = ["servers"]
```

**A step's program** runs on the OpSkills server when a run reaches the step, in a folder
of the run, with `PATH`, `HOME` (that folder), `LANG`, the server variables the
manifest's `env` allows, the run's `OPSKILLS_RUN_ID`, `OPSKILLS_WORKSPACE`,
`OPSKILLS_RUNBOOK_ID`, `OPSKILLS_RUNBOOK_NAME`, `OPSKILLS_STARTED_BY`, `OPSKILLS_STEP`,
`OPSKILLS_STEP_ID`, `OPSKILLS_ATTEMPT`, one `OPSKILLS_INPUT_<NAME>` per input of the
runbook, `OPSKILLS_PLUGIN_DIR` (the plugin's own folder) and one `OPSKILLS_CONFIG_<KEY>`
per setting. A text setting can hold the runbook's `{{ ... }}` references, filled in
before the program runs; a secret setting names one of the runbook's secrets and gets
its value. The runbook's other secrets don't reach the program.

On standard input it gets a JSON document:

```json
{"format": 1,
 "run": {"id": "...", "workspace": "default", "runbook_id": "...", "runbook_name": "Deploy", "started_by": "maria"},
 "step": {"id": "deploy", "name": "Deploy", "number": 2, "attempt": 1, "plugin": "acme", "provides": "deploy"},
 "hosts": [{"id": "...", "name": "web-1", "kind": "agent", "tags": ["web"], "attributes": {"env": "prod"}}],
 "settings": {"RELEASE": "1.4.2"}}
```

`kind` is `agent`, `ssh` (then with `address`, `port` and `user`) or `server`. A step
with `scope = "host"` also has `OPSKILLS_HOST_ID` and `OPSKILLS_HOST_NAME`, and one host
in the document.

What the program prints is the step's output, and its exit code decides whether the step
succeeds. Two kinds of lines are for OpSkills and aren't shown:

- `::output name=value` hands a value to later steps, as in any step.
- `::host <host id> ok` and `::host <host id> failed <why>`, in a step with
  `scope = "group"`, say how single hosts fared. A host reported as failed fails with
  that reason, a host reported as ok succeeds, and the rest go by the exit code.

A step with `scope = "run"` runs once for the whole run, whatever the rollout, when every
host has got there: the steps before it are done on every host first, and the hosts go
on after it. It runs with every host of the run in the document, and the hosts take its
result and outputs. Like a group step's, its settings can't use values that differ from
host to host.

**A notification's program** (`type = "notification"`, OpSkills 0.42.0 or later) runs on
the server when a run starts, succeeds, fails, runs long or waits for approval, with the
settings as `OPSKILLS_CONFIG_<KEY>`, `OPSKILLS_EVENT` and the run's document on standard
input (its message, runbook, inputs, shared values, failed step, hosts and the end of
its output). A line `::notice <text>` says what it did, for the run's page. OpSkills
doesn't send a failed notification again.

**A connection** (`[connection]`, OpSkills 0.41.0 or later) holds what a plugin needs to
reach another service, like a site's address and a token, saved once per workspace. Its
settings reach the program like its own; their keys can't be the keys of anything the
plugin provides. `check` names the arguments of a check, like signing in, that an Admin
runs from the connection's card. The [Jira plugin](jira/) has all three.

**With `bridge = true`** the program also gets `OPSKILLS_BRIDGE_URL` and
`OPSKILLS_BRIDGE_TOKEN`, good while the step runs, and a `reach` list in its document:
the hosts the token covers (the step's own, or every host of the workspace when the step
says so). It runs a command on one of them with:

```
POST $OPSKILLS_BRIDGE_URL/api/v1/bridge/exec
Authorization: Bearer $OPSKILLS_BRIDGE_TOKEN

{"host": "<host id or name>", "command": "<run with /bin/sh -c>", "stdin": "<base64>", "timeout_seconds": 600}
```

and gets `{"exit_code": 0, "stdout": "<base64>", "stderr": "<base64>"}`. OpSkills runs the
command through the host's agent, or over SSH with the host's pinned keys. Input and each
output can be up to 32 MB.

To write your own, start from
[opskills-app/plugin-template](https://github.com/opskills-app/plugin-template).

## Releases and the catalog

Each plugin is released on its own, with tags like `ec2-v0.1.0`: merging a version bump
with its release notes (`<plugin>/releases/v<version>.md`) tags and releases it. The
release workflow then rebuilds `catalog.json`, the list of every plugin version with its
downloads and SHA-256, and signs it with the catalog key. OpSkills has the catalog's
public key built in and refuses a catalog that isn't signed with it. The catalog is at
`https://github.com/opskills-app/plugins/releases/download/catalog/catalog.json`.

## Building

```bash
cargo test
cargo build --release -p opskills-ec2
```

A plugin's `files/` folder holds what goes beside its program in the archive (the
Ansible plugin's connection and callback plugins).

Release builds for Linux (amd64 and arm64, static) use
[cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild): see `scripts/build.sh`.

## License and warranty

The plugins are licensed under the [Apache License 2.0](LICENSE). Unless required by
applicable law or agreed to in writing, they are distributed on an "AS IS" BASIS,
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied. See the License
for the specific language governing permissions and limitations under the License.

## Security

Report vulnerabilities privately, as [SECURITY.md](SECURITY.md) describes.
