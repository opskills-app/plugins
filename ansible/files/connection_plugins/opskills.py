# Copyright the OpSkills authors
# SPDX-License-Identifier: Apache-2.0
"""Ansible connection plugin: reach hosts through OpSkills.

OpSkills gives a step of its Ansible plugin an address and a token while the step runs.
With them, every command Ansible runs on a host and every file it moves is a call to
the OpSkills server, which reaches the host by its agent, or over SSH with the keys it
has pinned. Ansible itself needs no login on the hosts.
"""

from __future__ import annotations

DOCUMENTATION = r"""
name: opskills
short_description: Run tasks on hosts through OpSkills
description:
  - Runs commands and moves files on a host through the OpSkills server, which reaches
    the host by its agent or over SSH.
  - Works only inside a step of the OpSkills Ansible plugin, which sets the server's
    address and a token in the environment.
options:
  host_id:
    description: The host's id in OpSkills. The inventory OpSkills writes sets it.
    type: str
    vars:
      - name: opskills_host_id
  timeout:
    description: Seconds one command on a host may take.
    type: int
    default: 600
    env:
      - name: OPSKILLS_ANSIBLE_COMMAND_TIMEOUT
    vars:
      - name: opskills_command_timeout
"""

import base64
import json
import os
import shlex
import urllib.error
import urllib.request

from ansible.errors import AnsibleConnectionFailure, AnsibleError, AnsibleFileNotFound
from ansible.module_utils.common.text.converters import to_bytes, to_text
from ansible.plugins.connection import ConnectionBase


class Connection(ConnectionBase):
    """Calls to the OpSkills server in place of a connection to the host."""

    transport = "opskills"
    has_pipelining = True

    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self._url = ""
        self._token = ""
        self._host = ""
        # The server is on this machine or a known address: never through a proxy.
        self._opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def _connect(self):
        if not self._connected:
            self._url = os.environ.get("OPSKILLS_BRIDGE_URL", "").rstrip("/")
            self._token = os.environ.get("OPSKILLS_BRIDGE_TOKEN", "")
            if not self._url or not self._token:
                raise AnsibleError("The opskills connection works only inside a step of the OpSkills Ansible plugin.")
            self._host = self.get_option("host_id") or self._play_context.remote_addr
            self._connected = True
        return self

    def _call(self, command, data=b""):
        """Run a command on the host: its exit code and what it wrote, as bytes."""
        self._connect()
        timeout = int(self.get_option("timeout"))
        body = json.dumps(
            {
                "host": self._host,
                "command": command,
                "stdin": base64.b64encode(data).decode("ascii"),
                "timeout_seconds": timeout,
            }
        ).encode("utf-8")
        request = urllib.request.Request(
            self._url + "/api/v1/bridge/exec",
            data=body,
            method="POST",
            headers={"Authorization": "Bearer " + self._token, "Content-Type": "application/json"},
        )
        try:
            with self._opener.open(request, timeout=timeout + 90) as response:
                answer = json.load(response)
        except urllib.error.HTTPError as error:
            # OpSkills says why in the answer's detail.
            try:
                detail = json.load(error).get("detail") or error.reason
            except (ValueError, AttributeError):
                detail = error.reason
            raise AnsibleConnectionFailure("%s (OpSkills answered %s)" % (detail, error.code)) from error
        except (urllib.error.URLError, OSError) as error:
            raise AnsibleConnectionFailure("Could not reach OpSkills at %s: %s" % (self._url, error)) from error
        return answer["exit_code"], base64.b64decode(answer["stdout"]), base64.b64decode(answer["stderr"])

    def exec_command(self, cmd, in_data=None, sudoable=True):
        super().exec_command(cmd, in_data=in_data, sudoable=sudoable)
        return self._call(to_text(cmd), to_bytes(in_data) if in_data else b"")

    def put_file(self, in_path, out_path):
        super().put_file(in_path, out_path)
        try:
            with open(to_bytes(in_path, errors="surrogate_or_strict"), "rb") as source:
                data = source.read()
        except OSError as error:
            raise AnsibleFileNotFound("Could not read %s: %s" % (to_text(in_path), error)) from error
        code, _out, err = self._call("cat > %s" % shlex.quote(to_text(out_path)), data)
        if code != 0:
            raise AnsibleError("Could not write %s on the host: %s" % (to_text(out_path), to_text(err).strip()))

    def fetch_file(self, in_path, out_path):
        super().fetch_file(in_path, out_path)
        code, out, err = self._call("cat %s" % shlex.quote(to_text(in_path)))
        if code != 0:
            raise AnsibleError("Could not read %s on the host: %s" % (to_text(in_path), to_text(err).strip()))
        with open(to_bytes(out_path, errors="surrogate_or_strict"), "wb") as target:
            target.write(out)

    def close(self):
        self._connected = False
