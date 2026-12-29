#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Usage: scripts/check-apk.sh <apk>
# Fails if the APK requests the network permission or any location permission other than
# ACCESS_FINE_LOCATION and ACCESS_COARSE_LOCATION (so no background location), or references
# Google Play Services.
set -euo pipefail

apk="${1:?usage: check-apk.sh <apk>}"
sdk="${ANDROID_HOME:-$HOME/Android/Sdk}"
bt="$(ls -d "$sdk"/build-tools/*/ 2>/dev/null | sort -V | tail -n 1)"
aapt2="${bt}aapt2"
[ -x "$aapt2" ] || { echo "aapt2 not found under $sdk/build-tools" >&2; exit 2; }

[ -f "$apk" ] || { echo "apk not found: $apk" >&2; exit 1; }

perms="$("$aapt2" dump permissions "$apk")" || { echo "aapt2 failed to read $apk" >&2; exit 1; }
manifest="$("$aapt2" dump xmltree --file AndroidManifest.xml "$apk")" || { echo "aapt2 failed to read manifest of $apk" >&2; exit 1; }

# GPS while the app is visible is all it may ask for.
allowed="name='android\.permission\.ACCESS_(FINE|COARSE)_LOCATION'"
if bad="$(grep -E 'android\.permission\.(INTERNET|[A-Z_]*LOCATION)' <<<"$perms" | grep -vE "$allowed")"; then
    echo "forbidden permission in $apk:" >&2
    echo "$bad" >&2
    exit 1
fi
if bad="$(grep 'com\.google\.android\.gms' <<<"$manifest")"; then
    echo "Google Play Services reference in manifest of $apk:" >&2
    echo "$bad" >&2
    exit 1
fi
echo "apk ok: no network, no background location, no GMS"
