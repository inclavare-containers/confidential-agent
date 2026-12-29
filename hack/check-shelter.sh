#!/usr/bin/env bash
# Probe the compiled contract in addition to the installed RPM version.
set -euo pipefail
shelter_bin="${1:?usage: check-shelter.sh SHELTER_BIN [--cleanup]}"
mode="${2:-build}"
case "$mode" in
  build|--cleanup) ;;
  *) echo "usage: check-shelter.sh SHELTER_BIN [--cleanup]" >&2; exit 2 ;;
esac
probe_dir="$(mktemp -d)"
trap 'rm -rf "$probe_dir"' EXIT
if [[ "$mode" == --cleanup ]]; then
  # Removal uses the saved provider plan. Neither image construction nor
  # Cryptpilot runs, so a build-tool version must not prevent cleanup.
  "$shelter_bin" cloud rm --help > "$probe_dir/rm-help.txt"
  grep -Fq -- '<INSTANCE>' "$probe_dir/rm-help.txt" || {
    echo "Shelter lacks managed instance removal" >&2; exit 1;
  }
fi
"$shelter_bin" cloud network update --help > "$probe_dir/network-help.txt"
grep -Fq -- '--config' "$probe_dir/network-help.txt" || {
  echo "Shelter lacks managed instance network updates; install the bundled Shelter RPM" >&2
  exit 1
}
