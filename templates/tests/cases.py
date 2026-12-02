"""What run.py tries each template with.

A case: the template, what it is about, what the host must have (`needs`), a script that
sets the host up (`prepare`), the inputs, how the run should end (`expect`, succeeded
unless said), text the output must have (`output`) or must not have (`not_output`), and
a script that must succeed afterwards (`after`). Scripts run on the host through
OpSkills itself. `{name}` in a text is a variable given to run.py with --var, or `{host}`.

Needs: root (the steps run as root), systemd, apt, dnf, zypper, apk, openssl, curl, java, aws
(the aws program, with moto at {moto}), puppet, ansible, files (a web server at {files}
that serves hello.sh), docker (Docker with Compose), kubectl (kubectl and helm, with a
kubeconfig in /root/.kube for a cluster).
"""
import functools, pathlib, shutil, subprocess, tempfile

T = "/tmp/tpl"


@functools.cache
def pair(cn, days=365):
    """A self-signed certificate and its key, made with openssl on this machine."""
    if not shutil.which("openssl"):
        return None
    with tempfile.TemporaryDirectory() as d:
        key, cert = pathlib.Path(d, "k.pem"), pathlib.Path(d, "c.pem")
        made = subprocess.run(
            ["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", str(key), "-out", str(cert), "-days", str(days), "-subj", f"/CN={cn}"],
            capture_output=True,
        )
        if made.returncode != 0:
            return None
        return cert.read_bytes(), key.read_bytes()


def cert(cn, days=365):
    return lambda _: (pair(cn, days) or (None, None))[0]


def key(cn, days=365):
    return lambda _: (pair(cn, days) or (None, None))[1]


PLAYBOOK = b"""- hosts: localhost
  gather_facts: false
  tasks:
    - name: Write a file
      ansible.builtin.copy:
        content: "from ansible, {{ greeting | default('hello') }}\\n"
        dest: /tmp/tpl/ansible.txt
"""

MANIFEST = b"""file { '/tmp/tpl/puppet.txt':
  ensure  => file,
  content => "from puppet\\n",
}
"""

# The keys go where the aws program of a person signed in as root would have them.
AWS = f"mkdir -p /root/.aws && printf '[default]\\naws_access_key_id = test\\naws_secret_access_key = test\\n' > /root/.aws/credentials && mkdir -p {T}/s3 && rm -rf {T}/s3/* && echo one > {T}/s3/a.log && echo two > {T}/s3/b.tmp"
S3 = {"region": "us-east-1", "endpoint": "{moto}"}
KS = {"keystore": f"{T}/ks/store.p12", "password": "changeit-123"}
UNIT = """cat > /etc/systemd/system/tpl-%s.service <<'EOF'
[Service]
ExecStart=%s
EOF
systemctl daemon-reload"""

# Docker: a compose project in a folder, written without a file upload.
COMPOSE = f"mkdir -p {T}/shop && cd {T}/shop && rm -f compose.yaml docker-compose.yml && printf '%s\\n' 'services:' '  web:' '    image: busybox:1.36' '    command: sleep 3600' '    stop_grace_period: 1s' '  init:' '    image: busybox:1.36' '    command: \"true\"' > compose.yaml"
COMPOSE_BAD = f"mkdir -p {T}/shop && cd {T}/shop && printf '%s\\n' 'services:' '  web:' '    image: busybox:1.36' '    command: sleep 3600' '    stop_grace_period: 1s' '  worker:' '    image: busybox:1.36' '    command: sh -c \"echo the worker gives up; exit 3\"' > compose.yaml"

# kubectl and helm: scripts of the test itself have no home folder either.
KC = "export KUBECONFIG=/root/.kube/config; "


def k8s_manifest(image="busybox:1.36", replicas=1):
    lines = [
        "apiVersion: v1", "kind: Namespace", "metadata:", "  name: tpl", "---",
        "apiVersion: apps/v1", "kind: Deployment", "metadata:", "  name: web", "  namespace: tpl", "spec:", f"  replicas: {replicas}",
        "  selector:", "    matchLabels:", "      app: web", "  template:", "    metadata:", "      labels:", "        app: web",
        "    spec:", "      terminationGracePeriodSeconds: 1", "      containers:", "        - name: web", f"          image: {image}",
        "          command: [sleep, '3600']",
    ]
    return f"mkdir -p {T}/k8s && printf '%s\\n' " + " ".join('"' + line + '"' for line in lines) + f" > {T}/k8s/web.yaml"


# A small chart. Helm's own placeholders are written with their character codes, so that
# no two braces stand together in a script OpSkills runs.
CHART = (
    f"rm -rf {T}/chart && mkdir -p {T}/chart/templates && cd {T}/chart"
    " && printf '%s\\n' 'apiVersion: v2' 'name: shop' 'version: 0.1.0' > Chart.yaml"
    " && printf '%s\\n' 'greeting: hello' > values.yaml"
    " && printf 'apiVersion: v1\\nkind: ConfigMap\\nmetadata:\\n  name: shop-greeting\\ndata:\\n  greeting: \\173\\173 .Values.greeting \\175\\175\\n' > templates/cm.yaml"
)

CASES = [
    # Files
    {"template": "file-contains", "what": "the text is there",
     "prepare": f"mkdir -p {T} && printf 'PermitRootLogin no\\nPort 22\\n' > {T}/sshd",
     "inputs": {"path": f"{T}/sshd", "pattern": "^PermitRootLogin no"}, "output": ["has it, on 1 line(s)", "1:PermitRootLogin no"]},
    {"template": "file-contains", "what": "the text is missing",
     "inputs": {"path": f"{T}/sshd", "pattern": "^Port 2222$"}, "expect": "failed", "output": ["doesn't have it"]},
    {"template": "file-contains", "what": "should not contain, and doesn't",
     "inputs": {"path": f"{T}/sshd", "pattern": "^Port 2222$", "expect": "not contain it"}, "output": ["doesn't have it"]},
    {"template": "file-contains", "what": "no such file",
     "inputs": {"path": f"{T}/nope", "pattern": "x"}, "expect": "failed", "output": ["There is no file"]},
    {"template": "file-contains", "what": "a pattern that isn't one",
     "inputs": {"path": f"{T}/sshd", "pattern": "a(b"}, "expect": "failed", "output": ["valid regular expression"]},
    {"template": "file-exists", "what": "a file that is there",
     "inputs": {"path": f"{T}/sshd", "kind": "a file"}, "output": ["is there:"]},
    {"template": "file-exists", "what": "a file where a folder is asked for",
     "inputs": {"path": f"{T}/sshd", "kind": "a folder"}, "expect": "failed", "output": ["but it isn't a folder"]},
    {"template": "file-exists", "what": "should not exist, and doesn't",
     "inputs": {"path": f"{T}/nope", "expect": "not exist"}, "output": ["isn't there."]},
    {"template": "rotate-file", "what": "keeps two copies, compressed",
     "prepare": f"rm -rf {T}/rot && mkdir -p {T}/rot && echo 'a line' > {T}/rot/app.log && for d in 20250101-000000 20250102-000000 20250103-000000; do echo old > {T}/rot/app.log.$d; done && echo other > {T}/rot/app.log.1",
     "inputs": {"path": f"{T}/rot/app.log", "keep": "2"}, "output": ["Rotated", "Removed"],
     "after": f"[ ! -s {T}/rot/app.log ] && [ $(ls {T}/rot/app.log.20* | wc -l) -eq 2 ] && [ -f {T}/rot/app.log.20250103-000000 ] && [ -f {T}/rot/app.log.1 ] && if command -v gzip > /dev/null; then gunzip -c {T}/rot/app.log.20*.gz | grep -q 'a line'; else cat {T}/rot/app.log.20* | grep -q 'a line'; fi"},
    {"template": "rotate-file", "what": "an empty file is left alone",
     "inputs": {"path": f"{T}/rot/app.log"}, "output": ["nothing to rotate"]},
    {"template": "empty-file", "what": "empties it and keeps it",
     "prepare": f"echo 0123456789 > {T}/full.log && chmod 640 {T}/full.log",
     "inputs": {"path": f"{T}/full.log"}, "output": ["which held 11 bytes"], "after": f"[ -f {T}/full.log ] && [ ! -s {T}/full.log ] && ls -l {T}/full.log | grep -q '^-rw-r-----'"},
    {"template": "convert-line-endings", "what": "one file",
     "prepare": f"rm -rf {T}/crlf && mkdir -p {T}/crlf/sub && printf 'a\\r\\nb\\r\\n' > {T}/crlf/one.sh && printf 'a\\r\\n' > {T}/crlf/sub/two.sh && printf 'a\\r\\n' > {T}/crlf/sub/keep.txt && printf 'a\\n' > {T}/crlf/unix.sh",
     "inputs": {"path": f"{T}/crlf/one.sh"}, "output": ["Converted"], "after": f"[ \"$(cat {T}/crlf/one.sh | od -c | grep -c '\\\\r')\" = 0 ] && [ $(wc -l < {T}/crlf/one.sh) -eq 2 ]"},
    {"template": "convert-line-endings", "what": "a folder, by name",
     "inputs": {"path": f"{T}/crlf", "names": "*.sh"}, "output": ["Looked at 3 file(s)", "converted 1."],
     "after": f"! od -c {T}/crlf/sub/two.sh | grep -q '\\\\r' && od -c {T}/crlf/sub/keep.txt | grep -q '\\\\r'"},
    {"template": "delete-old-files", "what": "a dry run deletes nothing",
     "prepare": f"rm -rf {T}/old && mkdir -p {T}/old/sub && for f in a.gz b.gz c.txt sub/d.gz; do echo x > {T}/old/$f; touch -d '2020-01-01 00:00:00' {T}/old/$f; done && echo new > {T}/old/new.gz",
     "inputs": {"folder": f"{T}/old", "days": "30", "names": "*.gz"}, "output": ["Dry run: 2 file(s) would be deleted"], "after": f"[ -f {T}/old/a.gz ] && [ -f {T}/old/b.gz ]"},
    {"template": "delete-old-files", "what": "deletes the old ones that match",
     "inputs": {"folder": f"{T}/old", "days": "30", "names": "*.gz", "dry_run": "false"}, "output": ["Deleted 2 file(s)"],
     "after": f"[ ! -e {T}/old/a.gz ] && [ ! -e {T}/old/b.gz ] && [ -f {T}/old/c.txt ] && [ -f {T}/old/new.gz ] && [ -f {T}/old/sub/d.gz ]"},
    {"template": "delete-old-files", "what": "subfolders too",
     "inputs": {"folder": f"{T}/old", "days": "30", "names": "*.gz", "dry_run": "false", "subfolders": "true"}, "output": ["Deleted 1 file(s)"], "after": f"[ ! -e {T}/old/sub/d.gz ] && [ -d {T}/old/sub ]"},
    {"template": "delete-old-files", "what": "refuses a system folder",
     "inputs": {"folder": "/etc", "days": "0", "dry_run": "false"}, "expect": "failed", "output": ["is a system folder"]},
    {"template": "wait-for-file", "what": "the file comes and gets its text",
     # In a session of its own, so it outlives the step that starts it; the step waits a
     # moment, or it ends before the job has left its process group.
     "prepare": f"rm -f {T}/flag; setsid sh -c 'sleep 3; echo starting > {T}/flag; sleep 2; echo ready >> {T}/flag' > /dev/null 2>&1 < /dev/null & sleep 1",
     "inputs": {"path": f"{T}/flag", "text": "^ready$", "tries": "20", "interval": "1"}, "output": ["isn't there", "is ready"]},
    {"template": "wait-for-file", "what": "gives up",
     "inputs": {"path": f"{T}/never", "tries": "2", "interval": "1"}, "expect": "failed", "output": ["Gave up after 2 tries"]},
    {"template": "wait-for-file", "what": "a size it doesn't reach",
     "inputs": {"path": f"{T}/flag", "size": "100000", "tries": "1"}, "expect": "failed", "output": ["of 100000 bytes"]},

    # Linux hosts
    {"template": "disk-space", "what": "below the limit",
     "inputs": {"limit": "100"}, "output": ["filesystem,size,used,free", "Every filesystem is below 100% used."]},
    {"template": "disk-space", "what": "over the limit",
     "inputs": {"limit": "0"}, "expect": "failed", "output": ["over the limit", "at or above 0% used"]},
    {"template": "disk-space", "what": "one mount point",
     "inputs": {"limit": "100", "mount": "/tmp"}, "output": ["Every filesystem is below"]},
    {"template": "host-facts", "what": "says what the host is",
     "inputs": {}, "output": ["kernel=", "architecture=", "operating system=", "memory="], "not_output": ["operating system=unknown"]},
    {"template": "restart-service", "needs": ["root", "systemd"], "what": "a service that comes back",
     "prepare": UNIT % ("ok", "/bin/sleep 100000") + " && systemctl start tpl-ok",
     "inputs": {"service": "tpl-ok", "wait": "1"}, "output": ["Restarted tpl-ok.", "tpl-ok is active."]},
    {"template": "restart-service", "needs": ["root", "systemd"], "what": "a service that doesn't",
     "prepare": UNIT % ("bad", "/bin/false"),
     "inputs": {"service": "tpl-bad", "wait": "1"}, "expect": "failed", "output": ["not active"]},
    {"template": "restart-service", "needs": ["root", "systemd"], "what": "no such unit",
     "inputs": {"service": "tpl-nope"}, "expect": "failed", "output": ["knows no unit tpl-nope"]},
    {"template": "restart-service", "what": "a host without systemd says so", "needs": ["apk"],
     "inputs": {"service": "nginx"}, "expect": "failed", "output": ["has no systemctl"]},
    {"template": "failed-units", "needs": ["root", "systemd"], "what": "lists the failed unit",
     "prepare": UNIT % ("bad", "/bin/false") + "; systemctl start tpl-bad; true",
     "inputs": {}, "expect": "failed", "output": ["== tpl-bad.service"]},
    {"template": "failed-units", "needs": ["root", "systemd"], "what": "only lists when asked",
     "inputs": {"fail": "false"}, "output": ["== tpl-bad.service"]},
    {"template": "failed-units", "needs": ["root", "systemd"], "what": "nothing failed",
     "prepare": "systemctl reset-failed; systemctl stop tpl-ok 2> /dev/null; rm -f /etc/systemd/system/tpl-*.service; systemctl daemon-reload",
     "inputs": {}, "output": ["No unit has failed."]},
    {"template": "install-package", "needs": ["root", "apt"], "what": "with apt",
     "inputs": {"packages": "tree"}, "output": ["tree ", "is installed."], "after": "command -v tree"},
    {"template": "install-package", "needs": ["root", "dnf"], "what": "with dnf",
     "inputs": {"packages": "tree"}, "output": ["tree 1.", "is installed."], "after": "command -v tree"},
    {"template": "install-package", "needs": ["root", "zypper"], "what": "with zypper",
     "inputs": {"packages": "tree"}, "output": ["tree ", "is installed."], "after": "command -v tree"},
    {"template": "install-package", "needs": ["root", "apk"], "what": "with apk",
     "inputs": {"packages": "tree"}, "output": ["tree-", "is installed."], "after": "command -v tree"},
    {"template": "install-package", "needs": ["root", "apk"], "what": "a package that doesn't exist",
     "inputs": {"packages": "no-such-package-xyz"}, "expect": "failed", "output": ["ended with code"]},
    {"template": "install-package", "what": "without root says so",
     "inputs": {"packages": "tree"}, "expect": "failed", "output": ["takes root"], "needs": ["notroot"]},
    {"template": "apply-updates", "needs": ["root", "apt"], "what": "a dry run with apt",
     "inputs": {}, "output": ["Reboot needed?"], "not_output": ["are up to date"]},
    {"template": "apply-updates", "needs": ["root", "dnf"], "what": "a dry run with dnf",
     "inputs": {}, "not_output": ["are up to date"]},
    {"template": "apply-updates", "needs": ["root", "zypper"], "what": "a dry run with zypper",
     "inputs": {}, "not_output": ["are up to date"]},
    {"template": "apply-updates", "needs": ["root", "zypper"], "what": "for real with zypper",
     "inputs": {"dry_run": "false"}, "output": ["The packages are up to date."]},
    {"template": "apply-updates", "needs": ["root", "apk"], "what": "a dry run with apk",
     "inputs": {}, "not_output": ["are up to date"]},
    {"template": "apply-updates", "needs": ["root", "apk"], "what": "for real with apk",
     "inputs": {"dry_run": "false"}, "output": ["The packages are up to date."]},
    {"template": "apply-updates", "needs": ["root", "apt"], "what": "for real with apt",
     "inputs": {"dry_run": "false"}, "output": ["The packages are up to date."]},
    {"template": "reboot-needed", "needs": ["root", "apt"], "what": "a reboot is waiting",
     "prepare": "touch /var/run/reboot-required && echo linux-image > /var/run/reboot-required.pkgs",
     "inputs": {}, "output": ["This host needs a reboot.", "Because of: linux-image"]},
    {"template": "reboot-needed", "needs": ["root", "apt"], "what": "fails the host when asked",
     "inputs": {"fail": "true"}, "expect": "failed", "output": ["This host needs a reboot."]},
    {"template": "reboot-needed", "needs": ["root", "apt"], "what": "none is waiting",
     "prepare": "rm -f /var/run/reboot-required /var/run/reboot-required.pkgs",
     "inputs": {"fail": "true"}, "output": ["No reboot is needed."]},
    {"template": "reboot-needed", "needs": ["apk"], "what": "can't tell on Alpine",
     "inputs": {}, "output": ["Can't tell here"]},
    {"template": "run-script-from-url", "needs": ["files"], "what": "runs it and shows its hash",
     "inputs": {"url": "{files}/hello.sh", "arguments": "one two"}, "output": ["No SHA-256 was given", "hello from the script: one two"]},
    {"template": "run-script-from-url", "needs": ["files"], "what": "the right hash",
     "inputs": {"url": "{files}/hello.sh", "sha256": "{hello_sha256}"}, "output": ["It matches the SHA-256 you gave.", "hello from the script"]},
    {"template": "run-script-from-url", "needs": ["files"], "what": "the wrong hash",
     "inputs": {"url": "{files}/hello.sh", "sha256": "0" * 64}, "expect": "failed", "output": ["the script isn't run"], "not_output": ["hello from the script"]},
    {"template": "run-script-from-url", "needs": ["files"], "what": "nothing at the URL",
     "inputs": {"url": "{files}/nope.sh"}, "expect": "failed", "output": ["Couldn't download"]},

    # Network
    {"template": "wait-for-port", "what": "a port that answers",
     "inputs": {"host": "{server_host}", "port": "{server_port}", "tries": "3", "interval": "1"}, "output": ["answers (try 1 of 3)."]},
    {"template": "wait-for-port", "what": "a port that doesn't",
     "inputs": {"host": "127.0.0.1", "port": "1", "tries": "2", "interval": "1"}, "expect": "failed", "output": ["Gave up after 2 tries"]},
    {"template": "wait-for-url", "what": "a URL that answers",
     "inputs": {"url": "http://{server_host}:{server_port}/healthz", "tries": "3", "interval": "1"}, "output": ["answers 200 (try 1 of 3)."]},
    {"template": "wait-for-url", "needs": ["curl"], "what": "another status than expected",
     "inputs": {"url": "http://{server_host}:{server_port}/api/v1/hosts", "tries": "2", "interval": "1"}, "expect": "failed", "output": ["answers 401, not 200"]},
    {"template": "wait-for-url", "needs": ["curl"], "what": "the status that is expected",
     "inputs": {"url": "http://{server_host}:{server_port}/api/v1/hosts", "status": "401", "tries": "2", "interval": "1"}, "output": ["answers 401 (try 1 of 2)."]},
    {"template": "wait-for-url", "what": "nothing answers",
     "inputs": {"url": "http://127.0.0.1:1/", "tries": "2", "interval": "1"}, "expect": "failed", "output": ["Gave up after 2 tries."]},

    # Certificates
    {"template": "site-certificate-expiry", "needs": ["openssl"], "what": "fine for the days asked",
     "prepare": f"mkdir -p {T}/tls && cd {T}/tls && (kill $(cat pid 2> /dev/null) 2> /dev/null; true) && openssl req -x509 -newkey rsa:2048 -nodes -keyout k.pem -out c.pem -days 10 -subj /CN=tpl.test > /dev/null 2>&1 && (setsid openssl s_server -accept 18443 -cert c.pem -key k.pem -www > /dev/null 2>&1 < /dev/null & echo $! > pid) && sleep 2",
     "inputs": {"host": "127.0.0.1", "port": "18443", "days": "5"}, "output": ["subject=", "tpl.test", "verdict=fine for more than 5 days"]},
    {"template": "site-certificate-expiry", "needs": ["openssl"], "what": "expires too soon",
     "inputs": {"host": "127.0.0.1", "port": "18443", "days": "30"}, "expect": "failed", "output": ["verdict=EXPIRES within 30 days"]},
    {"template": "site-certificate-expiry", "needs": ["openssl"], "what": "no TLS there",
     "prepare": f"kill $(cat {T}/tls/pid) && sleep 1",
     "inputs": {"host": "127.0.0.1", "port": "18443"}, "expect": "failed", "output": ["No certificate came back"]},
    {"template": "site-certificate-expiry", "what": "a host without openssl says so", "needs": ["noopenssl"],
     "inputs": {"host": "127.0.0.1"}, "expect": "failed", "output": ["has no openssl"]},
    {"template": "certificate-files-expiry", "needs": ["openssl"], "what": "a folder with one that ends soon",
     "prepare": f"rm -rf {T}/certs && mkdir -p {T}/certs && cd {T}/certs && openssl req -x509 -newkey rsa:2048 -nodes -keyout long.key -out long.pem -days 400 -subj '/CN=long.test/O=Acme, Inc' > /dev/null 2>&1 && openssl req -x509 -newkey rsa:2048 -nodes -keyout short.key -out short.crt -days 10 -subj /CN=short.test > /dev/null 2>&1",
     "inputs": {"path": f"{T}/certs", "days": "30"}, "expect": "failed", "output": ["file,subject,expires,verdict", "short.crt", "EXPIRES within 30 days", "1 of 2 certificate(s)"]},
    {"template": "certificate-files-expiry", "needs": ["openssl"], "what": "one file that is fine",
     "inputs": {"path": f"{T}/certs/long.pem", "days": "30"}, "output": ["All 1 certificate(s) are fine"]},
    {"template": "certificate-files-expiry", "needs": ["openssl"], "what": "a file that is a key",
     "inputs": {"path": f"{T}/certs/long.key"}, "expect": "failed", "output": ["No certificate was found"]},
    {"template": "show-certificate", "needs": ["openssl"], "what": "reads it",
     "inputs": {"path": f"{T}/certs/long.pem"}, "output": ["subject=", "long.test", "SHA-256 fingerprint=", "2048 bits", "state=valid today"],
     # The fingerprint the template shows is the one openssl gives for SHA-256: 32 bytes.
     "after": f"[ $(openssl x509 -noout -fingerprint -sha256 -in {T}/certs/long.pem | tr -cd ':' | wc -c) -eq 31 ]"},
    {"template": "show-certificate", "needs": ["openssl"], "what": "not a certificate",
     "inputs": {"path": f"{T}/certs/long.key"}, "expect": "failed", "output": ["holds no certificate"]},
    {"template": "install-certificate", "needs": ["openssl"], "what": "puts both in place and reloads",
     "prepare": f"rm -rf {T}/site && mkdir -p {T}/site && echo old > {T}/site/shop.pem",
     "inputs": {"certificate": {"name": "shop.pem", "content": cert("shop.acme.example")}, "key": {"name": "shop.key", "content": key("shop.acme.example")},
                "certificate_path": f"{T}/site/shop.pem", "key_path": f"{T}/site/shop.key", "reload": f"touch {T}/site/reloaded"},
     "output": ["belong together", "Kept the old", "Wrote"],
     "after": f"openssl x509 -noout -subject -in {T}/site/shop.pem | grep -q shop.acme.example && ls -l {T}/site/shop.key | grep -q '^-rw-------' && [ -f {T}/site/reloaded ] && grep -q old {T}/site/shop.pem.before-*"},
    {"template": "install-certificate", "needs": ["openssl"], "what": "the same files again change nothing",
     "inputs": {"certificate": {"name": "shop.pem", "content": cert("shop.acme.example")}, "key": {"name": "shop.key", "content": key("shop.acme.example")},
                "certificate_path": f"{T}/site/shop.pem", "key_path": f"{T}/site/shop.key"},
     "output": ["is already this file"], "not_output": ["Running:"]},
    {"template": "install-certificate", "needs": ["openssl"], "what": "a key of another certificate",
     "inputs": {"certificate": {"name": "shop.pem", "content": cert("shop.acme.example")}, "key": {"name": "other.key", "content": key("other.acme.example")},
                "certificate_path": f"{T}/site/x.pem", "key_path": f"{T}/site/x.key"},
     "expect": "failed", "output": ["is not the key of this certificate"], "after": f"[ ! -e {T}/site/x.pem ] && [ ! -e {T}/site/x.key ]"},

    # Java keystores
    {"template": "keystore-create", "needs": ["java"], "what": "a key pair and a request",
     "prepare": f"rm -rf {T}/ks && mkdir -p {T}/ks",
     "inputs": {**KS, "alias": "shop", "common_name": "shop.acme.example", "other_names": "www.acme.example, 10.0.0.5", "organization": "Acme, Inc", "country": "de", "request": f"{T}/ks/shop.csr"},
     "output": ["Created shop in", "Wrote the certificate request", "PrivateKeyEntry"], "not_output": ["changeit-123"],
     "after": f"grep -q 'BEGIN NEW CERTIFICATE REQUEST' {T}/ks/shop.csr && keytool -list -v -keystore {T}/ks/store.p12 -storepass changeit-123 | grep -q 'IPAddress: 10.0.0.5'"},
    {"template": "keystore-create", "needs": ["java"], "what": "the alias is taken",
     "inputs": {**KS, "alias": "shop", "common_name": "x"}, "expect": "failed", "output": ["already has an entry shop"]},
    {"template": "keystore-list", "needs": ["java"], "what": "every entry",
     "inputs": dict(KS), "output": ["shop", "PrivateKeyEntry"], "not_output": ["changeit-123"]},
    {"template": "keystore-list", "needs": ["java"], "what": "a wrong password",
     "inputs": {**KS, "password": "wrong-password"}, "expect": "failed"},
    {"template": "keystore-expiry", "needs": ["java", "openssl"], "what": "fine for 30 days",
     "inputs": {**KS, "days": "30"}, "output": ["alias,subject,expires,verdict", "All 1 certificate(s) are fine"]},
    {"template": "keystore-expiry", "needs": ["java", "openssl"], "what": "not for 400",
     "inputs": {**KS, "days": "400"}, "expect": "failed", "output": ["EXPIRES within 400 days"]},
    {"template": "keystore-import", "needs": ["java"], "what": "a trusted certificate",
     "inputs": {**KS, "certificate": {"name": "ca.pem", "content": cert("Acme Root CA")}, "alias": "acme-ca"}, "output": ["trustedCertEntry"],
     "after": f"ls {T}/ks/store.p12.before-*"},
    {"template": "keystore-import", "needs": ["java"], "what": "the alias is taken",
     "inputs": {**KS, "certificate": {"name": "ca.pem", "content": cert("Acme Root CA 2")}, "alias": "acme-ca"}, "expect": "failed", "output": ["already has a trusted certificate under acme-ca"]},
    {"template": "keystore-import", "needs": ["java"], "what": "replaced when asked",
     "inputs": {**KS, "certificate": {"name": "ca.pem", "content": cert("Acme Root CA 2")}, "alias": "acme-ca", "replace": "true"}, "output": ["Removed the old acme-ca.", "trustedCertEntry"]},
    {"template": "keystore-import", "needs": ["java"], "what": "a keystore that isn't there is created",
     "inputs": {"keystore": f"{T}/ks/trust.p12", "password": "changeit-123", "certificate": {"name": "ca.pem", "content": cert("Acme Root CA")}, "alias": "acme-ca"}, "output": ["keytool creates it", "trustedCertEntry"]},
    {"template": "keystore-remove-entry", "needs": ["java"], "what": "removes it",
     "inputs": {**KS, "alias": "acme-ca"}, "output": ["Removed acme-ca."]},
    {"template": "keystore-remove-entry", "needs": ["java"], "what": "an alias that isn't there",
     "inputs": {**KS, "alias": "acme-ca"}, "output": ["has no entry acme-ca"]},

    # Amazon S3, against moto
    {"template": "s3-bucket", "needs": ["aws"], "what": "creates a bucket",
     "prepare": AWS, "inputs": {**S3, "bucket": "tpl-{host}"}, "output": ["make_bucket: tpl-{host}"]},
    {"template": "s3-copy", "needs": ["aws"], "what": "a dry run copies nothing",
     "inputs": {**S3, "source": f"{T}/s3/a.log", "destination": "s3://tpl-{host}/logs/", "dry_run": "true"}, "output": ["(dryrun) upload:", "Dry run: nothing was copied."]},
    {"template": "s3-copy", "needs": ["aws"], "what": "a folder, only the logs",
     "inputs": {**S3, "source": f"{T}/s3", "destination": "s3://tpl-{host}/logs/", "folder": "true", "only": "*.log"}, "output": ["upload:", "a.log", "Done."], "not_output": ["b.tmp"]},
    {"template": "s3-list", "needs": ["aws"], "what": "everything under a prefix",
     "inputs": {**S3, "location": "s3://tpl-{host}/", "everything": "true"}, "output": ["logs/a.log", "Total Objects: 1"]},
    {"template": "s3-list", "needs": ["aws"], "what": "the buckets",
     "inputs": dict(S3), "output": ["tpl-{host}"]},
    {"template": "s3-sync", "needs": ["aws"], "what": "a dry run shows what would happen",
     "inputs": {**S3, "source": f"{T}/s3", "destination": "s3://tpl-{host}/sync/"}, "output": ["(dryrun) upload:", "Dry run: nothing was changed."]},
    {"template": "s3-sync", "needs": ["aws"], "what": "for real, without the temporary files",
     "inputs": {**S3, "source": f"{T}/s3", "destination": "s3://tpl-{host}/sync/", "except": "*.tmp", "dry_run": "false"}, "output": ["a.log", "In sync."], "not_output": ["b.tmp"]},
    {"template": "s3-copy", "needs": ["aws"], "what": "a move back to the host",
     "inputs": {**S3, "source": "s3://tpl-{host}/sync/a.log", "destination": f"{T}/s3/back.log", "move": "true"}, "output": ["move:"], "after": f"grep -q one {T}/s3/back.log"},
    {"template": "s3-delete", "needs": ["aws"], "what": "a dry run deletes nothing",
     "inputs": {**S3, "location": "s3://tpl-{host}/logs/", "everything": "true"}, "output": ["(dryrun) delete:", "Dry run: nothing was deleted."]},
    {"template": "s3-bucket", "needs": ["aws"], "what": "a bucket with objects stays",
     "inputs": {**S3, "bucket": "tpl-{host}", "action": "remove"}, "expect": "failed", "output": ["isn't removed unless you ask"]},
    {"template": "s3-delete", "needs": ["aws"], "what": "deletes under the prefix",
     "inputs": {**S3, "location": "s3://tpl-{host}/logs/", "everything": "true", "dry_run": "false"}, "output": ["delete: s3://tpl-{host}/logs/a.log", "Deleted."]},
    {"template": "s3-bucket", "needs": ["aws"], "what": "removes an empty bucket",
     "inputs": {**S3, "bucket": "tpl-{host}", "action": "remove"}, "output": ["remove_bucket: tpl-{host}"]},
    {"template": "s3-bucket", "needs": ["aws"], "what": "removes a bucket with what it holds",
     "prepare": f"export AWS_SHARED_CREDENTIALS_FILE=/root/.aws/credentials; aws --endpoint-url {{moto}} --region us-east-1 s3 mb s3://tpl-full-{{host}} && aws --endpoint-url {{moto}} --region us-east-1 s3 cp {T}/s3/a.log s3://tpl-full-{{host}}/a.log",
     "inputs": {**S3, "bucket": "tpl-full-{host}", "action": "remove", "with_contents": "true"}, "output": ["remove_bucket: tpl-full-{host}"]},
    {"template": "s3-list", "what": "a host without the aws program says so", "needs": ["noaws"],
     "inputs": {}, "expect": "failed", "output": ["has no aws program"]},

    # Puppet
    {"template": "puppet-apply", "needs": ["puppet"], "what": "a dry run changes nothing",
     "prepare": f"mkdir -p {T} && rm -f {T}/puppet.txt",
     "inputs": {"manifest": {"name": "site.pp", "content": MANIFEST}, "noop": "true"}, "output": ["Changes would be made."], "after": f"[ ! -e {T}/puppet.txt ]"},
    {"template": "puppet-apply", "needs": ["puppet"], "what": "applies the manifest",
     "inputs": {"manifest": {"name": "site.pp", "content": MANIFEST}}, "output": ["Changes were made."], "after": f"grep -q 'from puppet' {T}/puppet.txt"},
    {"template": "puppet-apply", "needs": ["puppet"], "what": "a second time changes nothing",
     "inputs": {"manifest": {"name": "site.pp", "content": MANIFEST}}, "output": ["Nothing had to change."]},
    {"template": "puppet-apply", "needs": ["puppet"], "what": "a manifest with a mistake",
     "inputs": {"manifest": {"name": "site.pp", "content": b"file { '/tmp/tpl/x': ensure => "}}, "expect": "failed"},
    {"template": "puppet-apply", "what": "no manifest given",
     "inputs": {}, "expect": "failed", "output": ["Give a manifest"]},

    # Ansible
    {"template": "ansible-local-playbook", "needs": ["ansible"], "what": "a check changes nothing",
     "prepare": f"mkdir -p {T} && rm -f {T}/ansible.txt",
     "inputs": {"playbook": {"name": "site.yml", "content": PLAYBOOK}, "check": "true"}, "output": ["changed=1"], "after": f"[ ! -e {T}/ansible.txt ]"},
    {"template": "ansible-local-playbook", "needs": ["ansible"], "what": "runs it with a variable",
     "inputs": {"playbook": {"name": "site.yml", "content": PLAYBOOK}, "variables": "greeting=good-morning"}, "output": ["changed=1", "failed=0"], "after": f"grep -q 'from ansible, good-morning' {T}/ansible.txt"},
    {"template": "ansible-local-playbook", "needs": ["ansible"], "what": "a playbook that fails",
     "inputs": {"playbook": {"name": "site.yml", "content": b"- hosts: localhost\n  gather_facts: false\n  tasks:\n    - ansible.builtin.command: /bin/false\n"}}, "expect": "failed", "output": ["failed=1"]},
    {"template": "ansible-local-playbook", "what": "a host without Ansible says so", "needs": ["noansible"],
     "inputs": {"playbook": {"name": "site.yml", "content": PLAYBOOK}}, "expect": "failed", "output": ["has no ansible-playbook"]},

    # Docker
    {"template": "docker-containers", "what": "a host without Docker says so", "needs": ["nodocker"],
     "inputs": {}, "expect": "failed", "output": ["has no docker program"]},
    {"template": "docker-deploy-container", "needs": ["docker"], "what": "a first container",
     "prepare": "docker rm -f web web-previous idle talker > /dev/null 2>&1; true",
     "inputs": {"name": "web", "image": "busybox:1.36", "command": "sleep 3600", "wait": "2"},
     "output": ["There is no container web yet.", "Started web from busybox:1.36.", "web is running."], "after": "docker ps | grep -q 'busybox:1.36'"},
    {"template": "docker-deploy-container", "needs": ["docker"], "what": "a new image replaces it and the old one is kept",
     "inputs": {"name": "web", "image": "busybox:1.37", "command": "sleep 3600", "wait": "2"},
     "output": ["(image busybox:1.36) is stopped and kept as web-previous", "web is running.", "The old container is kept, stopped, as web-previous."],
     "after": "docker ps | grep -q 'busybox:1.37' && docker ps --all --filter status=exited | grep -q web-previous"},
    {"template": "docker-deploy-container", "needs": ["docker"], "what": "an image that can't be pulled changes nothing",
     "inputs": {"name": "web", "image": "registry.invalid/nope:1"}, "expect": "failed",
     "output": ["couldn't be pulled. Nothing was changed."], "after": "docker ps | grep -q 'busybox:1.37'"},
    {"template": "docker-deploy-container", "needs": ["docker"], "what": "a container that doesn't stay up brings the old one back",
     "inputs": {"name": "web", "image": "busybox:1.36", "command": "false", "restart": "no", "wait": "2"}, "expect": "failed",
     "output": ["web is exited after 2 seconds, not running.", "The old container is running again."], "after": "docker ps | grep web | grep -q 'busybox:1.37'"},
    {"template": "docker-deploy-container", "needs": ["docker"], "what": "ports, an option, and no old container kept",
     "inputs": {"name": "web", "image": "busybox:1.36", "command": "sleep 3600", "ports": "18080:80", "options": "--env SHOP=open --label team=shop", "keep_previous": "false", "wait": "2"},
     "output": ["web is running.", "The old container is removed."],
     "after": "docker ps | grep web | grep -q '18080->80' && docker exec web sh -c 'test \"$SHOP\" = open' && ! docker ps --all | grep -q web-previous"},
    {"template": "docker-containers", "needs": ["docker"], "what": "the running ones as a table",
     "prepare": "docker rm -f idle > /dev/null 2>&1; docker create --name idle busybox:1.36 true > /dev/null",
     "inputs": {}, "output": ["name,image,state,status,ports", "\"web\",\"busybox:1.36\",\"running\""], "not_output": ["idle"]},
    {"template": "docker-containers", "needs": ["docker"], "what": "stopped ones too, by a part of the name",
     "inputs": {"all": "true", "name": "idl"}, "output": ["\"idle\",\"busybox:1.36\",\"created\""], "not_output": ["\"web\""]},
    {"template": "docker-check-containers", "needs": ["docker"], "what": "a container that runs",
     "inputs": {"names": "web"}, "output": ["web,running,-,0,fine", "The container is running."]},
    {"template": "docker-check-containers", "needs": ["docker"], "what": "one of two is down, one isn't there",
     "inputs": {"names": "web idle nope"}, "expect": "failed", "output": ["idle,created,-,0,not running", "nope,missing,-,-,there is no such container", "Containers that need a look: 2 of 3."]},
    {"template": "docker-check-containers", "needs": ["docker"], "what": "without names, only what Docker is told to keep running",
     "inputs": {}, "output": ["The container is running."], "not_output": ["idle"]},
    {"template": "docker-restart-container", "needs": ["docker"], "what": "restarts and checks",
     "inputs": {"names": "web", "wait": "2"}, "output": ["Restarted web.", "web is running."]},
    {"template": "docker-restart-container", "needs": ["docker"], "what": "a name that isn't there restarts nothing",
     "inputs": {"names": "web nope"}, "expect": "failed", "output": ["There is no container nope on this host. Nothing was restarted."]},
    {"template": "docker-container-logs", "needs": ["docker"], "what": "the last lines",
     "prepare": "docker rm -f talker > /dev/null 2>&1; docker run --detach --name talker busybox:1.36 sh -c 'echo hello from the talker; echo and a second line; sleep 3600' > /dev/null; sleep 1",
     "inputs": {"name": "talker", "lines": "1"}, "output": ["talker is running since", "and a second line"], "not_output": ["hello from the talker"]},
    {"template": "docker-container-logs", "needs": ["docker"], "what": "no such container",
     "inputs": {"name": "nope"}, "expect": "failed", "output": ["There is no container nope on this host."]},
    {"template": "docker-exec", "needs": ["docker"], "what": "a command inside",
     "inputs": {"name": "talker", "command": "echo \"inside as $(id -un)\"; ls /proc/1/cmdline"}, "output": ["inside as root", "/proc/1/cmdline"]},
    {"template": "docker-exec", "needs": ["docker"], "what": "a command that fails fails the host",
     "inputs": {"name": "talker", "command": "echo before; exit 4"}, "expect": "failed", "output": ["before"]},
    {"template": "docker-exec", "needs": ["docker"], "what": "a container that isn't running",
     "inputs": {"name": "idle", "command": "true"}, "expect": "failed", "output": ["The container idle is created, not running"]},
    {"template": "docker-prune", "needs": ["docker"], "what": "a dry run removes nothing",
     "inputs": {}, "output": ["Stopped containers that would be removed:", "idle (busybox:1.36", "Dry run: nothing was removed."], "after": "docker ps --all | grep -q idle"},
    {"template": "docker-prune", "needs": ["docker"], "what": "for real, with every unused image",
     "prepare": "docker pull --quiet busybox:1.35 > /dev/null",
     "inputs": {"dry_run": "false", "all_images": "true"}, "output": ["What Docker takes now:"],
     "after": "! docker ps --all | grep -q idle && ! docker images | grep -q '1.35' && docker ps | grep -q web"},
    {"template": "docker-compose-up", "needs": ["docker"], "what": "brings a project up",
     "prepare": COMPOSE,
     "inputs": {"folder": f"{T}/shop", "wait": "3"}, "output": ["The project is up: 2 containers."], "after": f"cd {T}/shop && docker compose ps | grep -q web"},
    {"template": "docker-compose-up", "needs": ["docker"], "what": "a service that crashes fails the host",
     "prepare": COMPOSE_BAD,
     "inputs": {"folder": f"{T}/shop", "wait": "3"}, "expect": "failed", "output": ["the worker gives up", "(exit code 3), not running.", "Containers of the project that aren't running: 1 of 2."]},
    {"template": "docker-compose-up", "needs": ["docker"], "what": "a compose file with a mistake changes nothing",
     "prepare": f"printf 'services: [\\n' > {T}/shop/compose.yaml",
     "inputs": {"folder": f"{T}/shop"}, "expect": "failed", "output": ["has a mistake. Nothing was changed."], "after": f"cd {T}/shop && docker compose down > /dev/null 2>&1; true"},
    {"template": "docker-compose-up", "needs": ["docker"], "what": "a folder without a compose file",
     "prepare": f"mkdir -p {T}/empty",
     "inputs": {"folder": f"{T}/empty"}, "expect": "failed", "output": ["has no compose file"]},

    # Kubernetes with kubectl and helm
    {"template": "kubectl-cluster-health", "what": "a host without kubectl says so", "needs": ["nokubectl"],
     "inputs": {}, "expect": "failed", "output": ["has no kubectl"]},
    {"template": "helm-upgrade", "what": "a host without helm says so", "needs": ["nokubectl"],
     "inputs": {"release": "shop", "chart": "/tmp/chart"}, "expect": "failed", "output": ["has no helm"]},
    {"template": "kubectl-apply", "needs": ["kubectl"], "what": "applies a folder and waits for the rollout",
     "prepare": KC + "kubectl delete namespace tpl tpl-helm --ignore-not-found --wait=true > /dev/null 2>&1; " + k8s_manifest(),
     "inputs": {"path": f"{T}/k8s"}, "output": ["deployment.apps/web created", "successfully rolled out", "Applied."]},
    {"template": "kubectl-apply", "needs": ["kubectl"], "what": "a dry run changes nothing",
     "prepare": k8s_manifest(replicas=3),
     "inputs": {"path": f"{T}/k8s/web.yaml", "dry_run": "true"}, "output": ["deployment.apps/web configured (server dry run)", "nothing was changed."],
     "after": KC + "[ \"$(kubectl --namespace tpl get deployment web --output jsonpath='{.spec.replicas}')\" = 1 ]"},
    {"template": "kubectl-apply", "needs": ["kubectl"], "what": "a rollout that doesn't finish fails",
     "prepare": k8s_manifest(image="registry.invalid/nope:1"),
     "inputs": {"path": f"{T}/k8s/web.yaml", "wait": "15"}, "expect": "failed", "output": ["A rollout didn't finish in 15 seconds."]},
    {"template": "kubectl-apply", "needs": ["kubectl"], "what": "a file that isn't there",
     "inputs": {"path": f"{T}/k8s/nope.yaml"}, "expect": "failed", "output": ["There is no"]},
    {"template": "kubectl-apply", "needs": ["kubectl"], "what": "a kubeconfig that isn't there",
     "inputs": {"path": f"{T}/k8s", "kubeconfig": "/nope/config"}, "expect": "failed", "output": ["No kubeconfig file was found on this host at /nope/config."]},
    {"template": "kubectl-restart", "needs": ["kubectl"], "what": "restarts and waits",
     "prepare": k8s_manifest() + " && " + KC + f"kubectl apply --filename {T}/k8s/web.yaml > /dev/null && kubectl --namespace tpl rollout status deployment/web --timeout 120s > /dev/null",
     "inputs": {"name": "web", "namespace": "tpl"}, "output": ["deployment.apps/web restarted", "deployment/web is restarted and ready."]},
    {"template": "kubectl-restart", "needs": ["kubectl"], "what": "a workload that isn't there",
     "inputs": {"name": "nope", "namespace": "tpl"}, "expect": "failed", "output": ["There is no deployment called nope in the namespace tpl"]},
    {"template": "kubectl-cluster-health", "needs": ["kubectl"], "what": "a namespace where all is well",
     "prepare": KC + "kubectl --namespace tpl wait --for=delete pod --field-selector=status.phase!=Running --timeout=60s > /dev/null 2>&1; sleep 3",
     "inputs": {"namespace": "tpl"}, "output": ["Nodes: 1. Pods in the namespace tpl: 1.", "Every node is ready.", "Every pod is running."]},
    {"template": "kubectl-cluster-health", "needs": ["kubectl"], "what": "a pod that can't start fails it",
     "prepare": KC + "kubectl --namespace tpl run broken --image=registry.invalid/nope:1 --restart=Never > /dev/null && sleep 8",
     "inputs": {}, "expect": "failed", "output": ["namespace,pod,ready,status,restarts", "tpl,broken,0/1,", "Pods that aren't running or aren't ready: 1.", "Every node is ready."],
     "after": KC + "kubectl --namespace tpl delete pod broken --wait=true > /dev/null"},
    {"template": "helm-upgrade", "needs": ["kubectl"], "what": "installs a chart",
     "prepare": CHART,
     "inputs": {"release": "shop", "chart": f"{T}/chart", "namespace": "tpl-helm"}, "output": ["STATUS: deployed", "Install complete"],
     "after": KC + "[ \"$(kubectl --namespace tpl-helm get configmap shop-greeting --output jsonpath='{.data.greeting}')\" = hello ]"},
    {"template": "helm-upgrade", "needs": ["kubectl"], "what": "upgrades it with a value",
     "inputs": {"release": "shop", "chart": f"{T}/chart", "namespace": "tpl-helm", "set": "greeting=good-morning"}, "output": ["Upgrade complete"],
     "after": KC + "[ \"$(kubectl --namespace tpl-helm get configmap shop-greeting --output jsonpath='{.data.greeting}')\" = good-morning ]"},
    {"template": "helm-upgrade", "needs": ["kubectl"], "what": "a dry run changes nothing",
     "inputs": {"release": "shop", "chart": f"{T}/chart", "namespace": "tpl-helm", "set": "greeting=never", "dry_run": "true"}, "output": ["greeting: never", "Dry run: nothing was changed."],
     "after": KC + "[ \"$(kubectl --namespace tpl-helm get configmap shop-greeting --output jsonpath='{.data.greeting}')\" = good-morning ]"},
    {"template": "helm-upgrade", "needs": ["kubectl"], "what": "a chart that isn't there",
     "inputs": {"release": "shop", "chart": f"{T}/no-chart", "namespace": "tpl-helm"}, "expect": "failed", "output": ["wasn't upgraded"]},
]
