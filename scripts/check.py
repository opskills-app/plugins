#!/usr/bin/env python3
"""Check every plugin folder: a valid manifest whose version matches its Cargo.toml, a
README, and settings OpSkills accepts."""
import pathlib, re, sys, tomllib

ROOT = pathlib.Path(__file__).resolve().parent.parent
TYPES = {"text", "number", "boolean", "choice", "list", "secret"}
problems = []
plugins = sorted(p.parent for p in ROOT.glob("*/opskills-plugin.toml"))
for folder in plugins:
    m = tomllib.loads((folder / "opskills-plugin.toml").read_text())
    where = folder.name
    def bad(msg):
        problems.append(f"{where}: {msg}")
    for k in ("name", "title", "version", "type", "description", "executable", "min_opskills", "license"):
        if not isinstance(m.get(k), str) or not m[k].strip():
            bad(f"missing {k}")
    if m.get("name") != folder.name:
        bad("name must match the folder")
    if not re.fullmatch(r"[a-z0-9][a-z0-9-]{0,39}", m.get("name", "")):
        bad("name must be lowercase letters, digits and dashes")
    for k in ("version", "min_opskills"):
        if not re.fullmatch(r"\d+\.\d+\.\d+", m.get(k, "")):
            bad(f"{k} must be like 1.2.3")
    if m.get("type") != "inventory":
        bad("type must be inventory")
    if m.get("license") != "Apache-2.0":
        bad("license must be Apache-2.0")
    cargo = tomllib.loads((folder / "Cargo.toml").read_text())
    if cargo["package"]["version"] != m.get("version"):
        bad(f"Cargo.toml version {cargo['package']['version']} isn't the manifest's {m.get('version')}")
    if not (folder / "README.md").is_file():
        bad("needs a README.md")
    keys = set()
    for s in m.get("settings", []):
        key = s.get("key", "")
        if not re.fullmatch(r"[A-Z][A-Z0-9_]{0,39}", key):
            bad(f"setting key {key!r} must be uppercase letters, digits and underscores")
        if key in keys:
            bad(f"setting {key} twice")
        keys.add(key)
        if s.get("type") not in TYPES:
            bad(f"setting {key}: type must be one of {sorted(TYPES)}")
        if s.get("type") == "choice" and not s.get("choices"):
            bad(f"setting {key}: a choice needs choices")
        if not s.get("label"):
            bad(f"setting {key}: needs a label")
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
