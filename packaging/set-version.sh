#!/usr/bin/env bash
# Sets the workspace version: set-version.sh 1.2.3
set -euo pipefail
cd "$(dirname "$0")/.."
VERSION="$1" perl -0pi -e 's/(\[workspace\.package\]\r?\nversion = )"[^"]*"/$1"$ENV{VERSION}"/ or die "no workspace version\n"' Cargo.toml
grep -m1 '^version = ' Cargo.toml
