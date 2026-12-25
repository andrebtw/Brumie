#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Usage: scripts/check-apk.sh <apk>
# Fails if the APK requests network or location permissions, or references Google Play Services.
set -euo pipefail

apk="${1:?usage: check-apk.sh <apk>}"
sdk="${ANDROID_HOME:-$HOME/Android/Sdk}"
bt="$(ls -d "$sdk"/build-tools/*/ 2>/dev/null | sort -V | tail -n 1)"
aapt2="${bt}aapt2"
[ -x "$aapt2" ] || { echo "aapt2 not found under $sdk/build-tools" >&2; exit 2; }

if bad="$("$aapt2" dump permissions "$apk" | grep -E 'android\.permission\.(INTERNET|ACCESS_FINE_LOCATION|ACCESS_COARSE_LOCATION)')"; then
    echo "forbidden permission in $apk:" >&2
    echo "$bad" >&2
    exit 1
fi
if bad="$("$aapt2" dump xmltree --file AndroidManifest.xml "$apk" | grep 'com\.google\.android\.gms')"; then
    echo "Google Play Services reference in manifest of $apk:" >&2
    echo "$bad" >&2
    exit 1
fi
echo "apk ok: no network, no location, no GMS"
