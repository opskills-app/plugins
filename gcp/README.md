# Google Cloud inventory

Lists your Compute Engine instances as OpSkills hosts: one inventory source can cover
several projects, every zone or the ones you name. Instances with the OpSkills agent show
up as those hosts, with their labels added; the others are reached over SSH if the source
has SSH settings, or listed.

Needs OpSkills 0.19.0 or later.

## Set it up

1. **Install the plugin:** in OpSkills, a server admin opens **Settings > Plugins** and
   installs **Google Cloud**.
2. **Give it access to read instances.** The role **Compute Viewer**
   (`roles/compute.viewer`) in each project is enough; the plugin only asks for
   `compute.instances.list`, and signs in for reading only. The Compute Engine API must
   be on in the project. One of two ways:

   - **The OpSkills server's own identity.** When OpSkills runs on a Compute Engine VM
     or in GKE, give that VM's or pod's service account the role, and leave the key
     setting empty.
   - **A service account's key.** Create a service account with the role, make a JSON
     key for it, and put the whole file's content into the OpSkills vault:

     ```sh
     gcloud iam service-accounts create opskills-inventory --project acme-prod
     gcloud projects add-iam-policy-binding acme-prod \
       --member serviceAccount:opskills-inventory@acme-prod.iam.gserviceaccount.com \
       --role roles/compute.viewer
     gcloud iam service-accounts keys create key.json \
       --iam-account opskills-inventory@acme-prod.iam.gserviceaccount.com
     ```

     Then pick that secret as the source's **Service account key**, and delete
     `key.json`.

3. **Add a source:** **Hosts > Inventory sources > Add source**, type **Google Cloud**.
   Name the projects and, if you like, zones and a filter, then save. The first refresh
   runs right away.

To list several projects with one account, give it the role in each and name them all
under **Projects**.

## Settings

| Setting | Default | |
|---|---|---|
| Projects | the key's own project | Project IDs, comma separated, like `acme-prod, acme-staging` |
| Zones or regions | everywhere | `europe-west1` takes every zone of the region; `europe-west1-b` takes one |
| Instance states | `RUNNING` | Comma separated, like `RUNNING, TERMINATED` (a stopped instance is `TERMINATED`), or `all` |
| Filter | | A [Compute Engine filter](https://cloud.google.com/compute/docs/reference/rest/v1/instances/aggregatedList), like `labels.env=prod` or `name:web-*`, passed on as it is |
| Connect to | `internal_ip` | The address SSH uses: `internal_ip`, `external_ip`, or `internal_dns` (`web-1.europe-west1-b.c.acme-prod.internal`) |
| Labels that become OpSkills tags | | Label keys like `role`; a value `web,api` gives the tags `web` and `api` |
| Network tags become OpSkills tags | on | An instance's network tags, like `http-server` |
| Tags for every instance | `gcp` | |
| Service account key | | A vault secret with the key file's JSON; empty to use the server's own identity |
| Endpoint | | Another Compute Engine API address, for a Private Service Connect endpoint or testing |

Without a key, the plugin uses the server's identity in this order: the file
`GOOGLE_APPLICATION_CREDENTIALS` names, the file a `gcloud auth application-default
login` left in the home folder of the user OpSkills runs as, then the service account of
the VM or pod (Google's metadata service).

## What each instance becomes

| Host field | From |
|---|---|
| Name | The instance's name. When two zones or projects each have an instance of that name, the zone is added: `web-1 (us-east1-c)` |
| Host name | The host name the instance was given, or its name. A host with the OpSkills agent and the same host name is the same host |
| Tags | The tags for every instance, the values of the labels you chose, and the network tags |
| Attributes | `gcp.project`, `gcp.zone`, `gcp.region`, `gcp.instance_id`, `gcp.machine_type`, `gcp.status`, `gcp.internal_ip`, `gcp.external_ip`, `gcp.internal_dns`, `gcp.network`, `gcp.subnetwork`, `gcp.cpu_platform`, `gcp.created`, `gcp.spot`; and every label as an attribute of its own (`env`, `team`) |
| SSH address | By **Connect to**. The labels `opskills-ssh-user` and `opskills-ssh-port` on an instance set the user and port for that host |

So runbooks can target `env:prod`, `gcp.zone:europe-west1-*` or a tag, and commands can
use `{{ host.attr.gcp.zone }}`.

The credential for SSH always comes from the source's SSH settings in OpSkills, never
from an instance's labels.

## When something is wrong

The source keeps its last hosts and shows what Google said:

- **The Compute Engine API is off in a project:** turn it on in that project's console
  (APIs and services).
- **The account may not list instances:** give it Compute Viewer in the project.
- **A project isn't found:** use the project's ID (`acme-prod`), not its name or number.
- **One project fails:** the whole refresh fails, so no project's hosts vanish because
  another one had a bad moment.

## What it doesn't do

- Start, stop or change instances: this release only reads.
- Workload identity federation files (`external_account`).
- Other kinds of Google Cloud resources (GKE clusters have the Kubernetes plugin).

## Build and test

```sh
cargo test -p opskills-gcp
cargo build -p opskills-gcp
gcp/tests/local.sh target/debug/opskills-gcp
```

The last one runs the plugin against a stand-in for Google (`tests/fake.py`): the
sign-in checks the signature of the service account's request with a key made for that
run, and the API answers in pages.

## License and warranty

Licensed under the [Apache License 2.0](../LICENSE). Unless required by applicable law or
agreed to in writing, it is distributed on an "AS IS" BASIS, WITHOUT WARRANTIES OR
CONDITIONS OF ANY KIND, either express or implied. See the License for the specific
language governing permissions and limitations under the License.
