# Contributing

Thank you for helping. Plugins here are licensed under the Apache License 2.0, and so
are contributions: by sending a pull request you agree that your contribution is
licensed under it (section 5 of the license). No separate agreement is needed.

- Open an issue first for a new plugin, so we can agree on its settings and mapping.
- Keep plugins small: a static program, no runtime to install on the OpSkills server.
- Never take credentials from what a plugin lists; only from its settings.
- `cargo clippy --all-targets -- -D warnings` and `cargo test` must pass.
- A runbook template is a runbook file with its test cases: see
  [templates/README.md](templates/README.md). `scripts/templates.py check` and
  `templates/tests/server.sh` must pass.
- Report security problems privately (see [SECURITY.md](SECURITY.md)), not in issues.
