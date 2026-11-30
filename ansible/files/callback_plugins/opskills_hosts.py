# Copyright the OpSkills authors
# SPDX-License-Identifier: Apache-2.0
"""Ansible callback plugin: tell OpSkills how each host of the step fared.

At the end of a playbook it prints one line for each host of the step that a play ran
on, which OpSkills reads and doesn't show, so a failure marks only the hosts it
happened on.
"""

from __future__ import annotations

DOCUMENTATION = r"""
name: opskills_hosts
type: aggregate
short_description: Tell OpSkills how each host fared
description:
  - Prints a line per host at the end of the playbook, for OpSkills to read.
  - Enabled by the OpSkills Ansible plugin for its steps.
"""

import json
import os

from ansible.plugins.callback import CallbackBase


class CallbackModule(CallbackBase):
    CALLBACK_VERSION = 2.0
    CALLBACK_TYPE = "aggregate"
    CALLBACK_NAME = "opskills_hosts"
    CALLBACK_NEEDS_ENABLED = True
    CALLBACK_NEEDS_WHITELIST = True

    def v2_playbook_on_stats(self, stats):
        try:
            with open(os.environ["OPSKILLS_ANSIBLE_HOSTS"], encoding="utf-8") as source:
                ids = json.load(source)
        except (KeyError, OSError, ValueError):
            return
        lines = []
        for name in sorted(stats.processed.keys()):
            host_id = ids.get(name)
            if host_id is None:
                continue
            summary = stats.summarize(name)
            if summary["unreachable"]:
                lines.append("::host %s failed %s could not be reached." % (host_id, name))
            elif summary["failures"]:
                count = summary["failures"]
                lines.append("::host %s failed %d task%s failed on %s." % (host_id, count, "" if count == 1 else "s", name))
            else:
                lines.append("::host %s ok" % host_id)
        for line in lines:
            self._display.display(line)
        result = os.environ.get("OPSKILLS_ANSIBLE_RESULT")
        if result:
            with open(result, "w", encoding="utf-8") as target:
                json.dump({"hosts": len(lines)}, target)
