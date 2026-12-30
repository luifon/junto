#!/bin/sh
# The optional Windows job rust-windows-release, which is run before a release (docs/release.md):
# the client in release form with the line tables of a release package (packaging/README.md). The
# backtrace of a panic report names the functions of the program (ADR 0757, ADR 0905).
set -eu
cd "$(dirname "$0")/../.."
CARGO_PROFILE_RELEASE_DEBUG=line-tables-only cargo test --no-fail-fast --locked --release \
    -p junto-client --lib panics::
