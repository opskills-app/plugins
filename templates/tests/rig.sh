#!/bin/bash
# The whole test, on this machine: an OpSkills server and seven kinds of host in
# containers, each with the agent, and every case of cases.py on each host that has what
# the case needs.
#
#   tools   Alpine as root, with openssl, curl, bash, Java, the aws program and Ansible
#   deb     Debian 13 with systemd as its init, apt, openssl and Puppet
#   rocky   Rocky Linux 9, with dnf
#   suse    openSUSE Leap, with zypper
#   dock    Docker in a container of its own, with Compose
#   kube    kubectl and helm, with a kubeconfig for a small cluster (k3s) beside it
#   local   the OpSkills server itself
#
# Beside them: moto as a stand-in for S3, and a small web server with a script.
# Usage: templates/tests/rig.sh [up|test|down] [run.py arguments]. Needs Docker.
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(sed -n 's/^min_opskills = "\(.*\)"/\1/p' templates.toml)
image="${OPSKILLS_IMAGE:-opskills/opskills:$version}"
net=opskills-templates
port="${PORT:-18701}"
all="tpl-srv tpl-tools tpl-deb tpl-rocky tpl-suse tpl-dock tpl-kube tpl-k3s tpl-moto tpl-files"

down() {
  # shellcheck disable=SC2086
  docker rm -f $all > /dev/null 2>&1 || true
  docker network rm "$net" > /dev/null 2>&1 || true
}

password() { docker logs tpl-srv 2>&1 | sed -n 's/.*Admin password: \([^" ]*\).*/\1/p' | head -1; }

up() {
  down
  docker network create "$net" > /dev/null
  docker run -d --name tpl-srv --network "$net" -p "127.0.0.1:$port:8080" -e OPSKILLS_SERVER__PUBLIC_URL=http://tpl-srv:8080 "$image" > /dev/null
  docker run -d --name tpl-moto --network "$net" motoserver/moto:5.2.5 > /dev/null
  docker run -d --name tpl-files --network "$net" python:3.13-alpine sh -c \
    'mkdir /srv/www && printf "#!/bin/sh\necho \"hello from the script: \$*\"\n" > /srv/www/hello.sh && cd /srv/www && exec python3 -m http.server 8000' > /dev/null

  # Hosts: each image gets the agent, which is the server's own program.
  docker build -q -t tpl-tools-image - > /dev/null <<DOCKER
FROM $image
USER 0
RUN apk add --no-cache openssl curl bash openjdk17-jre-headless aws-cli ansible-core
DOCKER
  docker build -q -t tpl-deb-image - > /dev/null <<'DOCKER'
FROM debian:13
RUN apt-get update -q && DEBIAN_FRONTEND=noninteractive apt-get install -y -q systemd systemd-sysv ca-certificates curl openssl procps puppet-agent \
 && systemctl mask systemd-binfmt.service proc-sys-fs-binfmt_misc.automount proc-sys-fs-binfmt_misc.mount
CMD ["/sbin/init"]
DOCKER
  docker run -d --name tpl-tools --network "$net" --hostname tools --user 0 --entrypoint sleep tpl-tools-image infinity > /dev/null
  docker run -d --name tpl-deb --network "$net" --hostname deb --privileged --cgroupns=host -v /sys/fs/cgroup:/sys/fs/cgroup:rw tpl-deb-image > /dev/null
  docker run -d --name tpl-rocky --network "$net" --hostname rocky rockylinux:9 sleep infinity > /dev/null
  docker run -d --name tpl-suse --network "$net" --hostname suse opensuse/leap:15.6 sleep infinity > /dev/null
  # Docker inside a container, and a small cluster with a host that has kubectl and helm.
  docker run -d --name tpl-dock --network "$net" --hostname dock --privileged -e DOCKER_TLS_CERTDIR= docker:28-dind > /dev/null
  docker run -d --name tpl-k3s --network "$net" --hostname k3s --privileged rancher/k3s:v1.33.5-k3s1 server --tls-san tpl-k3s \
    --disable traefik --disable metrics-server --disable servicelb > /dev/null
  docker build -q -t tpl-kube-image - > /dev/null <<DOCKER
FROM $image
USER 0
RUN apk add --no-cache kubectl helm
DOCKER
  docker run -d --name tpl-kube --network "$net" --hostname kube --user 0 --entrypoint sleep tpl-kube-image infinity > /dev/null
  for _ in $(seq 1 90); do
    docker exec tpl-dock docker info > /dev/null 2>&1 && docker exec tpl-k3s kubectl get serviceaccount default > /dev/null 2>&1 && break
    sleep 2
  done
  docker exec tpl-kube mkdir -p /root/.kube
  docker exec tpl-k3s cat /etc/rancher/k3s/k3s.yaml | sed 's#https://127.0.0.1:6443#https://tpl-k3s:6443#' | docker exec -i tpl-kube sh -c 'cat > /root/.kube/config'

  for _ in $(seq 1 60); do
    [ -n "$(password)" ] && docker exec tpl-srv wget -q -O /dev/null http://127.0.0.1:8080/healthz 2> /dev/null && break
    sleep 1
  done
  [ -n "$(password)" ] || { echo "The server didn't start."; docker logs tpl-srv 2>&1 | tail; exit 1; }
  # Sign in once with the test's password, then enroll each host with a token of its own.
  python3 - "http://127.0.0.1:$port" "$(password)" > /tmp/opskills-templates-tokens <<'PY'
import sys
sys.path.insert(0, "tests")
import run
api = run.Api(sys.argv[1])
api.sign_in(sys.argv[2])
for name in ("tools", "deb", "rocky", "suse", "dock", "kube"):
    print(name, api.call("POST", "/hosts/enrollment-tokens", {})["token"])
PY
  docker cp tpl-srv:/usr/bin/opskills /tmp/opskills-templates-agent
  while read -r host token; do
    docker cp /tmp/opskills-templates-agent "tpl-$host:/usr/local/bin/opskills-agent"
    docker exec "tpl-$host" opskills-agent --config /etc/opskills-agent.toml enroll --server http://tpl-srv:8080 --token "$token" --name "$host" > /dev/null
    docker exec -d "tpl-$host" opskills-agent --config /etc/opskills-agent.toml run
  done < /tmp/opskills-templates-tokens
  rm -f /tmp/opskills-templates-tokens /tmp/opskills-templates-agent
  echo "Up: http://127.0.0.1:$port, admin / templates-test-123456"
}

run_tests() {
  hello=$(docker exec tpl-files sha256sum /srv/www/hello.sh | cut -d' ' -f1)
  common="files"
  python3 tests/run.py --url "http://127.0.0.1:$port" --password "$(password)" \
    --local "notroot,noopenssl,noaws,noansible,nodocker,nokubectl,apk,$common" \
    --host "tools=root,apk,openssl,curl,java,aws,ansible,nodocker,nokubectl,$common" \
    --host "deb=root,systemd,apt,openssl,curl,puppet,noaws,noansible,nodocker,nokubectl,$common" \
    --host "rocky=root,dnf,curl,noaws,noansible,nodocker,nokubectl,$common" \
    --host "suse=root,zypper,curl,noaws,noansible,nodocker,nokubectl,$common" \
    --host "dock=docker" \
    --host "kube=kubectl" \
    --var server_host=tpl-srv --var server_port=8080 \
    --var moto=http://tpl-moto:5000 --var files=http://tpl-files:8000 --var "hello_sha256=$hello" "$@"
}

what="${1:-test}"
[ $# -gt 0 ] && shift
case "$what" in
  up) up ;;
  down) down ;;
  test) docker inspect tpl-srv > /dev/null 2>&1 || up; run_tests "$@" ;;
  *) echo "usage: $0 [up|test|down]"; exit 2 ;;
esac
