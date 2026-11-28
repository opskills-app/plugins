#!/bin/bash
# Install the Rust toolchain, zig and cargo-zigbuild for release builds on an x86_64
# Linux runner. Versions match the OpSkills core.
set -euo pipefail
RUST_VERSION=1.100
ZIG_VERSION=0.17.1
ZIG_SHA256=3581863e3cbcfd0fce0efc682ce7e9e93da96668a977791d356a26d2a7e9b17a
CARGO_ZIGBUILD_VERSION=0.24.1
rustup toolchain install "$RUST_VERSION" --profile minimal --target x86_64-unknown-linux-musl,aarch64-unknown-linux-musl
rustup default "$RUST_VERSION"
curl -fsSL -o /tmp/zig.tar.xz "https://ziglang.org/download/$ZIG_VERSION/zig-x86_64-linux-$ZIG_VERSION.tar.xz"
echo "$ZIG_SHA256  /tmp/zig.tar.xz" | sha256sum -c -
sudo mkdir -p /opt/zig
sudo tar -xJf /tmp/zig.tar.xz -C /opt/zig --strip-components=1
echo /opt/zig >> "${GITHUB_PATH:-/dev/null}"
export PATH=/opt/zig:$PATH
cargo install cargo-zigbuild --version "$CARGO_ZIGBUILD_VERSION" --locked --quiet
