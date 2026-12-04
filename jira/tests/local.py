"""The plugin against a stand-in for Jira (fake.py), Cloud and Data Center: the
connection's check, every step and notification, the errors Jira answers with, paging,
and retries. Run it through local.sh."""

import json
import os
import subprocess
import sys
import tempfile
import time
import urllib.request

BIN = os.path.abspath(sys.argv[1])
HERE = os.path.dirname(os.path.abspath(__file__))
PORT = int(os.environ.get("PORT", "18087"))
BASE = f"http://127.0.0.1:{PORT}"
CLOUD = {"SITE": BASE, "USER": "maria@acme.example", "TOKEN": "cloud-token-1"}
DC_PAT = {"SITE": BASE, "TOKEN": "dc-pat-1"}
DC_PASSWORD = {"SITE": BASE, "USER": "maria", "TOKEN": "dc-pass-1"}
WORK = tempfile.mkdtemp()
checks = 0


def ctl(path, doc=None):
    data = None if doc is None else json.dumps(doc).encode()
    with urllib.request.urlopen(urllib.request.Request(BASE + path, data=data, method="POST" if data else "GET")) as r:
        return json.loads(r.read() or b"{}")


class Run:
    def __init__(self, p):
        self.code, self.out, self.err = p.returncode, p.stdout, p.stderr
        self.outputs, self.notices = {}, []
        for line in p.stdout.splitlines():
            if line.startswith("::output "):
                k, _, v = line[len("::output "):].partition("=")
                self.outputs[k] = v
            elif line.startswith("::notice "):
                self.notices.append(line[len("::notice "):])


last = None


def run(args, settings, conn=CLOUD, stdin=""):
    global last
    env = {"PATH": os.environ["PATH"], "HOME": WORK}
    for k, v in {**conn, **settings}.items():
        if v is not None:
            env[f"OPSKILLS_CONFIG_{k}"] = v
    ctl("/_state")  # the fake is up
    before = len(ctl("/_state")["requests"])
    p = subprocess.run([BIN, *args], input=stdin, capture_output=True, text=True, env=env, timeout=90)
    last = Run(p)
    last.requests = ctl("/_state")["requests"][before:]
    return last


def fail(why):
    print(f"FAIL: {why}")
    if last:
        print(f"--- exit {last.code}\n--- stdout:\n{last.out}--- stderr:\n{last.err}--- requests:")
        for r in last.requests:
            print(json.dumps(r))
    sys.exit(1)


def check(cond, why):
    global checks
    if not cond:
        fail(why)
    checks += 1


def ok(r, why):
    check(r.code == 0, f"{why}: expected success")


def refused(r, words, why):
    check(r.code == 1 and words in r.err, f"{why}: expected a failure saying {words!r}")


def issues():
    return ctl("/_state")["issues"]


def step(name, **settings):
    return run(["step", name], settings)


def notify(name, doc, conn=CLOUD, **settings):
    return run(["notify", name], settings, conn, json.dumps(doc))


def run_doc(event, runbook="rb-1", text=None):
    return {
        # As OpSkills writes it: the message, then the link to the run.
        "event": event, "text": f"{text or f'Deploy the shop {event} (run 000042)'} https://ops.acme.example/#/runs/r-1", "format": 1,
        "runbook": {"id": runbook, "name": "Deploy the shop"},
        "run": {"id": "r-1", "number": "000042", "status": event, "started_by": "maria", "duration_seconds": 75,
                "url": "https://ops.acme.example/#/runs/r-1", "inputs": {"version": "2.4.1"}, "shared": {},
                "failed_step": {"name": "Restart web", "host": "web-2", "exit_code": 3} if event == "failed" else None, "error": None},
        "hosts": [{"id": "1", "name": "web-1", "status": "succeeded"}, {"id": "2", "name": "web-2", "status": "failed" if event == "failed" else "succeeded"}],
        "output_tail": ["restarting shop", "error: port 8080 busy"],
        "settings": {}, "notification": {"plugin": "jira", "version": "0.1.0", "notify": "create"},
    }


# Jira Cloud
ctl("/_reset", {"mode": "cloud"})

r = run(["check"], {})
ok(r, "check")
check(r.out.strip() == "Signed in to Acme Jira (Jira Cloud) as Maria Ops.", "check says the site and the account")
check({q["auth"] for q in r.requests} == {"basic:maria@acme.example"}, "check signs in with the email and token")
refused(run(["check"], {"TOKEN": "wrong"}), "didn't accept the sign-in", "a wrong token")
r = run(["check"], {"SITE": "http://jira.acme.example"})
refused(r, "must start with https://", "a site over plain http")
check(not r.requests, "nothing is sent to a plain http site")
r = run(["check"], {"SITE": BASE + "/moved"})
refused(r, "redirect to https://elsewhere.acme.example/rest/api/2/myself.", "a redirect")
check(len(r.requests) == 1 and "x=1" not in r.err, "a redirect isn't followed, and its query isn't shown")
refused(run(["check"], {"TOKEN": None}), "no API token", "no token")
refused(run(["nonsense"], {}), "usage: opskills-jira", "a wrong command")

r = step("create", PROJECT="ops", SUMMARY="Deploy 2.4.1\n  to production", DESCRIPTION="Deploy *2.4.1*", PRIORITY="High",
         LABELS="deploy, shop", ASSIGNEE="sam@acme.example", FIELDS='{"customfield_10020": 5, "components": [{"name": "web"}]}')
ok(r, "create")
check(r.outputs == {"key": "OPS-1", "id": "10001", "url": f"{BASE}/browse/OPS-1"}, "create hands on key, id and url")
check(r.out.startswith("Created OPS-1: Deploy 2.4.1 to production\n"), "create says what it made")
i = issues()["OPS-1"]["fields"]
check(i["summary"] == "Deploy 2.4.1 to production" and i["priority"] == {"name": "High"} and i["labels"] == ["deploy", "shop"], "the issue's fields")
check(i["assignee"]["accountId"] == "557058:ab12" and i["customfield_10020"] == 5 and i["components"] == [{"name": "web"}], "assignee by email, and other fields")
post = [q for q in r.requests if q["method"] == "POST"]
check(len(post) == 1 and post[0]["type"] == "application/json" and post[0]["body"]["fields"]["project"] == {"key": "OPS"}, "one POST, as JSON, the project in capitals")
check(any(q["path"] == "/rest/api/2/user/search" for q in r.requests), "the assignee is looked up by email")

r = step("create", PROJECT="OPS", TYPE="Sub-task", SUMMARY="Check the shop", PARENT="ops-1", ASSIGNEE="557058:ab12")
ok(r, "a sub-task")
check(issues()["OPS-2"]["fields"]["parent"] == {"key": "OPS-1"}, "the parent is set")
check(not any(q["path"] == "/rest/api/2/user/search" for q in r.requests), "an account ID needs no lookup")
r = step("create", PROJECT="OPS", SUMMARY="x", ASSIGNEE="nobody@acme.example")
refused(r, "No Jira user with the email nobody@acme.example", "an unknown email")
check(not any(q["method"] == "POST" for q in r.requests), "nothing is created for an unknown assignee")
refused(step("create", PROJECT="OPS", SUMMARY="x", ASSIGNEE="automation@acme.example"), "No Jira user with the email automation@acme.example", "an app account is no assignee")
refused(step("create", PROJECT="OPS", SUMMARY="x", PRIORITY="Urgent"), "priority: Priority name 'Urgent' is not valid", "Jira's own words for a bad field")
r = step("create", PROJECT="OPS", SUMMARY="x", LABELS="bad label")
refused(r, "has a space", "a label with a space")
check(not r.requests, "a label with a space is refused before any request")
r = step("create", PROJECT="NOPE", SUMMARY="x")
refused(r, "Creating an issue in NOPE: Jira said: The target project doesn't exist or you don't have permission to create issues in it.", "an unknown project")
check(r.err.count("doesn't exist") == 1, "what Jira says twice is said once")
refused(step("create", PROJECT="OPS", SUMMARY="x", FIELDS="[1]"), "JSON object", "other fields that aren't an object")
refused(step("create", PROJECT="OPS"), '"Summary" is empty for this run.', "no summary")
check(len(issues()) == 2, "no issue was made by a refused create")

r = step("comment", ISSUE="ops-1", TEXT="Deploy *started*")
ok(r, "comment")
check(r.outputs == {"comment_id": "20001", "url": f"{BASE}/browse/OPS-1?focusedCommentId=20001"}, "comment hands on its id and a link")
check(issues()["OPS-1"]["comments"][0]["body"] == "Deploy *started*", "the comment's text")
refused(step("comment", ISSUE="OPS-99", TEXT="x"), "There is no issue OPS-99, or the connection's account can't see it.", "a missing issue")
r = step("comment", ISSUE="OPS 1", TEXT="x")
refused(r, "isn't an issue key like OPS-123", "a key that isn't one")
check(not r.requests, "a bad key is refused before any request")

r = step("move", ISSUE="OPS-1", STATUS="in progress")
ok(r, "move to In Progress")
check("Moved OPS-1 from To Do to In Progress." in r.out and r.outputs["status"] == "In Progress", "move says from and to, and hands on the status")
r = step("move", ISSUE="OPS-1", STATUS="Done", RESOLUTION="Won't Do", COMMENT="Shipped")
ok(r, "move to Done through a transition without a resolution")
posts = [q for q in r.requests if q["method"] == "POST"]
check("fields" not in posts[0]["body"] and posts[0]["path"].endswith("/transitions"), "no resolution is sent where the screen has none")
check(posts[1]["path"].endswith("/comment") and issues()["OPS-1"]["comments"][-1]["body"] == "Shipped", "the comment goes on its own after the move, which a transition without a screen would drop")
check("Jira's workflow set it" in r.out and issues()["OPS-1"]["fields"]["resolution"] == {"name": "Done"}, "it says the workflow set the resolution")
r = step("move", ISSUE="OPS-1", STATUS="Done")
ok(r, "a move to where it is")
check("OPS-1 is in Done already: nothing to do." in r.out and r.outputs["status"] == "Done", "already there")
check(not any(q["method"] == "POST" for q in r.requests), "nothing moves when it is there already")
refused(step("move", ISSUE="OPS-1", STATUS="Backlog"), 'OPS-1 is in Done, and its workflow has no way from there to "Backlog". From Done it can go to: To Do (Reopen).', "no way to a status")
r = step("move", ISSUE="OPS-2", STATUS="Done", RESOLUTION="Won't Do")
ok(r, "a move whose screen has a resolution")
check([q for q in r.requests if q["method"] == "POST"][0]["body"]["fields"] == {"resolution": {"name": "Won't Do"}} and issues()["OPS-2"]["fields"]["resolution"] == {"name": "Won't Do"}, "the resolution is set")
r = step("move", ISSUE="OPS-2", STATUS="reopen")
ok(r, "a move by the transition's name")
check(issues()["OPS-2"]["fields"]["status"]["name"] == "To Do", "moved by the transition's name")

r = step("update", ISSUE="OPS-1", SUMMARY="Deploy 2.4.2", PRIORITY="Low", ASSIGNEE="none", LABELS_ADD="hotfix", LABELS_REMOVE="shop", FIELDS='{"customfield_10030": "Friday"}')
ok(r, "update")
i = issues()["OPS-1"]["fields"]
check(i["summary"] == "Deploy 2.4.2" and i["priority"] == {"name": "Low"} and i["assignee"] is None and i["labels"] == ["deploy", "hotfix"] and i["customfield_10030"] == "Friday", "update changes what it names")
check("Updated OPS-1: customfield_10030, summary, priority, assignee, labels." in r.out, "update says what it changed")
refused(step("update", ISSUE="OPS-1"), "Nothing to change", "an update with nothing")
step("update", ISSUE="OPS-1", ASSIGNEE="sam@acme.example")

r = step("get", ISSUE="OPS-1", FIELDS="story points, customfield_10030")
ok(r, "get")
o = r.outputs
check((o["key"], o["status"], o["category"], o["assignee"], o["priority"], o["resolution"], o["type"], o["labels"]) == ("OPS-1", "Done", "done", "Sam Lee", "Low", "Done", "Task", "deploy, hotfix"), "get hands on the issue's values")
check(o["customfield_10020"] == "5" and o["customfield_10030"] == "Friday" and o["url"] == f"{BASE}/browse/OPS-1", "get hands on the fields named")
check("::view keyvalue\nkey=OPS-1\n" in r.out and "Story Points (customfield_10020)=5\n" in r.out, "get shows a table")
refused(step("get", ISSUE="OPS-1", FIELDS="Nope"), 'This Jira has no field called "Nope".', "an unknown field")
r = step("get", ISSUE="OPS-2")
check(r.outputs["category"] == "todo" and r.outputs["resolution"] == "", "a category and an empty resolution")

for n in range(5):
    ok(step("create", PROJECT="OPS", SUMMARY=f"Batch item {n + 1}", LABELS="batch"), "a batch issue")
r = step("search", JQL="project = OPS AND labels = batch ORDER BY created DESC")
ok(r, "search")
check("Found 5 issues." in r.out and r.outputs == {"count": "5", "keys": "OPS-7,OPS-6,OPS-5,OPS-4,OPS-3", "first": "OPS-7"}, "search finds and hands on")
pages = [q for q in r.requests if q["path"] == "/rest/api/2/search/jql"]
check(len(pages) == 2 and "nextPageToken=tok-3" in pages[1]["query"], "search reads Jira Cloud's pages by token")
check("::view csv\nKey,Summary,Status,Assignee\nOPS-7,Batch item 5,To Do,\n" in r.out, "search shows a table")
r = step("search", JQL="labels = batch", LIMIT="4", FIELDS="summary, Story Points")
check("Found more than 4 issues; read the first 4." in r.out and r.outputs["count"] == "4", "search stops at its limit")
check("Key,Summary,Story Points\n" in r.out, "columns by name")
r = step("search", JQL="labels = batch", FAIL_WHEN="found")
refused(r, "The search found 5 issues: OPS-3, OPS-4, OPS-5, OPS-6, OPS-7. The step fails when it finds any.", "fail when found")
check(r.outputs["count"] == "5", "outputs come before the failure")
r = step("search", JQL='labels = "no such"')
check(r.code == 0 and "Found no issues." in r.out and r.outputs == {"count": "0", "keys": "", "first": ""}, "nothing found")
refused(step("search", JQL='labels = "no such"', FAIL_WHEN="none_found"), "found no issues", "fail when none found")
refused(step("search", JQL="project OPS"), "The JQL isn't right: Error in the JQL Query", "bad JQL")
r = step("search", JQL="project = OPS AND labelz = x", FAIL_WHEN="found")
refused(r, "The JQL isn't right: Field 'labelz' does not exist", "on Jira Cloud a field that doesn't exist is caught before the search, which would find nothing")
check(not any(q["path"].startswith("/rest/api/2/search") for q in r.requests), "a query Jira can't check isn't run")
refused(step("search", JQL="project = NOPE AND status = Waiting"), "The value 'NOPE' does not exist for the field 'project'. The value 'Waiting' does not exist for the field 'status'.", "an unknown project and status")
refused(step("search", JQL="x = 1", LIMIT="0"), '"At most" must be a whole number from 1 to 1000', "a limit out of range")
refused(step("search", JQL="x = 1", FAIL_WHEN="maybe"), "it can be never, found or none_found", "an unknown choice")

ctl("/_fail", {"method": "GET", "path": "/rest/api/2/issue/OPS-1", "status": 429, "times": 1, "retry_after": "1"})
started = time.time()
r = step("get", ISSUE="OPS-1")
ok(r, "a busy Jira")
check(len([q for q in r.requests if q["path"] == "/rest/api/2/issue/OPS-1"]) == 2 and time.time() - started >= 1, "a read is tried again after Jira's 429, when it asks")
ctl("/_fail", {"method": "POST", "path": "/rest/api/2/issue", "status": 503, "times": 1, "said": "Service unavailable."})
r = step("create", PROJECT="OPS", SUMMARY="Not twice")
refused(r, "Creating an issue in OPS: Jira said: Service unavailable.", "a create that failed")
check(len([q for q in r.requests if q["method"] == "POST"]) == 1, "a create isn't tried again after a 503: it may have been made")
ctl("/_fail", {"method": "POST", "path": "/rest/api/2/issue", "status": 429, "times": 1, "retry_after": "1"})
r = step("create", PROJECT="OPS", SUMMARY="Once")
ok(r, "a create after a 429")
check(len([q for q in r.requests if q["method"] == "POST"]) == 2 and r.outputs["key"] == "OPS-8", "a create turned away with 429 is tried again, and made once")
refused(step("nothing"), "has no step called", "an unknown step")

# Notifications
r = notify("comment", run_doc("failed"), ISSUE="OPS-2")
ok(r, "notify comment")
check(r.notices == ["Commented on OPS-2"], "it says what it did")
body = issues()["OPS-2"]["comments"][-1]["body"]
check(body.startswith("Deploy the shop failed (run 000042)\n[Open the run in OpSkills|https://ops.acme.example/#/runs/r-1]") and "{noformat}\nrestarting shop\nerror: port 8080 busy\n{noformat}" in body, "the default comment")
notify("comment", run_doc("succeeded"), ISSUE="OPS-2", TEXT="All *good*")
check(issues()["OPS-2"]["comments"][-1]["body"] == "All *good*", "a comment of one's own")
refused(notify("comment", run_doc("failed"), ISSUE=""), '"Issue" is empty for this run.', "an issue that the run didn't fill in")

r = notify("create", run_doc("failed"), PROJECT="OPS", TYPE="Bug", LABELS="shop")
ok(r, "notify create")
check(r.notices == ["Created OPS-9"], "it says what it made")
i = issues()["OPS-9"]["fields"]
check(i["summary"] == "Deploy the shop failed (run 000042)" and i["labels"] == ["shop", "opskills-rb-1"] and i["issuetype"] == {"name": "Bug"}, "the issue's summary and labels")
check("||Failed step|Restart web on web-2 (exit code 3)|" in i["description"] and "||Failed hosts|web-2|" in i["description"], "the default description")
r = notify("create", run_doc("failed", text="Deploy the shop failed (run 000043)"), PROJECT="OPS")
check(r.notices == ["Commented on OPS-9, still open from an earlier run"] and len(issues()) == 9, "one open issue at a time")
check(issues()["OPS-9"]["comments"][-1]["body"].startswith("Deploy the shop failed (run 000043)"), "the next failure comments on it")
r = notify("create", run_doc("failed"), PROJECT="OPS", ONE_OPEN="false")
check(r.notices == ["Created OPS-10"], "a new issue each time, when asked")
notify("create", run_doc("failed", runbook="rb-2"), PROJECT="OPS")
check("OPS-11" in issues(), "another runbook has issues of its own")

r = notify("move", run_doc("succeeded"))
ok(r, "notify move")
check(r.notices == ["Moved OPS-10 from To Do to Done; Moved OPS-9 from To Do to Done"], "it moves the runbook's open issues, newest first")
check(issues()["OPS-11"]["fields"]["status"]["name"] == "To Do", "another runbook's issue stays")
check(issues()["OPS-9"]["comments"][-1]["body"].startswith("Deploy the shop succeeded (run 000042)"), "the move leaves a comment")
r = notify("move", run_doc("succeeded"))
check(r.code == 0 and r.notices == ["No open issue for this runbook: nothing to move"], "nothing open, nothing to move")
r = notify("move", run_doc("failed"), ISSUE="OPS-9", STATUS="To Do")
check(r.notices == ["Moved OPS-9 from Done to To Do"], "a move of the issue named")
refused(notify("nothing", run_doc("failed")), "has no notification called", "an unknown notification")
refused(run(["notify", "comment"], {"ISSUE": "OPS-1"}, CLOUD, "not json"), "The run's document isn't JSON", "a document that isn't JSON")

# Jira Data Center
ctl("/_reset", {"mode": "dc"})
r = run(["check"], {}, DC_PAT)
check(r.code == 0 and r.out.strip() == "Signed in to Acme Jira DC (Jira Data Center 9.12.4) as Maria Ops.", "check on Data Center")
check({q["auth"] for q in r.requests} == {"bearer"}, "a personal access token goes as Bearer")
r = run(["check"], {}, DC_PASSWORD)
check(r.code == 0 and {q["auth"] for q in r.requests} == {"basic:maria"}, "a user name and password go as Basic")
refused(run(["check"], {}, CLOUD), "didn't accept the sign-in", "Cloud's sign-in on Data Center")
r = run(["step", "create"], {"PROJECT": "OPS", "SUMMARY": "On Data Center", "ASSIGNEE": "sam"}, DC_PAT)
ok(r, "create on Data Center")
check(issues()["OPS-1"]["fields"]["assignee"]["name"] == "sam" and not any(q["path"] == "/rest/api/2/user/search" for q in r.requests), "a user name as the assignee")
for n in range(3):
    run(["step", "create"], {"PROJECT": "OPS", "SUMMARY": f"DC {n}", "LABELS": "dc"}, DC_PAT)
r = run(["step", "search"], {"JQL": "project = OPS AND labelz = x"}, DC_PAT)
refused(r, "The JQL isn't right: Field 'labelz' does not exist", "Data Center's search refuses a field that doesn't exist")
check(not any(q["path"] == "/rest/api/2/jql/parse" for q in r.requests), "Data Center needs no check first")
r = run(["step", "search"], {"JQL": "labels = dc"}, DC_PAT)
pages = [q for q in r.requests if q["path"].startswith("/rest/api/2/search")]
check(r.outputs.get("count") == "3" and all(q["path"] == "/rest/api/2/search" for q in pages), "Data Center searches with /rest/api/2/search")
r = run(["step", "search"], {"JQL": "project = OPS", "LIMIT": "100"}, DC_PAT)
pages = [q for q in r.requests if q["path"] == "/rest/api/2/search"]
check(r.outputs.get("count") == "4" and len(pages) == 2 and "startAt=3" in pages[1]["query"], "Data Center's pages by startAt")
r = run(["notify", "create"], {"PROJECT": "OPS"}, DC_PAT, json.dumps(run_doc("failed")))
check(r.notices == ["Created OPS-5"], "a notification on Data Center")
r = run(["notify", "move"], {}, DC_PAT, json.dumps(run_doc("succeeded")))
check(r.notices == ["Moved OPS-5 from To Do to Done"], "Data Center finds the runbook's open issue")

print(f"{checks} checks passed")
