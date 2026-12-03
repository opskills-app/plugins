#!/usr/bin/env python3
"""A stand-in for Azure, for the plugin's test: Microsoft's sign-in, the identity
services of a VM and of an app service, and the Resource Manager's lists of
subscriptions, virtual machines, network interfaces and public addresses.

Usage: fake.py <port> <log file>

Each request is written to the log, so the test can see what the plugin asked for.
"""
import http.server, json, sys, threading, urllib.parse

PORT, LOG = int(sys.argv[1]), sys.argv[2]
BASE = f"http://127.0.0.1:{PORT}"
APP, OTHER, POD, VM, IDENTITY, APP_SERVICE = "token-of-the-app", "token-of-the-other-app", "token-of-the-pod", "token-of-the-vm", "token-of-the-identity", "token-of-the-app-service"
PROD, STAGE, OLD, DENIED, ODD = (f"{n}{n}{n}{n}{n}{n}{n}{n}-{n}{n}{n}{n}-4{n}{n}{n}-8{n}{n}{n}-{n * 12}" for n in "12345")
SUBSCRIPTIONS = {PROD: ("Acme production", "Enabled"), STAGE: ("Acme staging", "Enabled"), OLD: ("Old", "Disabled"), DENIED: ("Acme denied", "Enabled"), ODD: ("Acme odd", "Enabled")}
# Which subscriptions each identity can see.
SEES = {APP: [PROD, STAGE, OLD], POD: [PROD, STAGE, OLD], OTHER: [PROD, DENIED, ODD], VM: [STAGE], IDENTITY: [STAGE], APP_SERVICE: [STAGE]}
lock = threading.Lock()
busy_once = {"left": 1}


def rid(sub, group, kind, name):
    return f"/subscriptions/{sub}/resourceGroups/{group}/providers/{kind}/{name}"


def vm(sub, group, name, location, state="running", tags=None, ip="10.1.0.4", public=None, fqdn=None, computer=None, os="Linux", zone=None):
    """A machine with its status, its network interface and, when it has one, its public address."""
    nic_id = rid(sub, group, "Microsoft.Network/networkInterfaces", f"{name}-nic")
    config = {"name": "ipconfig1", "properties": {"privateIPAddress": ip, "primary": True, "privateIPAddressVersion": "IPv4",
                                                  "subnet": {"id": rid(sub, group, "Microsoft.Network/virtualNetworks", f"{group}-net/subnets/apps")}}}
    addresses = []
    if public:
        ip_id = rid(sub, group, "Microsoft.Network/publicIPAddresses", f"{name}-ip")
        # The interface names the address in another case than the address's own list does.
        config["properties"]["publicIPAddress"] = {"id": ip_id.replace("/resourceGroups/", "/resourcegroups/")}
        properties = {"ipAddress": public, "publicIPAllocationMethod": "Static"}
        if fqdn:
            properties["dnsSettings"] = {"domainNameLabel": fqdn.split(".")[0], "fqdn": fqdn}
        addresses.append({"id": ip_id, "name": f"{name}-ip", "location": location, "properties": properties})
    # The lists of machines write the resource group in capitals, as Azure's do.
    machine = {"id": rid(sub, group.upper(), "Microsoft.Compute/virtualMachines", name), "name": name, "type": "Microsoft.Compute/virtualMachines", "location": location, "tags": tags or {},
               "properties": {"vmId": f"0b0f0e1c-0000-4000-8000-{sum(map(ord, sub + group + name)):012d}", "provisioningState": "Succeeded", "timeCreated": "2026-11-02T09:15:00.1234567+00:00",
                              "hardwareProfile": {"vmSize": "Standard_B1s"},
                              "storageProfile": {"imageReference": {"publisher": "Canonical", "offer": "ubuntu-24_04-lts", "sku": "server", "version": "latest"} if os == "Linux" else
                                                 {"publisher": "MicrosoftWindowsServer", "offer": "WindowsServer", "sku": "2025-datacenter-g2", "version": "latest"}, "osDisk": {"osType": os}},
                              "osProfile": {"computerName": computer or name, "adminUsername": "azureuser"},
                              "networkProfile": {"networkInterfaces": [{"id": nic_id}]}}}
    if zone:
        machine["zones"] = [zone]
    view = {"statuses": [{"code": "ProvisioningState/succeeded", "level": "Info", "displayStatus": "Provisioning succeeded"}, {"code": f"PowerState/{state}", "level": "Info", "displayStatus": f"VM {state}"}]}
    status = {"id": rid(sub, group.upper(), "Microsoft.Compute/virtualMachines", name), "name": name, "location": location, "properties": {"instanceView": view}}
    nic = {"id": nic_id, "name": f"{name}-nic", "location": location, "properties": {"ipConfigurations": [config], "primary": True, "virtualMachine": {"id": rid(sub, group, "Microsoft.Compute/virtualMachines", name)}}}
    return {"vm": machine, "status": status, "nic": nic, "addresses": addresses, "group": group}


# What the made-up subscriptions hold. The machines of production come in two pages.
HOLDS = {
    PROD: [
        [vm(PROD, "Shop", "web-1", "westeurope", tags={"Role": "web,api", "env": "prod", "opskills:ssh-user": "deploy"}, public="203.0.113.20", fqdn="acme-web-1.westeurope.cloudapp.azure.com", zone="1"),
         vm(PROD, "Shop", "web-2", "westeurope", tags={"Role": "web", "env": "prod"}, ip="10.1.0.5"),
         vm(PROD, "Shop", "win-1", "westeurope", tags={"env": "prod"}, ip="10.1.0.9", os="Windows")],
        [vm(PROD, "shop-us", "web-1", "eastus", tags={"env": "prod"}, ip="10.2.0.4", public="203.0.113.40"),
         vm(PROD, "data", "db-1", "westeurope", state="deallocated", tags={"Role": "db", "env": "prod"}, ip="10.1.1.4", computer="db-1-primary")],
    ],
    STAGE: [[vm(STAGE, "stage", "stage-1", "northeurope", tags={"env": "stage"}, ip="10.3.0.4")]],
    OLD: [[vm(OLD, "attic", "old-1", "westeurope", ip="10.4.0.4")]],
    ODD: [[vm(ODD, "odd", "odd-1", "westeurope", ip="10.5.0.4")], []],
}


def aad_error(status, code, text):
    return status, {"error": code, "error_description": f"{text} Trace ID: 0a1b2c3d-0000-4000-8000-000000000000 Correlation ID: 1b2c3d4e-0000-4000-8000-000000000000 Timestamp: 2026-12-03 17:00:00Z", "error_codes": [0]}


def sign_in(tenant, form):
    one = lambda k: (form.get(k) or [""])[0]
    if tenant not in ("tenant-1", "acme.onmicrosoft.com"):
        return aad_error(400, "invalid_request", f"AADSTS90002: Tenant '{tenant}' not found. Check to make sure you have the correct tenant ID and are signing into the correct cloud.")
    if one("grant_type") != "client_credentials":
        return aad_error(400, "unsupported_grant_type", "AADSTS70003: The app requested an unsupported grant type.")
    if one("scope") != f"{BASE}/.default":
        return aad_error(400, "invalid_scope", f"AADSTS70011: The provided request must include a 'scope' input parameter. The provided value for the input parameter 'scope' is not valid: {one('scope')}")
    if one("client_assertion"):
        if one("client_assertion_type") != "urn:ietf:params:oauth:client-assertion-type:jwt-bearer" or (one("client_id"), one("client_assertion")) != ("client-1", "federated-token-1"):
            return aad_error(401, "invalid_client", "AADSTS70021: No matching federated identity record found for presented assertion.")
        return 200, {"token_type": "Bearer", "expires_in": 3599, "access_token": POD}
    token = {("client-1", "secret-1"): APP, ("client-2", "secret-2"): OTHER}.get((one("client_id"), one("client_secret")))
    if not token:
        return aad_error(401, "invalid_client", f"AADSTS7000215: Invalid client secret provided. Ensure the secret being sent in the request is the client secret value, not the client secret ID, for a secret added to app '{one('client_id')}'.")
    return 200, {"token_type": "Bearer", "expires_in": 3599, "access_token": token}


class Handler(http.server.BaseHTTPRequestHandler):
    def answer(self, status, body, headers=None):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        for k, v in (headers or {}).items():
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(data)

    def note(self, **what):
        with lock, open(LOG, "a") as log:
            log.write(json.dumps(what) + "\n")

    def do_POST(self):
        form = urllib.parse.parse_qs(self.rfile.read(int(self.headers.get("content-length") or 0)).decode())
        parts = self.path.strip("/").split("/")
        if len(parts) == 4 and parts[1:] == ["oauth2", "v2.0", "token"]:
            status, body = sign_in(parts[0], form)
            self.note(sign_in=parts[0], client=(form.get("client_id") or [""])[0], status=status)
            return self.answer(status, body)
        self.answer(404, {"error": "not_found"})

    def identity(self, url, query):
        """The services that give a managed identity its token."""
        one = lambda k: (query.get(k) or [""])[0]
        if one("resource") != f"{BASE}/":
            return self.answer(400, {"error": "invalid_resource", "error_description": f"The resource {one('resource')} isn't known."})
        if url.path == "/msi/token":
            if self.headers.get("X-IDENTITY-HEADER") != "header-1" or one("api-version") != "2019-08-01":
                return self.answer(401, {"error": "unauthorized", "error_description": "The identity header is wrong."})
            return self.answer(200, {"access_token": APP_SERVICE, "expires_on": "1796320000", "token_type": "Bearer"})
        if self.headers.get("Metadata") != "true" or one("api-version") != "2018-02-01":
            return self.answer(400, {"error": "invalid_request", "error_description": "Required metadata header not specified"})
        if one("client_id") not in ("", "identity-1"):
            return self.answer(400, {"error": "invalid_request", "error_description": "Identity not found"})
        return self.answer(200, {"access_token": IDENTITY if one("client_id") else VM, "expires_in": "3599", "token_type": "Bearer"})

    def do_GET(self):
        url = urllib.parse.urlparse(self.path)
        query = urllib.parse.parse_qs(url.query)
        if url.path in ("/metadata/identity/oauth2/token", "/msi/token"):
            return self.identity(url, query)
        parts = url.path.strip("/").split("/")
        if parts[0] != "subscriptions":
            return self.answer(404, {"error": {"code": "NotFound", "message": "Not found."}})
        token = (self.headers.get("authorization") or "").removeprefix("Bearer ")
        page = int((query.get("$skiptoken") or ["0"])[0])
        self.note(path=url.path, token=token, version=(query.get("api-version") or [""])[0], status_only=(query.get("statusOnly") or [""])[0], page=page)
        if token not in SEES:
            return self.answer(401, {"error": {"code": "InvalidAuthenticationToken", "message": "The access token is invalid."}})
        if len(parts) == 1:
            return self.answer(200, {"value": [{"id": f"/subscriptions/{s}", "subscriptionId": s, "displayName": SUBSCRIPTIONS[s][0], "state": SUBSCRIPTIONS[s][1], "tenantId": "tenant-1"} for s in SEES[token]]})
        sub = parts[1]
        if sub not in SEES[token]:
            return self.answer(404, {"error": {"code": "SubscriptionNotFound", "message": f"The subscription '{sub}' could not be found."}})
        if parts[2:] == ["resourcegroups"]:
            # One account may not list resource groups: its machines are listed all the same.
            if sub == OLD:
                return self.answer(403, {"error": {"code": "AuthorizationFailed", "message": "The client does not have authorization to perform action 'Microsoft.Resources/subscriptions/resourcegroups/read'."}})
            groups = sorted({m["group"] for p in HOLDS.get(sub, []) for m in p})
            return self.answer(200, {"value": [{"id": f"/subscriptions/{sub}/resourceGroups/{g}", "name": g, "location": "westeurope"} for g in groups]})
        if sub == DENIED:
            return self.answer(403, {"error": {"code": "AuthorizationFailed", "message": f"The client 'client-2' with object id 'object-2' does not have authorization to perform action '{parts[3]}/{parts[4]}/read' over scope '/subscriptions/{sub}' or the scope is invalid. If access was recently granted, please refresh your credentials."}})
        kind = "/".join(parts[2:])
        pages = HOLDS[sub]
        if kind == "providers/Microsoft.Compute/virtualMachines":
            field = "status" if query.get("statusOnly") == ["true"] else "vm"
            if field == "status":
                return self.answer(200, {"value": [m["status"] for p in pages for m in p]})
            body = {"value": [m["vm"] for m in pages[page]]}
            if page + 1 < len(pages):
                # Another address than the Resource Manager's own, for the odd one.
                host = "http://127.0.0.1:1" if sub == ODD else BASE
                body["nextLink"] = f"{host}{url.path}?api-version={query['api-version'][0]}&$skiptoken={page + 1}"
            return self.answer(200, body)
        if kind == "providers/Microsoft.Network/networkInterfaces":
            return self.answer(200, {"value": [m["nic"] for p in pages for m in p]})
        if kind == "providers/Microsoft.Network/publicIPAddresses":
            # Azure is busy once, and says when to come back.
            with lock:
                busy = sub == STAGE and busy_once["left"] > 0
                if busy:
                    busy_once["left"] -= 1
            if busy:
                self.note(busy=True)
                return self.answer(429, {"error": {"code": "TooManyRequests", "message": "Too many requests. Please retry."}}, {"Retry-After": "1"})
            return self.answer(200, {"value": [a for p in pages for m in p for a in m["addresses"]]})
        self.answer(404, {"error": {"code": "InvalidResourceType", "message": f"The resource type could not be found: {kind}"}})

    def log_message(self, *args):
        pass


http.server.ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
