#!/usr/bin/env python3
"""Check the runbook templates, and build their archive.

Usage: scripts/templates.py check
       scripts/templates.py build [output folder, default dist]

A template is a runbook file, templates/<category>/<slug>.yaml. The archive,
opskills-templates-<version>.tar.gz, holds index.json and the files; the same commit
always gives the same bytes. OpSkills reads each file with its own reader, so this
script only checks what makes a file a template: its slug, its place, and that it names
nothing a workspace might not have.
"""
import gzip, hashlib, io, json, pathlib, re, sys, tarfile, tomllib

ROOT = pathlib.Path(__file__).resolve().parent.parent
HOME = ROOT / "templates"
SLUG = r"[a-z0-9][a-z0-9-]{0,62}"
# Top-level keys a template can't have: they belong to a workspace, not to a template.
NOT_IN_A_TEMPLATE = ("targets", "schedules", "notifications", "secrets", "enabled", "one_at_a_time", "rollout")
# Kinds of step that name another runbook, a plugin or an inventory source.
NOT_A_TEMPLATE_STEP = ("call", "plugin", "refresh", "approval")
MAX_FILE = 64 * 1024
MAX_TEMPLATES = 500


def load():
    """The settings, and every template as (category, slug, path, text), with what is wrong."""
    problems = []
    meta = tomllib.loads((HOME / "templates.toml").read_text())
    for key in ("version", "min_opskills"):
        if not re.fullmatch(r"\d+\.\d+\.\d+", str(meta.get(key, ""))):
            problems.append(f"templates.toml: {key} must be like 1.2.3")
    categories = meta.get("category", [])
    ids = [c.get("id", "") for c in categories]
    for c in categories:
        if not re.fullmatch(SLUG, c.get("id", "")):
            problems.append(f"templates.toml: category id {c.get('id')!r} must be lowercase letters, digits and dashes")
        if not c.get("title") or not c.get("description"):
            problems.append(f"templates.toml: category {c.get('id')} needs a title and a description")
    if len(set(ids)) != len(ids):
        problems.append("templates.toml: a category id twice")
    templates, seen = [], {}
    for path in sorted(HOME.glob("*/*.yaml")):
        category, slug = path.parent.name, path.stem
        where = f"{category}/{path.name}"
        text = path.read_text()
        templates.append((category, slug, path, text))

        def bad(msg, where=where):
            problems.append(f"{where}: {msg}")

        if category not in ids:
            bad(f"templates.toml has no category {category}")
        if not re.fullmatch(SLUG, slug):
            bad("the file's name must be lowercase letters, digits and dashes")
        if slug in seen:
            bad(f"{seen[slug]} has the same name; a template's name is its id")
        seen[slug] = where
        if len(text.encode()) > MAX_FILE:
            bad(f"larger than {MAX_FILE} bytes")
        if "\t" in text:
            bad("has a tab; YAML is indented with spaces")
        if "\r" in text:
            bad("has Windows line endings")
        lines = text.split("\n")
        if lines[0] != "opskills: runbook/v1":
            bad("the first line must be `opskills: runbook/v1`")
        if f"slug: {slug}" not in lines:
            bad(f"needs the line `slug: {slug}`, the file's name")
        if lines.count("---") or text.count("\nopskills:") or sum(1 for line in lines if line.startswith("slug:")) != 1:
            bad("one runbook in a file")
        top = {m.group(1) for m in (re.match(r"([a-z_]+):", line) for line in lines) if m}
        for key in ("name", "description", "tags", "steps"):
            if key not in top:
                bad(f"needs {key}")
        for key in NOT_IN_A_TEMPLATE:
            if key in top:
                bad(f"a template has no {key}: whoever uses it sets that")
        for kind in NOT_A_TEMPLATE_STEP:
            if re.search(rf"^\s+(- )?{kind}:", text, re.M):
                bad(f"a template has no {kind} step")
        if re.search("[\\u2013\\u2014]", text):
            bad("has a long dash; write a comma, a colon or two sentences")
    if len(templates) > MAX_TEMPLATES:
        problems.append(f"more than {MAX_TEMPLATES} templates")
    for c in ids:
        if not any(t[0] == c for t in templates):
            problems.append(f"templates.toml: category {c} has no templates")
    return meta, templates, problems


def index(meta, templates):
    return {
        "format": 1,
        "version": meta["version"],
        "min_opskills": meta["min_opskills"],
        "categories": [{"id": c["id"], "title": c["title"], "description": c["description"]} for c in meta["category"]],
        "templates": [{"id": slug, "category": category, "file": f"{category}/{slug}.yaml"} for category, slug, _, _ in templates],
    }


def build(meta, templates, out):
    """Write the archive. Fixed times, owners and order: the bytes depend on the files only."""
    files = [("index.json", (json.dumps(index(meta, templates), indent=1, sort_keys=True) + "\n").encode())]
    files += [(f"{category}/{slug}.yaml", text.encode()) for category, slug, _, text in templates]
    files.append(("LICENSE", (ROOT / "LICENSE").read_bytes()))
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w", format=tarfile.USTAR_FORMAT) as tar:
        for name, data in sorted(files):
            info = tarfile.TarInfo(f"opskills-templates/{name}")
            info.size, info.mode, info.mtime = len(data), 0o644, 1767225600  # 2026-01-01
            info.uid = info.gid = 0
            info.uname = info.gname = ""
            tar.addfile(info, io.BytesIO(data))
    out.mkdir(parents=True, exist_ok=True)
    path = out / f"opskills-templates-{meta['version']}.tar.gz"
    with open(path, "wb") as f, gzip.GzipFile(fileobj=f, mode="wb", mtime=0, filename="") as gz:
        gz.write(raw.getvalue())
    return path


def main():
    what = sys.argv[1] if len(sys.argv) > 1 else "check"
    meta, templates, problems = load()
    if problems:
        print("\n".join(problems), file=sys.stderr)
        sys.exit(1)
    if what == "check":
        print(f"{len(templates)} templates in {len(meta['category'])} categories, version {meta['version']}: fine")
    elif what == "build":
        path = build(meta, templates, pathlib.Path(sys.argv[2]) if len(sys.argv) > 2 else ROOT / "dist")
        digest = hashlib.sha256(path.read_bytes()).hexdigest()
        print(f"{path} ({len(templates)} templates, sha256 {digest})")
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main()
