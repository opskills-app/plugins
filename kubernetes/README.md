# Kubernetes

Work with a Kubernetes cluster from an OpSkills runbook: apply manifests, roll out, restart
and scale workloads, run jobs and commands in pods, read logs, and drain nodes. The plugin
also lists a cluster's nodes as OpSkills hosts.

It talks to the cluster's API itself. **Nothing else has to be installed:** no `kubectl`,
no Python. It runs on the stock OpSkills image and packages.

Needs OpSkills 0.33.0 or later.

## Set it up

1. **Make an account for OpSkills in the cluster,** with a token. Someone with `kubectl`
   and admin rights applies this once:

   ```yaml
   apiVersion: v1
   kind: Namespace
   metadata:
     name: opskills
   ---
   apiVersion: v1
   kind: ServiceAccount
   metadata:
     name: opskills
     namespace: opskills
   ---
   # A token that stays valid until this Secret is deleted.
   apiVersion: v1
   kind: Secret
   metadata:
     name: opskills-token
     namespace: opskills
     annotations:
       kubernetes.io/service-account.name: opskills
   type: kubernetes.io/service-account-token
   ---
   # What OpSkills may do. This lets it deploy in the namespace shop.
   apiVersion: rbac.authorization.k8s.io/v1
   kind: RoleBinding
   metadata:
     name: opskills
     namespace: shop
   roleRef:
     apiGroup: rbac.authorization.k8s.io
     kind: ClusterRole
     name: edit
   subjects:
     - kind: ServiceAccount
       name: opskills
       namespace: opskills
   ```

   `edit` is one of Kubernetes' own roles: it covers every step here except the ones for
   nodes. Bind it in each namespace OpSkills should work in, or write a narrower role
   from [the rights each step needs](#the-rights-each-step-needs).

2. **Read the token and the cluster's CA certificate:**

   ```sh
   kubectl -n opskills get secret opskills-token -o jsonpath='{.data.token}' | base64 -d
   kubectl -n opskills get secret opskills-token -o jsonpath='{.data.ca\.crt}'
   ```

   Put the token in the OpSkills vault, for example as `k8s/TOKEN`. The second command's
   output is the CA certificate, in a form the **Cluster CA certificate** setting takes
   as it is.

3. **Install the plugin:** in OpSkills, a server admin opens **Settings > Plugins** and
   installs **Kubernetes**.

4. **Add a step:** in a runbook, pick **Kubernetes** as the step's type and one of its
   steps. Add the token's secret to the runbook's secrets, and in the step give the
   **cluster address** (like `https://203.0.113.10:6443`: the `server` of a kubeconfig
   file), choose the **token** and paste the **CA certificate**.

## The steps

| Step | What it does |
|---|---|
| **Apply a manifest** | Creates or updates the objects of a manifest, says for each whether it was created, changed or already as wanted, and waits until what it applied is ready |
| **Delete objects** | By kind and name, by label selector, or the ones a manifest names; waits until they are gone |
| **Wait for objects** | Until a rollout is done, a job is complete, a pod is ready, an object has a condition, or is gone |
| **Restart a workload** | Replaces the pods of a deployment, stateful set or daemon set, and waits |
| **Scale a workload** | Sets the replicas of a deployment or stateful set, and waits |
| **Set a container's image** | Changes one container's image, and waits for the rollout |
| **Roll a deployment back** | To the revision before the current one, or a given one, and waits |
| **Show pods' logs** | The last lines of a pod, a workload's pods, or the pods a selector matches |
| **Run a command in a pod** | A shell command in a container; the step fails when the command does |
| **Run a job** | A Job from a manifest, or a CronJob's job right now; waits, shows the logs, fails when the job fails |
| **List objects** | As a table on the run's page, or as JSON or YAML |
| **Cordon**, **Uncordon**, **Drain a node** | Take a node out of use and put it back |

A manifest is YAML as you would give to `kubectl apply`, with one difference: it can use
the runbook's values.

```yaml
apiVersion: apps/v1
kind: Deployment
metadata:
  name: web
  namespace: shop
spec:
  replicas: 3
  selector:
    matchLabels: {app: web}
  template:
    metadata:
      labels: {app: web}
    spec:
      containers:
        - name: web
          image: registry.acme.example/shop:{{ inputs.version }}
```

A manifest that has `{{ ... }}` of its own (a Helm template, for example) isn't for
this step: render it first.

What the steps hand to later steps:

| Step | Outputs |
|---|---|
| Apply | `created`, `configured`, `unchanged` (how many) |
| Delete | `deleted` |
| Scale | `previous_replicas` |
| Set a container's image | `previous_image` |
| Roll back | `from_revision`, `to_revision` |
| Run a command | `pod`, `exit_code` (in one pod) |
| Run a job | `job` (its name) |
| List | `count` |
| Logs | `pods` |
| Cordon, uncordon, drain | `node`, and for drain `evicted` |

### Waiting, and when a step fails

Steps that change a workload wait until its pods are replaced and ready, and say what is
still missing while they wait:

```
deployment.apps/web: container web goes from registry.acme.example/shop:1.4.1 to registry.acme.example/shop:1.4.2
Waiting for deployment.apps/web: new pods: 1 of 3
Waiting for deployment.apps/web: old pods still to go: 1
deployment.apps/web is ready
```

When that doesn't happen within **Wait at most** (300 seconds unless you change it), the
step fails and says what the pods say, like `ImagePullBackOff` with the registry's
message. The cluster is left as it is: add a **Roll a deployment back** step that runs
when the step before it failed, if that is what you want. Give the step itself a timeout
longer than the wait.

### Applying

- The step uses the cluster's server-side apply, as the field manager `opskills`.
- **Take over fields other tools set** is on: when a field in your manifest was last set
  by `kubectl` or a controller, the manifest wins. Turn it off to have the step fail and
  name the fields instead.
- **Dry run** has the cluster check the manifest and report what would change, and
  changes nothing.
- An object needs a name. For a Job with `generateName`, use **Run a job**.

### Commands in pods

**Run a command in a pod** runs the command with `/bin/sh -c` in the pod's main
container, like a step's command on a host. For an image without `/bin/sh`, set **Shell**.
It picks the first ready pod of the workload or selector; turn on **In every matching
pod** to run it in each. A command can be up to 32,000 characters.

### Listing

**List objects** shows the columns the cluster itself gives for the kind, the ones
`kubectl get` shows. As JSON or YAML it shows whole objects, with **the values of Secrets
hidden**.

## Which cluster

Every step and the source end with the same settings. One of three ways:

- **Cluster address, token and CA certificate.** As set up above. Works from anywhere
  that reaches the address.
- **A kubeconfig file** where the plugin runs, with an optional context. Its user can
  have a token, a token file, a client certificate, or an `exec` sign-in program, as
  cloud clusters use (`aws`, `gke-gcloud-auth-plugin`, `kubelogin`): that program must
  be installed where the plugin runs, and is run as the user OpSkills runs as, with that
  user's own home folder. A kubeconfig that turns the certificate check off
  (`insecure-skip-tls-verify`) is refused: give the cluster's CA.
- **Nothing at all:** when OpSkills itself runs in a cluster as a pod, the steps use
  that pod's service account. Give that account its rights with a RoleBinding as above.

The **namespace** is, in this order: the object's own (in a manifest), the step's
**Namespace**, the kubeconfig context's, `default`.

The plugin always checks the cluster's certificate; there is no switch to turn that off.
The token is a vault secret: it isn't shown in runs, and the plugin gets only the secret
its step names.

## Hosts and Kubernetes steps

A Kubernetes step is about a cluster, not about a host. Most such runbooks **target no
hosts**: they run on the OpSkills server, and each step runs once.

In a runbook that does target hosts, a Kubernetes step runs **once for each host**, like
any step, and its settings can use `{{ host.name }}`. That is what the node steps are for.

By default the plugin runs on the OpSkills server, so the server must reach the cluster's
address. When only some machine inside your network reaches it, pick that host under
**Run the plugin on** in the step (it needs the OpSkills agent, 0.33.0 or later, and the
same kind of processor as the server).

## Nodes as hosts

Add an inventory source of the type **Kubernetes nodes** (Hosts > Inventory) and the
cluster's nodes are OpSkills hosts:

- **Tags:** `kubernetes`, the node's roles (`control-plane`, or `worker` for a node
  without a role), and the values of the labels you name under **Labels that become
  OpSkills tags**.
- **Attributes:** the node's labels (`topology.kubernetes.io/zone` becomes
  `topology.kubernetes.io.zone`), and `k8s.roles`, `k8s.ready`, `k8s.schedulable`,
  `k8s.kubelet`, `k8s.os`, `k8s.arch`, `k8s.os_image`, `k8s.kernel`, `k8s.runtime`,
  `k8s.internal_ip`, `k8s.external_ip`, `k8s.zone`, `k8s.region`, `k8s.instance_type`
  and `k8s.provider_id`.
- A node that also runs the OpSkills agent under the same name is **one host**: the
  agent's, with the source's tags and attributes. With SSH settings on the source,
  OpSkills reaches the others over SSH at their internal address.

**Pods are not hosts.** A host is a machine OpSkills runs steps on, through the agent or
SSH. For work inside pods there is **Run a command in a pod**.

### Patch the nodes, one at a time

With the nodes as hosts, one runbook takes each node out, does the work on the machine,
and puts it back:

```yaml
opskills: runbook/v1
slug: patch-cluster-nodes
name: Patch the cluster's nodes
secrets:
  - k8s/TOKEN
targets:
  filter: tags:kubernetes
rollout:
  mode: sequential
steps:
  - name: Drain the node
    plugin:
      name: kubernetes
      step: drain
      settings:
        SERVER: https://203.0.113.10:6443
        TOKEN: k8s/TOKEN
        CA: LS0tLS1CRUdJTi...
  - name: Apply the updates
    run: apt-get update -q && apt-get -y upgrade
  - name: Put it back
    plugin:
      name: kubernetes
      step: uncordon
      settings:
        SERVER: https://203.0.113.10:6443
        TOKEN: k8s/TOKEN
        CA: LS0tLS1CRUdJTi...
```

The node steps take the run's host as the node when **Node** is empty. A node called
`node-1.acme.example` is found for a host called `node-1`, and the other way round.

**Drain** cordons the node and evicts its pods, keeping to disruption budgets: a pod a
budget holds back is asked again until it may go. Daemon sets' pods and the node's own
static pods stay. Two kinds of pods would lose something, so the drain doesn't start
while they are there, and nothing is changed, unless you allow it:

- pods with data in an `emptyDir` volume (**Also pods with emptyDir data**),
- pods that no controller would start again (**Also pods nothing would start again**).

## The rights each step needs

| Step | Rights in the namespace |
|---|---|
| Apply | `get`, `create`, `patch` on the kinds in the manifest; `list` on pods to say why a rollout hangs |
| Delete | `get`, `list`, `delete` on the kind |
| Wait | `get`, `list` on the kind |
| Restart, scale, set an image | `get`, `patch` on the workload |
| Roll back | `get`, `patch` on deployments; `list` on replicasets |
| Logs | `get`, `list` on pods; `get` on `pods/log` |
| Run a command | `get`, `list` on pods; `get` and `create` on `pods/exec` |
| Run a job | `get`, `create`, `delete` on jobs; `get` on cronjobs; `list` on pods; `get` on `pods/log` |
| List | `get`, `list` on the kind |

The node steps and the source need rights in the whole cluster:

```yaml
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRole
metadata:
  name: opskills-nodes
rules:
  - apiGroups: [""]
    resources: [nodes]
    verbs: [get, list, patch]
  - apiGroups: [""]
    resources: [pods]
    verbs: [get, list]
  - apiGroups: [""]
    resources: [pods/eviction]
    verbs: [create]
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRoleBinding
metadata:
  name: opskills-nodes
roleRef:
  apiGroup: rbac.authorization.k8s.io
  kind: ClusterRole
  name: opskills-nodes
subjects:
  - kind: ServiceAccount
    name: opskills
    namespace: opskills
```

The source alone needs only `list` on nodes. When a right is missing, the step fails with
the cluster's own sentence, which names the account, the verb and the kind.

## What it doesn't do

- Helm charts and Kustomize: render them to a manifest first, or run `helm` on a host.
- Rolling back stateful sets and daemon sets.
- Copying files into pods, and port forwarding.
- Following a log for as long as a run lasts: the logs step shows what is there.
- A proxy between OpSkills and the cluster.

## Build and test

```sh
cargo test -p opskills-kubernetes
cargo build -p opskills-kubernetes
kubernetes/tests/cluster.sh target/debug/opskills-kubernetes
```

The last one starts a real cluster (k3s in a container, so it needs Docker), makes a
service account with a token, and runs every step and the source against it.

## License and warranty

Licensed under the [Apache License 2.0](../LICENSE). Unless required by applicable law or
agreed to in writing, it is distributed on an "AS IS" BASIS, WITHOUT WARRANTIES OR
CONDITIONS OF ANY KIND, either express or implied. See the License for the specific
language governing permissions and limitations under the License.
