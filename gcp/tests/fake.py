#!/usr/bin/env python3
"""A stand-in for Google, for the plugin's test: the sign-in that gives tokens, the
Compute Engine API's list of instances, and the metadata service of a VM.

Usage: fake.py <port> <public key .pem> <log file>

A service account's request for a token is a JWT; its signature is checked with the
public key, using the openssl program, and its claims are checked too. Each API request
is written to the log, so the test can see what the plugin asked for.
"""
import base64, http.server, json, subprocess, sys, tempfile, time, urllib.parse

PORT, PUBLIC_KEY, LOG = int(sys.argv[1]), sys.argv[2], sys.argv[3]
SA_TOKEN, USER_TOKEN, VM_TOKEN = "token-of-the-service-account", "token-of-the-person", "token-of-the-vm"
BASE = f"http://127.0.0.1:{PORT}"


def instance(project, zone, name, status="RUNNING", labels=None, tags=None, ip="10.132.0.5", external=None, hostname=None):
    nic = {"networkIP": ip, "network": f"{BASE}/compute/v1/projects/{project}/global/networks/default",
           "subnetwork": f"{BASE}/compute/v1/projects/{project}/regions/{zone[:-2]}/subnetworks/apps"}
    if external:
        nic["accessConfigs"] = [{"name": "External NAT", "natIP": external}]
    out = {"id": str(sum(map(ord, project + zone + name)) * 1000003), "name": name, "status": status,
           "zone": f"{BASE}/compute/v1/projects/{project}/zones/{zone}",
           "machineType": f"{BASE}/compute/v1/projects/{project}/zones/{zone}/machineTypes/e2-small",
           "labels": labels or {}, "tags": {"items": tags or []}, "networkInterfaces": [nic],
           "cpuPlatform": "Intel Broadwell", "creationTimestamp": "2026-11-02T09:15:00.000-08:00", "scheduling": {"provisioningModel": "STANDARD"}}
    if hostname:
        out["hostname"] = hostname
    return out


# What the made-up projects hold, in pages.
PROJECTS = {
    "acme-prod": [
        {"zones/europe-west1-b": {"instances": [
            instance("acme-prod", "europe-west1-b", "web-1", labels={"role": "web,api", "env": "prod", "opskills-ssh-user": "deploy"}, tags=["http-server"], external="203.0.113.20"),
            instance("acme-prod", "europe-west1-b", "web-2", labels={"role": "web", "env": "prod"}, ip="10.132.0.6"),
        ]}, "zones/europe-west1-c": {"warning": {"code": "NO_RESULTS_ON_PAGE", "message": "No results for the scope 'zones/europe-west1-c'."}}},
        {"zones/us-east1-c": {"instances": [
            instance("acme-prod", "us-east1-c", "web-1", labels={"role": "web", "env": "prod"}, ip="10.142.0.9"),
            instance("acme-prod", "us-east1-c", "db-1", status="TERMINATED", labels={"role": "db", "env": "prod"}, ip="10.142.0.10", hostname="db-1.acme.example"),
        ]}},
    ],
    "acme-stage": [
        {"zones/europe-west1-b": {"instances": [instance("acme-stage", "europe-west1-b", "stage-1", labels={"env": "stage"}, ip="10.200.0.2")]}},
    ],
}


def jwt_problem(assertion):
    """What is wrong with a service account's request for a token; None when it is fine."""
    try:
        head, body, signature = assertion.split(".")
        pad = lambda s: s + "=" * (-len(s) % 4)
        claims = json.loads(base64.urlsafe_b64decode(pad(body)))
        header = json.loads(base64.urlsafe_b64decode(pad(head)))
        now = time.time()
        if header != {"alg": "RS256", "typ": "JWT"}:
            return "the header isn't RS256"
        if claims.get("iss") != "opskills@acme-prod.iam.gserviceaccount.com" or claims.get("aud") != f"{BASE}/token":
            return f"wrong iss or aud: {claims}"
        if claims.get("scope") != "https://www.googleapis.com/auth/compute.readonly":
            return f"wrong scope: {claims.get('scope')}"
        if not (now - 60 <= claims.get("iat", 0) <= now + 60 and claims.get("exp", 0) - claims.get("iat", 0) <= 3600):
            return "wrong times"
        with tempfile.NamedTemporaryFile() as sig, tempfile.NamedTemporaryFile() as data:
            sig.write(base64.urlsafe_b64decode(pad(signature)))
            sig.flush()
            data.write(f"{head}.{body}".encode())
            data.flush()
            checked = subprocess.run(["openssl", "dgst", "-sha256", "-verify", PUBLIC_KEY, "-signature", sig.name, data.name], capture_output=True, text=True)
        return None if checked.returncode == 0 else "the signature doesn't verify"
    except Exception as e:  # noqa: BLE001
        return f"not a JWT: {e}"


class Handler(http.server.BaseHTTPRequestHandler):
    def answer(self, status, body, kind="application/json"):
        data = body.encode() if isinstance(body, str) else json.dumps(body).encode()
        self.send_response(status)
        self.send_header("content-type", kind)
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_POST(self):
        form = urllib.parse.parse_qs(self.rfile.read(int(self.headers.get("content-length") or 0)).decode())
        one = lambda k: (form.get(k) or [""])[0]
        if self.path != "/token":
            return self.answer(404, {"error": "not_found"})
        if one("grant_type") == "urn:ietf:params:oauth:grant-type:jwt-bearer":
            problem = jwt_problem(one("assertion"))
            if problem:
                return self.answer(400, {"error": "invalid_grant", "error_description": f"Invalid JWT Signature. ({problem})"})
            return self.answer(200, {"access_token": SA_TOKEN, "expires_in": 3599, "token_type": "Bearer"})
        if one("grant_type") == "refresh_token":
            if (one("client_id"), one("client_secret"), one("refresh_token")) != ("client-1", "client-secret-1", "refresh-1"):
                return self.answer(400, {"error": "invalid_grant", "error_description": "Token has been expired or revoked."})
            return self.answer(200, {"access_token": USER_TOKEN, "expires_in": 3599, "token_type": "Bearer"})
        self.answer(400, {"error": "unsupported_grant_type"})

    def do_GET(self):
        url = urllib.parse.urlparse(self.path)
        query = urllib.parse.parse_qs(url.query)
        if url.path.startswith("/computeMetadata/v1/"):
            if self.headers.get("Metadata-Flavor") != "Google":
                return self.answer(403, "Missing Metadata-Flavor:Google header.", "text/plain")
            if url.path.endswith("/instance/service-accounts/default/token"):
                return self.answer(200, {"access_token": VM_TOKEN, "expires_in": 3599, "token_type": "Bearer"})
            if url.path.endswith("/project/project-id"):
                return self.answer(200, "acme-stage", "text/plain")
            return self.answer(404, "not found", "text/plain")
        parts = url.path.strip("/").split("/")
        if len(parts) == 6 and parts[:3] == ["compute", "v1", "projects"] and parts[4:] == ["aggregated", "instances"]:
            project = parts[3]
            token = (self.headers.get("authorization") or "").removeprefix("Bearer ")
            with open(LOG, "a") as log:
                log.write(json.dumps({"project": project, "token": token, "filter": (query.get("filter") or [""])[0], "page": (query.get("pageToken") or [""])[0]}) + "\n")
            if token not in (SA_TOKEN, USER_TOKEN, VM_TOKEN):
                return self.answer(401, {"error": {"code": 401, "message": "Request had invalid authentication credentials."}})
            if project == "acme-noapi":
                return self.answer(403, {"error": {"code": 403, "message": "Compute Engine API has not been used in project acme-noapi before or it is disabled. Enable it by visiting the console then retry."}})
            if project not in PROJECTS:
                return self.answer(404, {"error": {"code": 404, "message": f"The resource 'projects/{project}' was not found"}})
            pages = PROJECTS[project]
            n = int((query.get("pageToken") or ["0"])[0])
            body = {"kind": "compute#instanceAggregatedList", "items": pages[n]}
            if n + 1 < len(pages):
                body["nextPageToken"] = str(n + 1)
            return self.answer(200, body)
        self.answer(404, {"error": {"code": 404, "message": "Not Found"}})

    def log_message(self, *args):
        pass


http.server.ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
