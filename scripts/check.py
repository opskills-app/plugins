#!/usr/bin/env python3
"""Check every plugin folder: a valid manifest whose version matches its Cargo.toml, a
README, and settings OpSkills accepts. And the lock file: no TLS library but rustls on
ring."""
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

    def needs(version):
        return tuple(int(x) for x in m.get("min_opskills", "0.0.0").split(".")) < version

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
        if needs((0, 32, 0)):
            bad("[[provides]] needs min_opskills 0.32.0 or later")
        seen = set()
        for p in provides:
            kind, name = p.get("type"), p.get("name", "")
            owner = f"{name or '?'}: "
            if kind not in ("inventory", "step", "notification"):
                bad(f"{owner}type must be inventory, step or notification")
            if kind == "notification" and needs((0, 42, 0)):
                bad(f"{owner}a notification needs min_opskills 0.42.0 or later")
            if not re.fullmatch(NAME, name) or (kind, name) in seen:
                bad(f"{owner}each thing needs a name of its own, in lowercase letters, digits and dashes")
            seen.add((kind, name))
            if not p.get("title") or len(p["title"]) > 80 or len(p.get("description", "")) > 500:
                bad(f"{owner}a title of 1 to 80 characters and a description of at most 500")
            if kind != "step" and ("scope" in p or "bridge" in p):
                bad(f"{owner}only a step has a scope or the bridge")
            if p.get("scope", "host") not in ("host", "group", "run"):
                bad(f"{owner}scope must be host, group or run")
            if p.get("scope") == "run" and needs((0, 43, 0)):
                bad(f"{owner}scope run needs min_opskills 0.43.0 or later")
            if not isinstance(p.get("bridge", False), bool):
                bad(f"{owner}bridge must be true or false")
            args = p.get("args", [])
            if not isinstance(args, list) or len(args) > 20 or any(not isinstance(a, str) or not a or len(a) > 200 for a in args):
                bad(f"{owner}args must be at most 20 words")
            settings(owner, p.get("settings", []))
        connection = m.get("connection")
        if connection is not None:
            # Both reach the program as OPSKILLS_CONFIG_<KEY>: a connection's keys are its own.
            owner = "[connection]: "
            if needs((0, 41, 0)):
                bad(f"{owner}a connection needs min_opskills 0.41.0 or later")
            if not connection.get("title") or len(connection["title"]) > 80 or len(connection.get("description", "")) > 500:
                bad(f"{owner}a title of 1 to 80 characters and a description of at most 500")
            check = connection.get("check", [])
            if not isinstance(check, list) or len(check) > 20 or any(not isinstance(a, str) or not a or len(a) > 200 for a in check):
                bad(f"{owner}check must be at most 20 words")
            items = connection.get("settings", [])
            if not 1 <= len(items) <= 30:
                bad(f"{owner}a connection has 1 to 30 settings")
            settings(owner, items)
            theirs = {s.get("key") for p in provides for s in p.get("settings", [])}
            for s in items:
                if s.get("key") in theirs:
                    bad(f"{owner}setting {s.get('key')} is also a setting of something the plugin provides")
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
# TLS is rustls on ring: every plugin is one static program, built without a C compiler.
# A dependency update can switch that without a line of ours changing (ureq 3.6 did), so
# the lock file is read for the crates that would bring another TLS library in.
UNWANTED = ("aws-lc-rs", "aws-lc-sys", "aws-lc-fips-sys", "native-tls", "openssl-sys")
locked = {p["name"] for p in tomllib.loads((ROOT / "Cargo.lock").read_text()).get("package", [])}
for name in UNWANTED:
    if name in locked:
        problems.append(f"Cargo.lock has {name}: the plugins use rustls with ring only (see use_ring in a plugin's main.rs)")
for p in problems:
    print(p, file=sys.stderr)
if problems:
    sys.exit(1)
print("checked:", ", ".join(p.name for p in plugins))
