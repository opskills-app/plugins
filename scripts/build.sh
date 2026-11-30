#!/bin/bash
# Build a plugin for Linux amd64 and arm64 (static, musl) and package each as
# dist/opskills-plugin-<name>-<version>-linux-<arch>.tar.gz with its manifest, LICENSE,
# README and whatever is in its files/ folder. Needs zig and cargo-zigbuild on the PATH.
set -euo pipefail
plugin="${1:?usage: scripts/build.sh <plugin folder>}"
cd "$(dirname "$0")/.."
manifest="$plugin/opskills-plugin.toml"
value() { sed -n "s/^$1 = \"\(.*\)\"/\1/p" "$manifest" | head -1; }
name=$(value name)
version=$(value version)
exe=$(value executable)
crate=$(sed -n 's/^name = "\(.*\)"/\1/p' "$plugin/Cargo.toml" | head -1)
crate_version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$plugin/Cargo.toml" | head -1)
[ "$version" = "$crate_version" ] || { echo "$manifest has $version but $plugin/Cargo.toml has $crate_version" >&2; exit 1; }
mkdir -p dist
for pair in amd64:x86_64 arm64:aarch64; do
  arch=${pair%%:*}
  target="${pair#*:}-unknown-linux-musl"
  cargo zigbuild --locked --release -p "$crate" --target "$target"
  stage=$(mktemp -d)
  install -m 0755 "target/$target/release/$exe" "$stage/$exe"
  install -m 0644 "$manifest" "$stage/opskills-plugin.toml"
  install -m 0644 LICENSE "$stage/LICENSE"
  install -m 0644 "$plugin/README.md" "$stage/README.md"
  # Files the plugin needs beside its program, in $plugin/files.
  if [ -d "$plugin/files" ]; then
    (cd "$plugin/files" && find . -type f ! -name '*.pyc' -print0 | while IFS= read -r -d '' f; do install -D -m 0644 "$f" "$stage/$f"; done)
  fi
  out="dist/opskills-plugin-$name-$version-linux-$arch.tar.gz"
  tar --sort=name --owner=0 --group=0 --numeric-owner --mtime='2026-01-01 00:00Z' -C "$stage" -czf "$out" .
  rm -rf "$stage"
  echo "$out"
done
