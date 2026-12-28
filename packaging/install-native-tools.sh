#!/usr/bin/env bash
# Source-checkout installation; production users install cagent with the RPM manager.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
[[ "$EUID" == 0 ]] || { echo 'Installing native tools requires root; alternatively install the cagent RPM' >&2; exit 1; }
destination="${CA_TOOLS_DIR:-/usr/libexec/cagent/bin}"
pm="$(command -v dnf || command -v yum)"
"$pm" install -y cpio libtdx-verify unzip
"$root/packaging/fetch-native-tools.sh" "$destination"
install -D -m 0755 "$root/packaging/slsa/slsa-generator" "$destination/../slsa/slsa-generator"
install -m 0755 "$root/packaging/slsa/parse_uki_digest.py" "$destination/../slsa/"
"$destination/tng" --version
"$destination/oras" version >/dev/null
"$destination/attestation-challenge-client" --help >/dev/null
