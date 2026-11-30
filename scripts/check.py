#!/usr/bin/env python3
"""Check every plugin folder: a valid manifest whose version matches its Cargo.toml, a
README, and settings OpSkills accepts."""
import pathlib, re, sys, tomllib

ROOT = pathlib.Path(__file__).resolve().parent.parent
TYPES = {"text", "number", "boolean", "choice", "list", "secret", "block"}
NAME = r"[a-z0-9][a-z0-9-]{0,39}"
problems = []
plugins = sorted(p.parent for p in ROOT.glob("*/opskills-plugin.toml"))
for folder in plugins:
    m = tomllib.loads((folder / "opskills-plugin.toml").read_text())
    where = folder.name
    def bad(msg):
        problems.append(f"{where}: {msg}")

    def settings(owner, items):
        keys = set()
        for s in items:
            key = s.get("key", "")
            if not re.fullmatch(r"[A-Z][A-Z0-9_]{0,39}", key):
                bad(f"{owner}setting key {key!r} must be uppercase letters, digits and underscores")
            if key in keys:
                bad(f"{owner}setting {key} twice")
            keys.add(key)
            if s.get("type") not in TYPES:
                bad(f"{owner}setting {key}: type must be one of {sorted(TYPES)}")
            if s.get("type") == "choice" and not s.get("choices"):
                bad(f"{owner}setting {key}: a choice needs choices")
            if s.get("type") == "choice" and "default" in s and s["default"] not in s.get("choices", []):
                bad(f"{owner}setting {key}: the default must be one of the choices")
            if not s.get("label"):
                bad(f"{owner}setting {key}: needs a label")
        if len(items) > 50:
            bad(f"{owner}at most 50 settings")

    for k in ("name", "title", "version", "description", "executable", "min_opskills", "license"):
        if not isinstance(m.get(k), str) or not m[k].strip():
            bad(f"missing {k}")
    if m.get("name") != folder.name:
        bad("name must match the folder")
    if not re.fullmatch(NAME, m.get("name", "")):
        bad("name must be lowercase letters, digits and dashes")
    for k in ("version", "min_opskills"):
        if not re.fullmatch(r"\d+\.\d+\.\d+", m.get(k, "")):
            bad(f"{k} must be like 1.2.3")
    if len(m.get("description", "")) > 500 or len(m.get("title", "")) > 80:
        bad("a title of at most 80 characters and a description of at most 500")
    provides = m.get("provides", [])
    if provides:
        # A plugin that lists what it provides: each thing has its own settings.
        if "type" in m or "settings" in m:
            bad("with [[provides]], type and settings belong to each thing it provides, not the top")
        if tuple(int(x) for x in m.get("min_opskills", "0.0.0").split(".")) < (0, 32, 0):
            bad("[[provides]] needs min_opskills 0.32.0 or later")
        seen = set()
        for p in provides:
            kind, name = p.get("type"), p.get("name", "")
            owner = f"{name or '?'}: "
            if kind not in ("inventory", "step"):
                bad(f"{owner}type must be inventory or step")
            if not re.fullmatch(NAME, name) or (kind, name) in seen:
                bad(f"{owner}each thing needs a name of its own, in lowercase letters, digits and dashes")
            seen.add((kind, name))
            if not p.get("title") or len(p["title"]) > 80 or len(p.get("description", "")) > 500:
                bad(f"{owner}a title of 1 to 80 characters and a description of at most 500")
            if kind != "step" and ("scope" in p or "bridge" in p):
                bad(f"{owner}only a step has a scope or the bridge")
            if p.get("scope", "host") not in ("host", "group"):
                bad(f"{owner}scope must be host or group")
            if not isinstance(p.get("bridge", False), bool):
                bad(f"{owner}bridge must be true or false")
            args = p.get("args", [])
            if not isinstance(args, list) or len(args) > 20 or any(not isinstance(a, str) or not a or len(a) > 200 for a in args):
                bad(f"{owner}args must be at most 20 words")
            settings(owner, p.get("settings", []))
    else:
        if m.get("type") != "inventory":
            bad("type must be inventory, or the plugin lists what it provides in [[provides]]")
        settings("", m.get("settings", []))
    if m.get("license") != "Apache-2.0":
        bad("license must be Apache-2.0")
    cargo = tomllib.loads((folder / "Cargo.toml").read_text())
    if cargo["package"]["version"] != m.get("version"):
        bad(f"Cargo.toml version {cargo['package']['version']} isn't the manifest's {m.get('version')}")
    if not (folder / "README.md").is_file():
        bad("needs a README.md")
    for pattern in m.get("env", []):
        if not re.fullmatch(r"[A-Z][A-Z0-9_]*\*?", pattern):
            bad(f"env {pattern!r} must be a variable name, or a prefix ending in *")
if not plugins:
    problems.append("no plugins found")
for p in problems:
    print(p, file=sys.stderr)
if problems:
    sys.exit(1)
print("checked:", ", ".join(p.name for p in plugins))
