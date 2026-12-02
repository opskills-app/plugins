#!/usr/bin/env python3
"""Try the templates on a real OpSkills server.

Usage: templates/tests/run.py --url http://127.0.0.1:18700 --password <admin password>
           [--host NAME=need,need ...] [--only SLUG ...] [--var KEY=VALUE ...]

First every template is imported with check=true: OpSkills' own reader says whether it
is a runbook. Then the cases in cases.py are run, each on every host that has what the
case needs. The OpSkills server itself is the host "local" and has only the basics;
`--host web-1=root,openssl` names an enrolled host and what is installed there.

Only the standard library is used. A case may need files made with the openssl program
on this machine; such cases are skipped when it isn't there.
"""
import argparse, http.cookiejar, json, pathlib, sys, time, urllib.error, urllib.parse, urllib.request

HERE = pathlib.Path(__file__).resolve().parent
TEMPLATES = HERE.parent
sys.path.insert(0, str(HERE))
import cases as case_list  # noqa: E402

TEST_PASSWORD = "templates-test-123456"
# With --show: print every run's output, to read what a template says.
SHOW = False


class Api:
    def __init__(self, url):
        self.url = url.rstrip("/")
        self.opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()))

    def call(self, method, path, body=None, raw=None, ok=(200, 201, 204)):
        data = raw if raw is not None else (json.dumps(body).encode() if body is not None else None)
        req = urllib.request.Request(f"{self.url}/api/v1{path}", data=data, method=method)
        req.add_header("X-OpSkills-Request", "1")
        if raw is not None:
            req.add_header("Content-Type", "application/octet-stream")
        elif body is not None:
            req.add_header("Content-Type", "application/json")
        try:
            with self.opener.open(req, timeout=120) as res:
                status, text = res.status, res.read().decode()
        except urllib.error.HTTPError as e:
            status, text = e.code, e.read().decode()
        if status not in ok:
            raise RuntimeError(f"{method} {path}: {status} {text[:400]}")
        try:
            return json.loads(text) if text else None
        except ValueError:
            return text

    def sign_in(self, password):
        """As admin. A fresh server makes its admin choose a password first."""
        try:
            self.call("POST", "/auth/login", {"username": "admin", "password": TEST_PASSWORD})
            return
        except RuntimeError:
            pass
        self.call("POST", "/auth/login", {"username": "admin", "password": password})
        self.call("POST", "/auth/password", {"current_password": password, "new_password": TEST_PASSWORD})
        self.call("POST", "/auth/login", {"username": "admin", "password": TEST_PASSWORD})

    def wait(self, run_id, seconds=900):
        end = time.time() + seconds
        while time.time() < end:
            run = self.call("GET", f"/runs/{run_id}")
            if run["status"] not in ("pending", "queued", "running", "waiting"):
                return run
            time.sleep(0.4)
        raise RuntimeError(f"run {run_id} didn't end in {seconds} s")

    def output(self, run_id):
        return self.call("GET", f"/runs/{run_id}/logs.txt")

    def command(self, host_id, script, what):
        """Run a script on a host (or on the server), for a case's setup and checks."""
        targets = {"hosts": [host_id]} if host_id else {}
        run = self.call("POST", "/runs/adhoc", {"command": script, "name": what, "targets": targets, "timeout_seconds": 600})
        done = self.wait(run["id"])
        return done["status"] == "succeeded", self.output(run["id"])


def template_files():
    return sorted(TEMPLATES.glob("*/*.yaml"))


def check_all(api):
    """Every template through the server's reader. Returns what was refused."""
    files = [{"name": str(p.relative_to(TEMPLATES)), "content": p.read_text()} for p in template_files()]
    report = api.call("POST", "/runbooks/import?check=true", {"files": files})
    refused = [(r["file"], r["problems"]) for r in report["runbooks"] if r["problems"] or r["action"] == "refuse"]
    return len(files), refused


def fill(value, variables):
    if isinstance(value, str):
        for k, v in variables.items():
            value = value.replace("{" + k + "}", v)
    return value


def run_case(api, case, host, host_id, variables):
    """One case on one host. Returns a list of what went wrong (empty: passed)."""
    slug = case["template"]
    path = next((p for p in template_files() if p.stem == slug), None)
    if path is None:
        return [f"there is no template {slug}"]
    wrong = []
    if case.get("prepare"):
        ok, out = api.command(host_id, fill(case["prepare"], variables), f"prepare {slug}")
        if not ok:
            return [f"the preparation failed:\n{out}"]
    # The template with this host as its target; an import finds it again by its slug.
    text = path.read_text()
    if host_id:
        text += f"targets:\n  hosts:\n    - {host}\n"
    report = api.call("POST", "/runbooks/import", {"files": [{"name": path.name, "content": text}]})
    item = report["runbooks"][0]
    if item["problems"] or not item.get("id"):
        return [f"the import was refused: {item['problems']}"]
    runbook = item["id"]
    inputs = {}
    for name, value in case.get("inputs", {}).items():
        if isinstance(value, dict):  # a file: {"name": ..., "content": bytes or a function of variables}
            content = value["content"](variables) if callable(value["content"]) else value["content"]
            if content is None:
                return ["skip: this machine can't make the file the case needs"]
            up = api.call("POST", f"/runbooks/{runbook}/files?name={urllib.parse.quote(value['name'])}", raw=content)
            inputs[name] = up["id"]
        else:
            inputs[name] = fill(value, variables)
    run = api.call("POST", f"/runbooks/{runbook}/runs", {"inputs": inputs})
    done = api.wait(run["id"])
    out = api.output(run["id"])
    want = case.get("expect", "succeeded")
    if done["status"] != want:
        wrong.append(f"the run {done['status']}, expected {want}")
    for text in case.get("output", []):
        if fill(text, variables) not in out:
            wrong.append(f"the output lacks: {fill(text, variables)}")
    for text in case.get("not_output", []):
        if fill(text, variables) in out:
            wrong.append(f"the output has: {fill(text, variables)}")
    if case.get("after"):
        ok, after = api.command(host_id, fill(case["after"], variables), f"check {slug}")
        if not ok:
            wrong.append(f"the check afterwards failed:\n{after}")
    if SHOW:
        print("\n".join("     | " + line.split("\t", 3)[-1] for line in out.rstrip().split("\n")))
    if wrong:
        # The end of the output says most; all of it is on the run's page.
        lines = [line.split("\t", 3)[-1] for line in out.rstrip().split("\n")]
        wrong.append("the run's output" + (", its last 15 lines" if len(lines) > 15 else "") + ":\n" + "\n".join(lines[-15:]))
    return wrong


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--url", required=True)
    p.add_argument("--password", required=True)
    p.add_argument("--host", action="append", default=[], help="NAME=need,need: an enrolled host and what it has")
    p.add_argument("--local", default="", help="what the server itself has, beyond the basics")
    p.add_argument("--only", action="append", default=[])
    p.add_argument("--var", action="append", default=[], help="KEY=VALUE, for {KEY} in the cases")
    p.add_argument("--show", action="store_true", help="print each run's output")
    a = p.parse_args()
    global SHOW
    SHOW = a.show
    api = Api(a.url)
    api.sign_in(a.password)

    total, refused = check_all(api)
    for file, problems in refused:
        print(f"REFUSED {file}: {'; '.join(problems)}")
    print(f"{total - len(refused)} of {total} templates are runbooks OpSkills takes.")
    failed = len(refused)

    variables = dict(v.split("=", 1) for v in a.var)
    known = {h["name"]: h["id"] for h in api.call("GET", "/hosts")}
    hosts = [("local", None, set(filter(None, a.local.split(","))))]
    for spec in a.host:
        name, _, needs = spec.partition("=")
        if name not in known:
            sys.exit(f"The server has no host {name}.")
        hosts.append((name, known[name], set(filter(None, needs.split(",")))))

    ran = passed = skipped = 0
    tried = set()
    for case in case_list.CASES:
        if a.only and case["template"] not in a.only:
            continue
        for host, host_id, has in hosts:
            if not set(case.get("needs", [])) <= has:
                continue
            label = f"{case['template']}: {case['what']} [{host}]"
            wrong = run_case(api, case, host, host_id, {**variables, "host": host})
            if wrong and wrong[0].startswith("skip:"):
                skipped += 1
                print(f"skip {label} ({wrong[0][6:]})")
                continue
            ran += 1
            tried.add(case["template"])
            if wrong:
                failed += 1
                print(f"FAIL {label}")
                for w in wrong:
                    print("     " + w.replace("\n", "\n     "))
            else:
                passed += 1
                print(f"ok   {label}")
    untried = sorted({p.stem for p in template_files()} - tried)
    print(f"{passed} of {ran} cases passed, {skipped} skipped; {len(tried)} of {total} templates were run.")
    if untried and not a.only:
        print("Not run here (nothing these hosts have covers them): " + ", ".join(untried))
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
