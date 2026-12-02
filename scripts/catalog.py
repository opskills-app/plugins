#!/usr/bin/env python3
"""Build catalog.json from every plugin release's catalog-entry.json asset, and from
every templates release's templates-entry.json.

Usage: scripts/catalog.py <repo> <output file>. Needs the gh CLI, signed in.
"""
import datetime, json, re, subprocess, sys

repo, out = sys.argv[1], sys.argv[2]
tags = subprocess.run(["gh", "release", "list", "--repo", repo, "--limit", "1000", "--json", "tagName", "--jq", ".[].tagName"], check=True, capture_output=True, text=True).stdout.split()
plugins = {}
templates = []
for tag in tags:
    if not re.fullmatch(r"[a-z0-9-]+-v\d+\.\d+\.\d+", tag):
        continue
    if tag.startswith("templates-v"):
        # The runbook templates: one archive per version, for every platform.
        raw = subprocess.run(["gh", "release", "download", tag, "--repo", repo, "--pattern", "templates-entry.json", "--output", "-"], capture_output=True, text=True)
        if raw.returncode != 0:
            print(f"{tag}: no templates-entry.json, skipped", file=sys.stderr)
            continue
        templates.append(json.loads(raw.stdout))
        continue
    raw = subprocess.run(["gh", "release", "download", tag, "--repo", repo, "--pattern", "catalog-entry.json", "--output", "-"], capture_output=True, text=True)
    if raw.returncode != 0:
        print(f"{tag}: no catalog-entry.json, skipped", file=sys.stderr)
        continue
    entry = json.loads(raw.stdout)
    p = plugins.setdefault(entry["name"], {k: entry[k] for k in ("name", "title", "type", "description", "license", "homepage")})
    # The newest release's description and title win.
    p["versions"] = p.get("versions", []) + [entry["release"]]

def key(v):
    return tuple(int(x) for x in v["version"].split("."))

catalog = {
    "format": 1,
    "generated_at": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    "plugins": [],
}
for name in sorted(plugins):
    p = plugins[name]
    p["versions"].sort(key=key, reverse=True)
    catalog["plugins"].append(p)
if templates:
    # A key of its own: OpSkills before 0.39.0 passes over it, and would have listed a
    # plugin entry under Settings > Plugins.
    templates.sort(key=key, reverse=True)
    catalog["templates"] = {"versions": templates}
with open(out, "w") as f:
    json.dump(catalog, f, indent=1, sort_keys=True)
    f.write("\n")
print(f"{out}: " + ", ".join([f"{p['name']} {[v['version'] for v in p['versions']]}" for p in catalog["plugins"]] + [f"templates {[v['version'] for v in templates]}"]))
