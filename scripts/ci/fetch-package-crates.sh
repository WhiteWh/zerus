#!/usr/bin/env bash
# The offline notice collector resolves each shipped manifest separately.
# A release build can leave dev-only metadata dependencies out of the cache.
set -euo pipefail
cd "$(dirname "$0")/../.."
target="${1:?expected a package Rust target}"
fetch_metadata() {
    cargo metadata --locked --format-version 1 --filter-platform "$target" --manifest-path "$@" > /dev/null
}
fetch_metadata Cargo.toml
fetch_metadata services/mobile/connector/Cargo.toml
fetch_metadata client/src-tauri/Cargo.toml --features video
