#!/usr/bin/env bash
# Writes the Tauri v2 updater manifest (latest.json) for a release to stdout.
# The app reads it from releases/latest/download/latest.json (tauri.conf.json
# plugins.updater.endpoints), picks its platform entry, downloads `url` and
# checks `signature` (the .sig file's text) against the embedded public key.
#
# Platform keys: `{os}-{arch}` plus `{os}-{arch}-{installer}`, which the
# updater tries first, so an MSI install updates with the MSI and an NSIS
# install with setup.exe:
#   darwin-aarch64[-app]          PR-Nexus_<v>_aarch64.app.tar.gz
#   linux-x86_64[-appimage]       PR-Nexus_<v>_amd64.AppImage
#   linux-aarch64[-appimage]      PR-Nexus_<v>_aarch64.AppImage
#   windows-x86_64[-nsis]         PR-Nexus_<v>_x64-setup.exe
#   windows-x86_64-msi            PR-Nexus_<v>_x64_en-US.msi
# deb and rpm installs are not listed: they update through the package manager.
#
# Usage: scripts/render-updater-manifest.sh <version> <sig-dir> <download-base-url> [notes-file]
# sig-dir holds the <asset>.sig files. pub_date is now (UTC) unless
# UPDATER_PUB_DATE is set.
set -euo pipefail

if [ "$#" -lt 3 ]; then
  echo "Usage: scripts/render-updater-manifest.sh <version> <sig-dir> <download-base-url> [notes-file]" >&2
  exit 1
fi
VERSION="${1#v}"
DIR="$2"
BASE="${3%/}"
NOTES_FILE="${4:-}"
if ! printf '%s' "$VERSION" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$'; then
  echo "version must be MAJOR.MINOR.PATCH, got: $VERSION" >&2
  exit 1
fi

notes=""
if [ -n "$NOTES_FILE" ]; then
  notes="$(cat "$NOTES_FILE")"
fi
pub_date="${UPDATER_PUB_DATE:-$(date -u +%Y-%m-%dT%H:%M:%SZ)}"

entry() {
  local asset="$1" sig="$DIR/$1.sig"
  if [ ! -s "$sig" ]; then
    echo "missing signature $sig" >&2
    exit 1
  fi
  jq -n --arg url "$BASE/$asset" --rawfile signature "$sig" '{signature: ($signature | rtrimstr("\n")), url: $url}'
}

mac="$(entry "PR-Nexus_${VERSION}_aarch64.app.tar.gz")"
linux_x64="$(entry "PR-Nexus_${VERSION}_amd64.AppImage")"
linux_arm="$(entry "PR-Nexus_${VERSION}_aarch64.AppImage")"
nsis="$(entry "PR-Nexus_${VERSION}_x64-setup.exe")"
msi="$(entry "PR-Nexus_${VERSION}_x64_en-US.msi")"

jq -n \
  --arg version "$VERSION" \
  --arg notes "$notes" \
  --arg pub_date "$pub_date" \
  --argjson mac "$mac" \
  --argjson linux_x64 "$linux_x64" \
  --argjson linux_arm "$linux_arm" \
  --argjson nsis "$nsis" \
  --argjson msi "$msi" \
  '{
    version: $version,
    notes: $notes,
    pub_date: $pub_date,
    platforms: {
      "darwin-aarch64": $mac,
      "darwin-aarch64-app": $mac,
      "linux-x86_64": $linux_x64,
      "linux-x86_64-appimage": $linux_x64,
      "linux-aarch64": $linux_arm,
      "linux-aarch64-appimage": $linux_arm,
      "windows-x86_64": $nsis,
      "windows-x86_64-nsis": $nsis,
      "windows-x86_64-msi": $msi
    }
  }'
