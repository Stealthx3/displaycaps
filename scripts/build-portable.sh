#!/usr/bin/env bash
# SPDX-License-Identifier: LGPL-2.1-or-later
# Adapted from AudioCaps v1.0.0 (commit 24ef6cd) scripts/build-portable.sh: DisplayCaps crates and
# libraries (no audio stack to stage).
# Release build for packaging: builds the CLI and libdisplaycaps.so.1 in an Ubuntu 24.04 container
# (glibc 2.39), so the binaries run in the freedesktop 24.08 Flatpak runtime and in core24 snaps.
# Also collects the Ubuntu libraries a core24 snap must stage. Output: target/portable/.
# Run in the build VM: scripts/lab.sh run 'bash scripts/build-portable.sh'
set -euo pipefail
cd "$(dirname "$0")/.."
img=docker.io/library/ubuntu:24.04
toolchain="$(sed -n 's/^channel = "\(.*\)"/\1/p' rust-toolchain.toml)"
cache="$HOME/.cache/displaycaps-portable"
mkdir -p target/portable "$cache/cargo" "$cache/rustup"
# Host networking: the guest's rootless podman network stalls on apt.
podman run --rm --network=host --userns=keep-id -u 0 \
  -v "$PWD:/src:Z" -v "$cache/cargo:/cargo:Z" -v "$cache/rustup:/rustup:Z" \
  -e CARGO_HOME=/cargo -e RUSTUP_HOME=/rustup -e CARGO_TARGET_DIR=/src/target/portable/build \
  -e TOOLCHAIN="$toolchain" -e HOST_UID="$(id -u)" -e HOST_GID="$(id -g)" \
  "$img" bash -euo pipefail -c '
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends ca-certificates curl build-essential pkg-config \
      clang libclang-dev libdrm-dev libwayland-dev libdbus-1-dev libxcb1-dev >/dev/null
    if [ ! -x /cargo/bin/cargo ]; then
      curl -sSf https://sh.rustup.rs | sh -s -- -y -q --no-modify-path --profile minimal --default-toolchain "$TOOLCHAIN"
    fi
    export PATH=/cargo/bin:$PATH
    cd /src
    cargo build -q --release --locked -p displaycaps-cli -p displaycaps-ffi
    out=/src/target/portable
    cp "$CARGO_TARGET_DIR/release/displaycaps" "$out/"
    cp "$CARGO_TARGET_DIR/release/libdisplaycaps.so" "$out/libdisplaycaps.so.1"
    cp include/displaycaps.h "$out/"
    ldd "$out/displaycaps" "$out/libdisplaycaps.so.1" | awk "/=> \\//{print \$3}" | sort -u > "$out/needed-libs.txt"
    objdump -T "$out/displaycaps" "$out/libdisplaycaps.so.1" | grep -o "GLIBC_[0-9.]*" | sort -uV | tail -1 > "$out/glibc.txt"
    rm -rf "$out/ubuntu-libs"; mkdir -p "$out/ubuntu-libs"
    xargs -a "$out/needed-libs.txt" cp -L -t "$out/ubuntu-libs/"
    chown -R "$HOST_UID:$HOST_GID" "$out"
  '
echo "portable: $(ls target/portable | tr '\n' ' ') ; needs $(cat target/portable/glibc.txt)"
