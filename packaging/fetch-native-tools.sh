#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
destination="${1:?usage: packaging/fetch-native-tools.sh OUTPUT_DIR [CACHE_DIR] [TOOL]}"
default_cache="$root/target/native-tool-downloads"
if [[ ! -f "$root/Cargo.toml" ]]; then
  default_cache="${XDG_CACHE_HOME:-${HOME:-/root}/.cache}/confidential-agent/native-tool-downloads"
fi
cache="${2:-$default_cache}"
tool="${3:-}"
[[ "$(uname -m)" == x86_64 ]] || { echo 'Native tool pins currently support x86_64' >&2; exit 1; }
mkdir -p "$destination" "$cache"
work="$(mktemp -d "$cache/.fetch.XXXXXX")"
trap 'rm -rf "$work"' EXIT

while read -r name version sha256 url; do
  [[ -n "$name" && "$name" != \#* ]] || continue
  [[ -z "$tool" || "$name" == "$tool" ]] || continue
  archive="$cache/$name-$version"
  if ! printf '%s  %s\n' "$sha256" "$archive" | sha256sum -c - >/dev/null 2>&1; then
    urls=("$url")
    if [[ "$url" == https://github.com/* && -n "${CA_GITHUB_PROXY_URL-https://gh-proxy.org/}" ]]; then
      proxy="${CA_GITHUB_PROXY_URL-https://gh-proxy.org/}"
      if [[ "${CA_GITHUB_PROXY_FIRST:-1}" == 1 ]]; then
        urls=("${proxy%/}/$url" "$url")
      else
        urls+=("${proxy%/}/$url")
      fi
    fi
    downloaded=0
    for candidate in "${urls[@]}"; do
      if curl -fSL --retry 2 --connect-timeout 20 --max-time 300 \
          --speed-limit 65536 --speed-time 20 -o "$work/download" "$candidate" &&
         printf '%s  %s\n' "$sha256" "$work/download" | sha256sum -c -; then
        mv "$work/download" "$archive"
        downloaded=1
        break
      fi
    done
    [[ "$downloaded" == 1 ]] || { echo "Failed to fetch verified $name $version" >&2; exit 1; }
  fi
  if [[ "$name" == attestation-challenge-client ]]; then
    rpm2cpio "$archive" | cpio -i --quiet --to-stdout "./usr/bin/$name" > "$work/$name"
    install -m 0755 "$work/$name" "$destination/$name"
  elif [[ "$name" == tng ]]; then
    tar -xzf "$archive" -C "$work" usr/bin/tng
    install -m 0755 "$work/usr/bin/tng" "$destination/tng"
  elif [[ "$name" == ossutil64 ]]; then
    unzip -p "$archive" '*/ossutil64' > "$work/ossutil64"
    install -m 0755 "$work/ossutil64" "$destination/ossutil64"
  elif [[ "$name" == aliyun || "$name" == oras ]]; then
    tar -xzf "$archive" -C "$work" "$name"
    install -m 0755 "$work/$name" "$destination/$name"
  else
    install -m 0755 "$archive" "$destination/$name"
  fi
done < "$root/packaging/native-tools.tsv"
install -m 0644 "$root/packaging/native-tools.tsv" "$destination/SOURCES.tsv"
