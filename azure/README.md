# Microsoft Azure inventory

Lists your Azure virtual machines as OpSkills hosts: one inventory source can cover every
subscription an account can read, or the ones you name. Machines with the OpSkills agent
show up as those hosts, with their Azure tags added; the others are reached over SSH if
the source has SSH settings, or listed.

Needs OpSkills 0.19.0 or later.

## Set it up

1. **Install the plugin:** in OpSkills, a server admin opens **Settings > Plugins** and
   installs **Microsoft Azure**.
2. **Give it access to read machines.** The role **Reader** on each subscription is
   enough, or on the resource groups it should list; the plugin only reads. One of two
   ways:

   - **The OpSkills server's own identity.** When OpSkills runs on an Azure VM, in a
     container app or app service, or in AKS with workload identity, give that managed
     identity the role, and leave the three sign-in settings empty:

     ```sh
     az vm identity assign --resource-group ops --name opskills
     az role assignment create --role Reader \
       --assignee "$(az vm show --resource-group ops --name opskills --query identity.principalId --output tsv)" \
       --scope /subscriptions/00000000-0000-0000-0000-000000000000
     ```

   - **An app registration with a client secret.** Create one with the role, and put
     its secret into the OpSkills vault:

     ```sh
     az ad sp create-for-rbac --name opskills-inventory --role Reader \
       --scopes /subscriptions/00000000-0000-0000-0000-000000000000
     ```

     The answer has the three values the source asks for: `tenant` is the **Directory
     (tenant) ID**, `appId` the **Application (client) ID**, and `password` the
     **Client secret**: store that one as a vault secret and pick it in the source.

3. **Add a source:** **Hosts > Inventory sources > Add source**, type **Microsoft
   Azure**. Name subscriptions, resource groups or locations if you like, then save. The
   first refresh runs right away.

A new role can take a minute or two before Azure honors it. Until then the source says
that the account can't see any subscription.

## Settings

| Setting | Default | |
|---|---|---|
| Subscriptions | every one the account can read | Names or IDs, comma separated, like `Acme production, Acme staging`. Subscriptions that are switched off are left out unless you name them |
| Resource groups | all | Like `shop, shop-data` |
| Locations | everywhere | Like `westeurope, eastus`; `West Europe` works too |
| Power states | `running` | Comma separated, like `running, deallocated`, or `all`. `deallocated` is a machine that was stopped and isn't billed; `stopped` is one shut down from inside, which Azure still bills |
| Only with these Azure tags | | Like `env=prod, team`: a name alone takes any value, and a machine must have every one |
| Connect to | `private_ip` | The address SSH uses: `private_ip`, `public_ip`, or `public_dns` (the DNS name of the public address, when it has a label) |
| Azure tags that become OpSkills tags | | Tag names like `role`; a value `web,api` gives the tags `web` and `api` |
| Tags for every machine | `azure` | |
| Directory (tenant) ID | | Of the app registration; its ID or a domain like `acme.onmicrosoft.com` |
| Application (client) ID | | Of the app registration. Alone, without the other two: the client ID of a user-assigned managed identity of the OpSkills server |
| Client secret | | A vault secret with the app registration's client secret (its value, not its ID) |
| Cloud | `public` | `public`, `usgovernment` or `china` |
| Resource Manager endpoint, Sign-in endpoint | | Other addresses, for a cloud that isn't in the list or testing |

With the three sign-in settings empty, the plugin uses the server's identity in this
order: an app registration in the server's environment (`AZURE_TENANT_ID`,
`AZURE_CLIENT_ID`, `AZURE_CLIENT_SECRET`), AKS workload identity
(`AZURE_FEDERATED_TOKEN_FILE`), the managed identity of a container app or app service
(`IDENTITY_ENDPOINT`), then the managed identity of the VM (Azure's metadata service).
Settings and the server's environment are never mixed: a sign-in that is filled in only
half is refused.

## What each machine becomes

| Host field | From |
|---|---|
| Name | The machine's name. When two resource groups or subscriptions each have a machine of that name, the resource group is added: `web-1 (shop-us)` |
| Host name | The machine's computer name, or its name. A host with the OpSkills agent and the same host name is the same host |
| Tags | The tags for every machine, and the values of the Azure tags you chose |
| Attributes | `azure.subscription`, `azure.subscription_id`, `azure.resource_group`, `azure.location`, `azure.zone`, `azure.vm_id`, `azure.vm_size`, `azure.power_state`, `azure.private_ip`, `azure.public_ip`, `azure.public_dns`, `azure.virtual_network`, `azure.subnet`, `azure.os_type`, `azure.image`, `azure.created`, `azure.spot`; and every Azure tag as an attribute of its own (`env`, `team`) |
| SSH address | By **Connect to**. The Azure tags `opskills:ssh-user` and `opskills:ssh-port` on a machine set the user and port for that host |

So runbooks can target `env:prod`, `azure.resource_group:shop`, `azure.location:westeurope`
or a tag, and commands can use `{{ host.attr.azure.location }}`. Windows machines are
listed too; `!azure.os_type:Windows` leaves them out of a runbook's targets.

The credential for SSH always comes from the source's SSH settings in OpSkills, never
from a machine's tags.

## When something is wrong

The source keeps its last hosts and shows what Microsoft said:

- **The account can't see any subscription:** give it Reader on a subscription or a
  resource group, and wait a minute or two.
- **Invalid client secret:** the vault secret must hold the secret's value, which Azure
  shows once when the secret is made, not the secret's ID. Secrets also expire.
- **A subscription isn't found:** the message names the subscriptions the account sees.
- **One subscription fails:** the whole refresh fails, so no subscription's hosts vanish
  because another one had a bad moment.
- **Azure is busy** (too many requests): the plugin waits as long as Azure asks, up to
  20 seconds, and tries again, four times in all.

## What it doesn't do

- Start, stop or change machines: this release only reads.
- Machines of a scale set in Uniform mode, which Azure doesn't list with the others.
  (Scale sets in Flexible mode are ordinary machines and are listed.)
- The operating system's name and version, which Azure only gives one machine at a time.
- Sign in with a certificate.
- Other kinds of Azure resources (AKS clusters have the Kubernetes plugin).

## Build and test

```sh
cargo test -p opskills-azure
cargo build -p opskills-azure
azure/tests/local.sh target/debug/opskills-azure
```

The last one runs the plugin against a stand-in for Azure (`tests/fake.py`): Microsoft's
sign-in, the identity services, and the Resource Manager answering in pages, in the
mixed upper and lower case the real one uses, busy once, and refusing.

## License and warranty

Licensed under the [Apache License 2.0](../LICENSE). Unless required by applicable law or
agreed to in writing, it is distributed on an "AS IS" BASIS, WITHOUT WARRANTIES OR
CONDITIONS OF ANY KIND, either express or implied. See the License for the specific
language governing permissions and limitations under the License.
