#!/usr/bin/env python3
"""A stand-in for the OpSkills bridge, for testing the plugin without OpSkills.

It answers POST /api/v1/bridge/exec like OpSkills does, but runs each command on this
machine, in a folder of its own for each host (the folder is the host's HOME), so a test
can see which "host" a task ran on. Usage: fake_bridge.py <port> <token> <hosts folder>.
"""
import base64, http.server, json, os, subprocess, sys

PORT, TOKEN, ROOT = int(sys.argv[1]), sys.argv[2], sys.argv[3]
# Hosts this bridge knows; a call for any other host is refused, like a host the step's
# token doesn't cover. One of them can't be reached.
KNOWN = {"id-web1": "web1", "id-web2": "web2", "id-db1": "db1"}
DOWN = {"id-down": "down1"}


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def answer(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_POST(self):
        call = json.loads(self.rfile.read(int(self.headers.get("Content-Length", "0"))))
        if self.path != "/api/v1/bridge/exec" or self.headers.get("Authorization") != "Bearer " + TOKEN:
            return self.answer(401, {"detail": "This token isn't valid: a step's token works only while the step runs."})
        host = call["host"]
        if host in DOWN:
            return self.answer(502, {"detail": "%s didn't take the call. Check that it is online." % DOWN[host]})
        if host not in KNOWN:
            return self.answer(403, {"detail": "%s isn't a host this step can reach." % host})
        home = os.path.join(ROOT, KNOWN[host])
        os.makedirs(home, exist_ok=True)
        with open(os.path.join(ROOT, "calls.log"), "a") as log:
            log.write("%s\t%s\n" % (KNOWN[host], call["command"][:200].replace("\n", " ")))
        env = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "HOME": home, "LANG": "C.UTF-8"}
        done = subprocess.run(["/bin/sh", "-c", call["command"]], input=base64.b64decode(call.get("stdin") or ""), capture_output=True, cwd=home, env=env)
        self.answer(200, {"exit_code": done.returncode, "stdout": base64.b64encode(done.stdout).decode(), "stderr": base64.b64encode(done.stderr).decode()})


http.server.ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
