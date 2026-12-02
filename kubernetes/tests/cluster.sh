#!/bin/bash
# The plugin against a real cluster: k3s in one container, a service account with a
# token, and every step and the source run for real.
#
#   cargo build -p opskills-kubernetes
#   kubernetes/tests/cluster.sh target/debug/opskills-kubernetes
#
# K3S_KEEP=1 leaves the cluster up afterwards (container opskills-k8s-test); K3S_PORT is
# the port on this machine (16443). Needs Docker, and a way out to pull two small images.
#
# The variables in the manifests and commands below are for the pods' shells, not this one.
# shellcheck disable=SC2016
set -euo pipefail
bin=$(cd "$(dirname "${1:?usage: cluster.sh <path to opskills-kubernetes>}")" && pwd)/$(basename "$1")
name=opskills-k8s-test
port=${K3S_PORT:-16443}
image=rancher/k3s:v1.33.5-k3s1
work=$(mktemp -d)
cleanup() {
  [ -n "${K3S_KEEP:-}" ] || docker rm -f "$name" >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT

k() { docker exec -i "$name" kubectl "$@"; }

if ! docker ps --format '{{.Names}}' | grep -qx "$name"; then
  docker rm -f "$name" >/dev/null 2>&1 || true
  docker run -d --name "$name" --privileged -p "127.0.0.1:$port:6443" "$image" server \
    --disable traefik --disable metrics-server --disable servicelb >/dev/null
fi
echo "waiting for the cluster"
for _ in $(seq 1 90); do
  if k get nodes 2>/dev/null | grep -q ' Ready ' && k -n default get serviceaccount default >/dev/null 2>&1; then break; fi
  sleep 2
done
k get nodes | grep -q ' Ready ' || { echo "the cluster didn't come up"; docker logs --tail 30 "$name"; exit 1; }
node=$(k get nodes -o name | head -1 | cut -d/ -f2)

# An account for OpSkills with a token, as the README describes, and one that may only read.
k create namespace opskills >/dev/null 2>&1 || true
k -n opskills create serviceaccount opskills >/dev/null 2>&1 || true
k create clusterrolebinding opskills --clusterrole=cluster-admin --serviceaccount=opskills:opskills >/dev/null 2>&1 || true
k -n opskills create serviceaccount reader >/dev/null 2>&1 || true
k create clusterrolebinding opskills-reader --clusterrole=view --serviceaccount=opskills:reader >/dev/null 2>&1 || true
token=$(k -n opskills create token opskills --duration=2h)
reader=$(k -n opskills create token reader --duration=2h)
ca=$(k config view --raw -o jsonpath='{.clusters[0].cluster.certificate-authority-data}')
docker exec "$name" cat /etc/rancher/k3s/k3s.yaml | sed "s#https://127.0.0.1:6443#https://127.0.0.1:$port#" > "$work/kubeconfig"
server="https://127.0.0.1:$port"
# Start clean when the cluster was kept from an earlier run.
k delete namespace shop --ignore-not-found --wait=true >/dev/null 2>&1 || true
k uncordon "$node" >/dev/null 2>&1 || true

checks=0
out=""
code=0
# run <arguments of the plugin> -- KEY=VALUE ...: the settings become OPSKILLS_CONFIG_KEY.
run() {
  local args=() env=()
  while [ $# -gt 0 ] && [ "$1" != "--" ]; do args+=("$1"); shift; done
  [ $# -gt 0 ] && shift
  local sign_in=1
  for pair in "$@"; do
    case "$pair" in SIGN_IN=none) sign_in=0 ;; RAW:*) env+=("${pair#RAW:}") ;; *) env+=("OPSKILLS_CONFIG_$pair") ;; esac
  done
  if [ "$sign_in" = 1 ]; then env+=("OPSKILLS_CONFIG_SERVER=$server" "OPSKILLS_CONFIG_TOKEN=$token" "OPSKILLS_CONFIG_CA=$ca"); fi
  code=0
  out=$(env -i PATH="$PATH" HOME="$work" "${env[@]}" "$bin" "${args[@]}" 2>&1) || code=$?
}
step() { run step "$@"; }
fail() { echo "FAIL: $1"; echo "--- exit $code, output:"; echo "$out"; exit 1; }
ok() { [ "$code" = 0 ] || fail "$1: expected success"; checks=$((checks + 1)); }
fails() { [ "$code" != 0 ] || fail "$1: expected a failure"; checks=$((checks + 1)); }
has() { grep -qF -- "$1" <<<"$out" || fail "the output lacks: $1"; checks=$((checks + 1)); }
hasnt() { ! grep -qF -- "$1" <<<"$out" || fail "the output has: $1"; checks=$((checks + 1)); }

shop='apiVersion: v1
kind: Namespace
metadata:
  name: shop
---
apiVersion: v1
kind: ConfigMap
metadata:
  name: web-settings
  namespace: shop
data:
  greeting: hello
---
apiVersion: v1
kind: Secret
metadata:
  name: web-secret
  namespace: shop
stringData:
  password: hunter2-not-shown
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: web
  namespace: shop
  labels: {app: web}
spec:
  replicas: 2
  selector:
    matchLabels: {app: web}
  template:
    metadata:
      labels: {app: web}
    spec:
      terminationGracePeriodSeconds: 1
      containers:
        - name: web
          image: busybox:1.36
          command: ["sh", "-c", "echo started $HOSTNAME; while true; do sleep 5; done"]'
job='apiVersion: batch/v1
kind: Job
metadata:
  name: migrate
spec:
  backoffLimit: 0
  template:
    spec:
      restartPolicy: Never
      containers:
        - name: migrate
          image: busybox:1.36
          command: ["sh", "-c", "echo migrating; sleep 1; echo migrated"]'
cronjob='apiVersion: batch/v1
kind: CronJob
metadata:
  name: nightly-report
spec:
  schedule: "0 3 * * *"
  jobTemplate:
    spec:
      backoffLimit: 0
      template:
        spec:
          restartPolicy: Never
          containers:
            - name: report
              image: busybox:1.36
              command: ["sh", "-c", "echo the report"]'
bare='apiVersion: v1
kind: Pod
metadata:
  name: lonely
spec:
  terminationGracePeriodSeconds: 1
  containers:
    - name: main
      image: busybox:1.36
      command: ["sleep", "3600"]'

echo "the source"
run nodes -- EXTRA_TAGS=kubernetes LABEL_KEYS=kubernetes.io/arch
ok "nodes"
has "\"name\":\"$node\""
has '"k8s.ready":"true"'
has '"kubernetes","control-plane"'
run nodes -- SELECTOR=pool=nope
ok "nodes with a selector"
has '{"hosts":[]}'

echo "apply"
step apply -- "MANIFEST=$shop" WAIT_SECONDS=240
ok "apply"
has "namespace/shop created"
has "deployment.apps/web created"
has "deployment.apps/web is ready"
has "::output created=4"
step apply -- "MANIFEST=$shop"
ok "apply again"
has "deployment.apps/web unchanged"
has "::output unchanged=4"
step apply -- "MANIFEST=${shop/replicas: 2/replicas: 5}" DRY_RUN=true
ok "a dry run"
has "deployment.apps/web configured (dry run)"
has "nothing was changed"
[ "$(k -n shop get deployment web -o jsonpath='{.spec.replicas}')" = 2 ] || fail "the dry run changed the deployment"
printf '%s\n' "$shop" > "$work/shop.yaml"
step apply -- "FILE=$work/shop.yaml"
ok "apply from a file"
has "::output unchanged=4"
step apply -- "MANIFEST=kind: Deployment"
fails "a manifest without apiVersion"
has "no apiVersion or no kind"
step apply -- "MANIFEST=apiVersion: acme.example/v1
kind: Widget
metadata: {name: a}"
fails "a kind the cluster doesn't have"
has "doesn't know apiVersion"

echo "get"
step get -- KIND=deployments NAMESPACE=shop
ok "get"
has "name,ready,up-to-date,available,age"
has "web,2/2,2,2,"
has "::output count=1"
step get -- KIND=pods ALL_NAMESPACES=true SELECTOR=app=web
ok "get in every namespace"
has "namespace,name,ready,status"
has "::output count=2"
step get -- KIND=secret NAME=web-secret NAMESPACE=shop OUTPUT=json
ok "get a secret as JSON"
has '"password": "(hidden)"'
hasnt "hunter2"
step get -- KIND=cm NAME=web-settings NAMESPACE=shop OUTPUT=yaml
ok "get as YAML"
has "greeting: hello"
step get -- KIND=addons ALL_NAMESPACES=true
ok "a kind of the cluster's own"
has "coredns"
step get -- KIND=widgets
fails "an unknown kind"
has 'no kind called "widgets"'
step get -- KIND=deploy NAME=nope NAMESPACE=shop
fails "a name that isn't there"
has "There is no deployment.apps/nope in the namespace shop."

echo "logs and exec"
step logs -- TARGET=deployment/web NAMESPACE=shop
ok "logs"
has "started web-"
has "::output pods=2"
step exec -- TARGET=deployment/web NAMESPACE=shop 'COMMAND=echo "in $HOSTNAME"; id -u'
ok "exec"
has "in web-"
has "::output exit_code=0"
step exec -- SELECTOR=app=web NAMESPACE=shop EVERY=true 'COMMAND=printf unfinished; exit 3'
fails "a command that fails"
has "exit code 3 in pod web-"
has "== web-"
step exec -- TARGET=deployment/web NAMESPACE=shop SHELL=/bin/bash COMMAND=true
fails "a shell the image lacks"
has "the container has no /bin/bash"
step exec -- TARGET=nope NAMESPACE=shop COMMAND=true
fails "a pod that isn't there"
has "There is no pod/nope in the namespace shop."

echo "scale, set-image, restart, rollback"
step scale -- NAME=web NAMESPACE=shop REPLICAS=3
ok "scale"
has "scaled from 2 to 3 replicas"
has "::output previous_replicas=2"
step set-image -- NAME=web NAMESPACE=shop IMAGE=busybox:1.37 WAIT_SECONDS=240
ok "set-image"
has "::output previous_image=busybox:1.36"
has "deployment.apps/web is ready"
step restart -- NAME=web NAMESPACE=shop
ok "restart"
has "restarted"
step rollback -- NAME=web NAMESPACE=shop REVISION=1
ok "rollback"
has "to revision 1 (busybox:1.36)"
step set-image -- NAME=web NAMESPACE=shop IMAGE=registry.acme.example/shop:9 WAIT_SECONDS=20
fails "an image that can't be pulled"
has "After 20 seconds this isn't ready"
has "Its pods say"
step rollback -- NAME=web NAMESPACE=shop
ok "rollback to the one before"
has "deployment.apps/web is ready"
step restart -- KIND=statefulset NAME=nope NAMESPACE=shop
fails "a workload that isn't there"
has "There is no statefulset.apps/nope"

echo "wait"
step wait -- KIND=deployment NAME=web NAMESPACE=shop
ok "wait"
has "deployment.apps/web is ready"
step wait -- KIND=deploy SELECTOR=app=web NAMESPACE=shop FOR=Available
ok "wait for a condition"
has "has the condition Available"
step wait -- KIND=pod SELECTOR=app=nope NAMESPACE=shop WAIT_SECONDS=3
fails "wait for what never comes"
has "still no pod matches app=nope"
step wait -- KIND=pod SELECTOR=app=nope NAMESPACE=shop FOR=deleted
ok "wait for what is already gone"

echo "job"
step job -- "MANIFEST=$job" NAMESPACE=shop WAIT_SECONDS=240
ok "job"
has "migrated"
has "job.batch/migrate completed"
has "::output job=migrate"
step job -- "MANIFEST=$job" NAMESPACE=shop
ok "the same job again"
has "An earlier job.batch/migrate is removed first"
step job -- "MANIFEST=$job" NAMESPACE=shop REPLACE=false
fails "a job whose name is taken"
has "There already is a job.batch/migrate"
step job -- "MANIFEST=${job/echo migrated/exit 7}" NAMESPACE=shop
fails "a job that fails"
has "the job failed"
has "exit code 7"
step apply -- "MANIFEST=$cronjob" NAMESPACE=shop
ok "a CronJob"
step job -- CRONJOB=nightly-report NAMESPACE=shop DELETE_AFTER=true RAW:OPSKILLS_RUN_ID=019ae2f4-7c11-7b3a-9d2e-5f60a1b2c3d4 RAW:OPSKILLS_ATTEMPT=1
ok "a CronJob's job now"
has "job.batch/nightly-report-manual-a1b2c3d4 started"
has "the report"
has "job.batch/nightly-report-manual-a1b2c3d4 deleted"
step job -- "MANIFEST=$shop"
fails "a manifest that isn't one job"
has "This step runs one Job"

echo "nodes: cordon, drain, uncordon"
step apply -- "MANIFEST=$bare" NAMESPACE=shop
ok "a pod nothing would start again"
step drain -- "RAW:OPSKILLS_HOST_NAME=$node" WAIT_SECONDS=120
fails "a drain that would lose a pod"
has "nothing was changed"
has "pod shop/lonely has no controller"
[ "$(k get node "$node" -o jsonpath='{.spec.unschedulable}')" != true ] || fail "the refused drain cordoned the node"
step cordon -- "NODE=$node"
ok "cordon"
has "node/$node cordoned"
step cordon -- "NODE=$node"
ok "cordon again"
has "was already cordoned"
step drain -- "NODE=$node" FORCE=true DELETE_EMPTYDIR=true WAIT_SECONDS=120
ok "drain"
has "evicted: pod shop/lonely"
has "node/$node drained"
[ -z "$(k -n shop get pods --field-selector=status.phase=Running -o name)" ] || fail "pods still run on the drained node"
step uncordon -- "RAW:OPSKILLS_HOST_NAME=$node"
ok "uncordon"
has "uncordoned"
step cordon -- RAW:OPSKILLS_HOST_NAME=another-host
fails "a host that is no node"
has 'has no node called "another-host"'
step wait -- KIND=deployment NAME=web NAMESPACE=shop WAIT_SECONDS=240
ok "the workload is back after the drain"

echo "signing in"
run step get -- SIGN_IN=none "KUBECONFIG=$work/kubeconfig" KIND=namespaces
ok "a kubeconfig file with a client certificate"
has "shop,Active"
run step exec -- SIGN_IN=none "KUBECONFIG=$work/kubeconfig" NAMESPACE=shop TARGET=deployment/web 'COMMAND=echo through the certificate'
ok "a command with a client certificate"
has "through the certificate"
run step get -- SIGN_IN=none "KUBECONFIG=$work/kubeconfig" CONTEXT=nope KIND=namespaces
fails "a context the file doesn't have"
has 'no context "nope"'
run step get -- SIGN_IN=none "SERVER=$server" TOKEN=wrong "CA=$ca" KIND=namespaces
fails "a wrong token"
has "401 Unauthorized"
run step get -- SIGN_IN=none "SERVER=$server" "TOKEN=$token" KIND=namespaces
fails "no CA certificate"
has "give its CA certificate"
run step get -- SIGN_IN=none KIND=namespaces
fails "no cluster at all"
has "which cluster"
run step get -- SIGN_IN=none "SERVER=$server" "TOKEN=$reader" "CA=$ca" KIND=deployments NAMESPACE=shop
ok "an account that may only read"
has "web,"
run step restart -- SIGN_IN=none "SERVER=$server" "TOKEN=$reader" "CA=$ca" NAME=web NAMESPACE=shop
fails "a change by an account that may only read"
has "cannot patch resource"
has "needs that right"
run step exec -- SIGN_IN=none "SERVER=$server" "TOKEN=$reader" "CA=$ca" TARGET=deployment/web NAMESPACE=shop COMMAND=true
fails "a command by an account that may only read"
has "pods/exec"

echo "delete"
step delete -- KIND=job SELECTOR=job-name=migrate NAMESPACE=shop
ok "delete by selector"
has "job.batch/migrate deleted"
has "job.batch/migrate is gone"
step delete -- KIND=job NAME=migrate NAMESPACE=shop
ok "delete what is gone"
has "was already gone"
step delete -- KIND=job NAME=migrate NAMESPACE=shop IGNORE_MISSING=false
fails "delete what is gone, strictly"
has "There is no job.batch/migrate"
step delete -- KIND=configmap NAMESPACE=shop
fails "delete without a name"
has "Give a name or a label selector"
step delete -- "MANIFEST=$shop" WAIT_SECONDS=240
ok "delete what a manifest names"
has "deployment.apps/web deleted"
has "namespace/shop is gone"

echo "kubernetes: ok, $checks checks"
