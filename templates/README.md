# Runbook templates

Runbooks for everyday jobs, which OpSkills (0.39.0 or later) offers under
**Runbooks > Templates**. Someone picks one, sees what it does, and it opens in the
editor as a runbook of their own. A template is a
[runbook file](https://github.com/opskills-app/opskills/blob/main/docs/runbook-files.md),
nothing more, in the folder of its group.

| Group | Templates |
|---|---|
| [Files](files/) | Check that a file contains a text; check that a file or folder exists; rotate a file; empty a file; convert Windows line endings; delete old files in a folder; wait for a file |
| [Linux hosts](linux/) | Check disk space; show a host's facts; restart a systemd service; show failed systemd units; install a package; apply package updates; check whether a host needs a reboot; run a script from a URL |
| [Network](network/) | Wait until a port answers; wait until a URL answers |
| [Certificates](certificates/) | Check when a site's certificate expires; check when certificate files expire; show what a certificate holds; put a certificate and its key in place |
| [Java keystores](java-keystores/) | List what is in a keystore; check it for certificates that expire; import a certificate; remove an entry; create a key pair with a certificate request |
| [Amazon S3](aws-s3/) | List what is in a bucket; copy or move files; sync a folder; delete objects; create or remove a bucket |
| [Puppet](puppet/) | Apply a manifest |
| [Ansible](ansible/) | Run a playbook on the host itself |
| [Docker](docker/) | List a host's containers; check that containers are running; restart a container; show a container's logs; run a command in a container; run a container from a new image; update a Compose project; clean up what Docker no longer uses |
| [Kubernetes with kubectl](kubectl/) | Check a cluster's nodes and pods; apply manifests; restart a workload; install or upgrade a Helm release |

They are released together, as `opskills-templates-<version>.tar.gz`, and named in the
signed catalog, so OpSkills checks them like plugins. A server without internet access
takes the same files with **Runbooks > Import**.

## What a template may hold

- **Inputs and steps, and the options a step has.** No hosts, schedules, notifications,
  vault secrets, rollout, calls to other runbooks, plugin steps or approval steps: those
  belong to the workspace of whoever uses the template. `scripts/templates.py check`
  refuses them.
- **The file's name is the template's id**, and its `slug`. It doesn't change once
  released.
- **A description that says what it does, what it changes and what it needs on the
  host.** It is all someone reads before they open it.
- **Plain `/bin/sh`**, for Debian, Red Hat and its relatives, SUSE and Alpine (BusyBox).
  No bash, no GNU-only options without a fallback.
- **A missing program is said in a sentence**, with exit code 2, before anything is
  changed: "This host has no openssl, which this runbook reads certificates with."
- **What deletes starts as a dry run**: an input `dry_run` that is on unless turned off.
- **What replaces a file keeps the old one** beside it.
- **No two opening braces in a row** except OpSkills' own `{{ inputs.x }}`: a program's
  own placeholders (Docker's `--format`) are put together from single braces (see the
  Docker templates).
- **Values go into variables first**: `file={{ inputs.path }}`, then `"$file"`. OpSkills
  puts each value in as one quoted word, so this is safe for any value.
- **Steps have a home folder of their own** (the run's work folder) and a bare
  environment. A template that needs a user's settings finds the real home folder (see
  the S3 templates).

## Trying them

`scripts/templates.py check` looks at the files. The real test runs them:

```bash
templates/tests/server.sh   # the OpSkills version in templates.toml, in a container:
                            # every template through its reader, and the ones that
                            # need nothing special run on the server itself (CI does this)
templates/tests/rig.sh      # the same server with seven kinds of host: Alpine with
                            # openssl, Java, the aws program and Ansible; Debian with
                            # systemd and Puppet; Rocky Linux; openSUSE; a host with
                            # Docker and Compose; a host with kubectl and helm beside a
                            # small cluster; and moto for S3
```

`tests/cases.py` has the cases: for each template, what the host is set up with, the
inputs, how the run should end, what its output must say, and what must be true on the
host afterwards. A new template comes with its cases, and a case for the host that
lacks what it needs.

## Releasing

Raise `version` in `templates.toml` and add `releases/v<version>.md` in the same pull
request. When it merges, the templates are tagged `templates-v<version>`, built,
attested and published, and the signed catalog names the new archive. `min_opskills` is
the oldest OpSkills that reads every template; the tests run on exactly that version.
