# OpSkills plugins

Official plugins for [OpSkills](https://opskills.app), the self-hosted runbook
automation app. Each plugin is a small program that OpSkills runs on its server, in its
own folder here. Plugins are licensed **Apache-2.0** (the OpSkills core is AGPL-3.0-only).

| Plugin | Type | What it does |
|---|---|---|
| [`ec2`](ec2/) | Inventory | Lists Amazon EC2 instances as hosts, with instance facts and AWS tags as attributes |

## Installing a plugin

In OpSkills (0.19.0 or later), a server admin opens **Settings > Plugins** and selects
**Install**. OpSkills downloads the plugin for its architecture from this repository's
releases, checks it against the signed catalog, and installs it in its data folder, where
it survives upgrades. Workspace Admins can then add an inventory source of that type.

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

Release builds for Linux (amd64 and arm64, static) use
[cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild): see `scripts/build.sh`.

## License and warranty

The plugins are licensed under the [Apache License 2.0](LICENSE). Unless required by
applicable law or agreed to in writing, they are distributed on an "AS IS" BASIS,
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied. See the License
for the specific language governing permissions and limitations under the License.

## Security

Report vulnerabilities privately, as [SECURITY.md](SECURITY.md) describes.
