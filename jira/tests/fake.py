"""A stand-in for a Jira site, Cloud or Data Center, for the plugin's tests.

It keeps issues in memory with a small workflow (To Do, In Progress, Done), answers the
REST API version 2 calls the plugin makes the way Jira does, including its error
answers, and records every request. POST /_reset {"mode": "cloud" | "dc"} starts over;
POST /_fail makes the next calls fail; GET /_state shows issues and requests.

    python3 -I fake.py <port>
"""

import base64
import json
import re
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlsplit

CLOUD_USER = "maria@acme.example"
CLOUD_TOKEN = "cloud-token-1"
DC_PAT = "dc-pat-1"
DC_USER, DC_PASSWORD = "maria", "dc-pass-1"
PAGE = 3  # the most issues one page of a search holds, so paging is tested

STATUSES = {
    "To Do": {"key": "new", "name": "To Do"},
    "In Progress": {"key": "indeterminate", "name": "In Progress"},
    "Done": {"key": "done", "name": "Done"},
}
# From a status: (id, name, to, its screen has a resolution)
WORKFLOW = {
    "To Do": [("11", "Start work", "In Progress", False), ("21", "Resolve", "Done", True)],
    "In Progress": [("31", "Done", "Done", False), ("41", "Stop work", "To Do", False)],
    "Done": [("51", "Reopen", "To Do", False)],
}
RESOLUTIONS = ["Done", "Won't Do", "Duplicate", "Cannot Reproduce"]
PRIORITIES = ["Highest", "High", "Medium", "Low", "Lowest"]
TYPES = ["Task", "Bug", "Story", "Sub-task"]
FIELDS = [
    {"id": "summary", "name": "Summary"},
    {"id": "description", "name": "Description"},
    {"id": "status", "name": "Status"},
    {"id": "assignee", "name": "Assignee"},
    {"id": "reporter", "name": "Reporter"},
    {"id": "priority", "name": "Priority"},
    {"id": "resolution", "name": "Resolution"},
    {"id": "issuetype", "name": "Issue Type"},
    {"id": "labels", "name": "Labels"},
    {"id": "created", "name": "Created"},
    {"id": "updated", "name": "Updated"},
    {"id": "components", "name": "Components"},
    {"id": "customfield_10020", "name": "Story Points"},
    {"id": "customfield_10030", "name": "Change window"},
]
CLOUD_PEOPLE = [
    {"accountId": "5b10ac8d82e05b22cc7d4ef5", "displayName": "Maria Ops", "emailAddress": CLOUD_USER, "accountType": "atlassian"},
    {"accountId": "557058:ab12", "displayName": "Sam Lee", "emailAddress": "sam@acme.example", "accountType": "atlassian"},
    {"accountId": "app:automation", "displayName": "Automation for Jira", "emailAddress": "automation@acme.example", "accountType": "app"},
]
DC_PEOPLE = [{"name": "maria", "displayName": "Maria Ops"}, {"name": "sam", "displayName": "Sam Lee"}]

lock = threading.Lock()
state = {}


def reset(mode):
    state.clear()
    state.update(mode=mode, issues={}, next_id=10000, next_comment=20000, requests=[], fail=[])


reset("cloud")


def person(acc):
    if state["mode"] == "cloud":
        return next((dict(p) for p in CLOUD_PEOPLE if p["accountId"] == acc), None)
    return next((dict(p) for p in DC_PEOPLE if p["name"] == acc), None)


def me():
    return person("5b10ac8d82e05b22cc7d4ef5" if state["mode"] == "cloud" else "maria")


class Refused(Exception):
    def __init__(self, status, doc=None):
        super().__init__(status)
        self.status, self.doc = status, doc


def errors(**by_field):
    return Refused(400, {"errorMessages": [], "errors": by_field})


def messages(status, *said):
    return Refused(status, {"errorMessages": list(said), "errors": {}})


def missing():
    return messages(404, "Issue does not exist or you do not have permission to see it.")


def set_fields(issue, fields, creating):
    """Fields of a create or an edit, checked like Jira checks them."""
    found = {}
    for k, v in fields.items():
        if k in ("project", "issuetype") and not creating:
            raise errors(**{k: f"Field '{k}' cannot be set. It is not on the appropriate screen, or unknown."})
        if k == "summary":
            if not str(v).strip():
                raise errors(summary="You must specify a summary of the issue.")
            found[k] = v
        elif k == "description":
            found[k] = v
        elif k == "priority":
            if (v or {}).get("name") not in PRIORITIES:
                raise errors(priority=f"Priority name '{(v or {}).get('name')}' is not valid")
            found[k] = {"name": v["name"]}
        elif k == "labels":
            bad = [x for x in v if " " in x]
            if bad:
                raise errors(labels=f"The label '{bad[0]}' contains spaces which is invalid.")
            found[k] = list(v)
        elif k == "assignee":
            if v is None:
                found[k] = None
            elif state["mode"] == "cloud":
                if "accountId" not in v:
                    raise errors(assignee="Specify the user's accountId: Jira Cloud no longer takes user names.")
                p = person(v["accountId"])
                if not p:
                    raise errors(assignee=f"User with accountId '{v['accountId']}' does not exist.")
                found[k] = p
            else:
                p = person(v.get("name"))
                if not p:
                    raise errors(assignee=f"User '{v.get('name')}' does not exist.")
                found[k] = p
        elif k == "parent":
            if v.get("key") not in state["issues"]:
                raise errors(parent="Could not find issue by id or key.")
            found[k] = {"key": v["key"]}
        elif k in ("customfield_10020", "customfield_10030", "components"):
            found[k] = v
        elif k in ("project", "issuetype"):
            pass
        else:
            raise errors(**{k: f"Field '{k}' cannot be set. It is not on the appropriate screen, or unknown."})
    issue["fields"].update(found)


def create(body):
    fields = (body or {}).get("fields") or {}
    project = (fields.get("project") or {}).get("key")
    if project != "OPS":
        raise Refused(400, {"errorMessages": ["The target project doesn't exist or you don't have permission to create issues in it."], "errors": {"project": "The target project doesn't exist or you don't have permission to create issues in it."}})
    kind = (fields.get("issuetype") or {}).get("name")
    if kind not in TYPES:
        raise errors(issuetype="Specify an issue type")
    if "summary" not in fields:
        raise errors(summary="You must specify a summary of the issue.")
    state["next_id"] += 1
    n = len(state["issues"]) + 1
    key = f"OPS-{n}"
    issue = {
        "id": str(state["next_id"]),
        "key": key,
        "comments": [],
        "fields": {
            "status": dict(name="To Do", statusCategory=STATUSES["To Do"]),
            "issuetype": {"name": kind},
            "priority": {"name": "Medium"},
            "resolution": None,
            "labels": [],
            "assignee": None,
            "reporter": me(),
            "created": f"2026-12-04T10:{n:02d}:00.000+0000",
            "updated": f"2026-12-04T10:{n:02d}:00.000+0000",
            "description": None,
        },
    }
    set_fields(issue, {k: v for k, v in fields.items() if k not in ("project", "issuetype")}, True)
    state["issues"][key] = issue
    return 201, {"id": issue["id"], "key": key, "self": f"/rest/api/2/issue/{issue['id']}"}


def shown(issue, wanted):
    names = [w for w in (wanted or "").split(",") if w] or list(issue["fields"])
    return {"id": issue["id"], "key": issue["key"], "fields": {n: issue["fields"].get(n) for n in names if n in issue["fields"] or n.startswith("customfield_")}}


def transitions(issue, expand):
    out = []
    for tid, name, to, screen in WORKFLOW[issue["fields"]["status"]["name"]]:
        t = {"id": tid, "name": name, "to": {"name": to, "statusCategory": STATUSES[to]}}
        if expand:
            t["fields"] = {"resolution": {"required": False, "name": "Resolution"}} if screen else {}
        out.append(t)
    return out


def transition(issue, body):
    tid = ((body or {}).get("transition") or {}).get("id")
    way = next((w for w in WORKFLOW[issue["fields"]["status"]["name"]] if w[0] == tid), None)
    if not way:
        raise messages(400, f"Transition id '{tid}' is not valid for this issue.")
    _, _, to, screen = way
    fields = (body or {}).get("fields") or {}
    for k in fields:
        if k != "resolution" or not screen:
            raise errors(**{k: f"Field '{k}' cannot be set. It is not on the appropriate screen, or unknown."})
    resolution = (fields.get("resolution") or {}).get("name")
    if resolution and resolution not in RESOLUTIONS:
        raise errors(resolution=f"Resolution '{resolution}' is not valid")
    # Like Jira Cloud: a comment with a transition that has no screen is dropped, silently.
    for c in (((body or {}).get("update") or {}).get("comment") or []) if screen else []:
        add_comment(issue, c["add"]["body"])
    issue["fields"]["status"] = dict(name=to, statusCategory=STATUSES[to])
    # The workflow's post functions: a resolution on the way to Done, none on the way back.
    issue["fields"]["resolution"] = {"name": resolution or "Done"} if to == "Done" else None
    return 204, None


def add_comment(issue, body):
    if not str(body or "").strip():
        raise errors(comment="Comment body can not be empty!")
    state["next_comment"] += 1
    c = {"id": str(state["next_comment"]), "body": body, "author": me()}
    issue["comments"].append(c)
    return c


GETTERS = {
    "project": lambda i: [i["key"].split("-")[0]],
    "labels": lambda i: i["fields"]["labels"],
    "statuscategory": lambda i: [i["fields"]["status"]["statusCategory"]["name"]],
    "status": lambda i: [i["fields"]["status"]["name"]],
    "priority": lambda i: [i["fields"]["priority"]["name"]],
    "summary": lambda i: [i["fields"].get("summary") or ""],
}


def parse(queries):
    """Jira Cloud's strict check: unknown fields, projects and statuses."""
    out = []
    for q in queries:
        errors = []
        try:
            text = re.split(r"\s+ORDER\s+BY\s+", q, flags=re.I)[0]
            for part in re.split(r"\s+AND\s+", text.strip(), flags=re.I):
                m = CLAUSE.match(part)
                if not m:
                    raise messages(400, "Error in the JQL Query: Expecting operator.")
                field, value = m.group(1).lower(), m.group(3).strip('"')
                if field not in GETTERS:
                    errors.append(f"Field '{m.group(1)}' does not exist or you do not have permission to view it.")
                elif field == "project" and value.upper() != "OPS":
                    errors.append(f"The value '{value}' does not exist for the field 'project'.")
                elif field == "status" and value.lower() not in (s.lower() for s in STATUSES):
                    errors.append(f"The value '{value}' does not exist for the field 'status'.")
        except Refused as r:
            errors = r.doc["errorMessages"]
        out.append({"query": q, "errors": errors} if errors else {"query": q, "structure": {}})
    return 200, {"queries": out}


CLAUSE = re.compile(r'\s*(\w+)\s*(!=|=|~)\s*("(?:[^"\\]|\\.)*"|[^\s"]+)\s*$', re.I)


def jql_filter(jql):
    """A small JQL: clauses joined by AND, and ORDER BY created DESC."""
    m = re.search(r"\s+ORDER\s+BY\s+(.*)$", jql, re.I)
    order = m.group(1) if m else ""
    text = jql[: m.start()] if m else jql
    tests = []
    for part in re.split(r"\s+AND\s+", text.strip(), flags=re.I):
        m = CLAUSE.match(part)
        if not m:
            raise messages(400, f"Error in the JQL Query: Expecting operator but got '{part.strip()[:20]}'. (line 1, character 1)")
        field, op, value = m.group(1).lower(), m.group(2), m.group(3)
        if value.startswith('"'):
            value = re.sub(r"\\(.)", r"\1", value[1:-1])
        if field not in GETTERS:
            if state["mode"] == "cloud":
                # Jira Cloud's search finds nothing for a field that doesn't exist.
                tests.append(lambda i: False)
                continue
            raise messages(400, f"Field '{m.group(1)}' does not exist or you do not have permission to view it.")
        get = GETTERS[field]
        if op == "~":
            tests.append(lambda i, g=get, v=value: any(v.lower() in x.lower() for x in g(i)))
        elif op == "=":
            tests.append(lambda i, g=get, v=value: any(x.lower() == v.lower() for x in g(i)))
        else:
            tests.append(lambda i, g=get, v=value: all(x.lower() != v.lower() for x in g(i)))
    found = [i for i in state["issues"].values() if all(t(i) for t in tests)]
    found.sort(key=lambda i: int(i["id"]), reverse=bool(re.search(r"created\s+desc", order or "", re.I)))
    return found


def search(q, cloud_api):
    jql = q.get("jql", [""])[0]
    wanted = q.get("fields", ["summary"])[0]
    size = min(int(q.get("maxResults", ["50"])[0]), PAGE)
    found = jql_filter(jql)
    if cloud_api:
        start = int(q.get("nextPageToken", ["tok-0"])[0].removeprefix("tok-"))
    else:
        start = int(q.get("startAt", ["0"])[0])
    page = [shown(i, wanted) for i in found[start:start + size]]
    if cloud_api:
        doc = {"issues": page, "isLast": start + size >= len(found)}
        if not doc["isLast"]:
            doc["nextPageToken"] = f"tok-{start + size}"
        return 200, doc
    return 200, {"startAt": start, "maxResults": size, "total": len(found), "issues": page}


def route(method, path, q, body):
    cloud = state["mode"] == "cloud"
    if path == "/rest/api/2/serverInfo" and method == "GET":
        if cloud:
            return 200, {"baseUrl": "https://acme.atlassian.example", "deploymentType": "Cloud", "serverTitle": "Acme Jira", "version": "1001.0.0-SNAPSHOT"}
        return 200, {"baseUrl": "https://jira.acme.example", "deploymentType": "Server", "serverTitle": "Acme Jira DC", "version": "9.12.4"}
    if path == "/rest/api/2/myself" and method == "GET":
        return 200, me()
    if path == "/rest/api/2/field" and method == "GET":
        return 200, FIELDS
    if path == "/rest/api/2/user/search" and method == "GET" and cloud:
        word = q.get("query", [""])[0].lower()
        return 200, [p for p in CLOUD_PEOPLE if word in p["emailAddress"].lower() or word in p["displayName"].lower()]
    if path == "/rest/api/2/jql/parse" and method == "POST" and cloud:
        return parse((body or {}).get("queries") or [])
    if path == "/rest/api/2/issue" and method == "POST":
        return create(body)
    if path == "/rest/api/2/search/jql" and method == "GET":
        if not cloud:
            raise Refused(404, None)
        return search(q, True)
    if path == "/rest/api/2/search" and method == "GET":
        if cloud:
            raise messages(410, "The requested API has been removed. Please migrate to the /rest/api/3/search/jql API.")
        return search(q, False)
    m = re.fullmatch(r"/rest/api/2/issue/([^/]+)(/comment|/transitions)?", path)
    if m:
        issue = state["issues"].get(m.group(1))
        if not issue:
            raise missing()
        part = m.group(2)
        if part is None and method == "GET":
            return 200, shown(issue, q.get("fields", [""])[0])
        if part is None and method == "PUT":
            set_fields(issue, (body or {}).get("fields") or {}, False)
            for change in (((body or {}).get("update") or {}).get("labels") or []):
                labels = issue["fields"]["labels"]
                if "add" in change and change["add"] not in labels:
                    labels.append(change["add"])
                if "remove" in change and change["remove"] in labels:
                    labels.remove(change["remove"])
            return 204, None
        if part == "/comment" and method == "POST":
            return 201, add_comment(issue, (body or {}).get("body"))
        if part == "/transitions" and method == "GET":
            return 200, {"transitions": transitions(issue, "transitions.fields" in q.get("expand", [""])[0])}
        if part == "/transitions" and method == "POST":
            return transition(issue, body)
    raise Refused(404, None)


def signed_in(header):
    if state["mode"] == "cloud":
        good = "Basic " + base64.b64encode(f"{CLOUD_USER}:{CLOUD_TOKEN}".encode()).decode()
        return header == good
    return header in (f"Bearer {DC_PAT}", "Basic " + base64.b64encode(f"{DC_USER}:{DC_PASSWORD}".encode()).decode())


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def answer(self, status, doc=None, headers=()):
        data = b"" if doc is None else json.dumps(doc).encode()
        self.send_response(status)
        for k, v in headers:
            self.send_header(k, v)
        if data:
            self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def handle_any(self, method):
        url = urlsplit(self.path)
        q = parse_qs(url.query)
        raw = self.rfile.read(int(self.headers.get("content-length") or 0))
        body = json.loads(raw) if raw else None
        with lock:
            if url.path == "/_reset":
                reset((body or {}).get("mode", "cloud"))
                return self.answer(200, {})
            if url.path == "/_fail":
                state["fail"].append(body)
                return self.answer(200, {})
            if url.path == "/_state":
                return self.answer(200, {k: state[k] for k in ("mode", "issues", "requests")})
            auth = self.headers.get("authorization") or ""
            kind = "basic:" + base64.b64decode(auth[6:]).decode().split(":")[0] if auth.startswith("Basic ") else ("bearer" if auth.startswith("Bearer ") else "none")
            state["requests"].append({"method": method, "path": url.path, "query": url.query, "auth": kind, "body": body, "type": self.headers.get("content-type")})
            if url.path.startswith("/moved/"):
                return self.answer(301, None, [("location", "https://elsewhere.acme.example/rest/api/2/myself?x=1")])
            for f in state["fail"]:
                if f["method"] == method and url.path.startswith(f["path"]) and f["times"] > 0:
                    f["times"] -= 1
                    heads = [("retry-after", f["retry_after"])] if f.get("retry_after") else []
                    return self.answer(f["status"], {"errorMessages": [f.get("said", "Busy.")], "errors": {}}, heads)
            if not signed_in(auth):
                return self.answer(401, None)
            try:
                status, doc = route(method, url.path, q, body)
            except Refused as r:
                status, doc = r.status, r.doc
            return self.answer(status, doc)

    def do_GET(self):
        self.handle_any("GET")

    def do_POST(self):
        self.handle_any("POST")

    def do_PUT(self):
        self.handle_any("PUT")


if __name__ == "__main__":
    ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Handler).serve_forever()
