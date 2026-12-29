#!/usr/bin/env bash
# Only the verified companion RPM enters the build context.
set -euo pipefail
cd "$(dirname "$0")/.."
context="$(mktemp -d)"
trap 'rm -rf "$context"' EXIT
cp "$(hack/resolve-shelter-rpm.sh)" "$context/shelter.rpm"
base="$(python3.11 -c 'import json; print(json.load(open("packaging/release-build.json"))["container"])')"
DOCKER_BUILDKIT=1 docker build --build-arg "BASE_IMAGE=$base" -f packaging/builder.Dockerfile "$@" "$context"
