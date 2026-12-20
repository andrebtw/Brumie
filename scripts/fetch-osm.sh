#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Downloads the OSM extract and the pinned Planetiler jar into data/ (skips files already present).
# Planetiler 0.10.2 is the last release that runs on Java 21 (0.11+ needs Java 25).
set -euo pipefail

cd "$(dirname "$0")/.."
mkdir -p data

PBF_URL="https://download.geofabrik.de/europe/france/auvergne-rhone-alpes-latest.osm.pbf"
PLANETILER_SHA256="f310bd0413e2e4512b27f4046d418664e8e1d3bf31603c2a70e23de06c167e4d"
PLANETILER_URL="https://github.com/onthegomap/planetiler/releases/download/v0.10.2/planetiler.jar"

fetch() {
    local url="$1" dest="$2"
    if [ -f "$dest" ]; then
        echo "present: $dest"
        return
    fi
    curl -fLR --retry 3 -o "$dest.part" "$url"
    mv "$dest.part" "$dest"
}

fetch "$PBF_URL" data/auvergne-rhone-alpes-latest.osm.pbf
fetch "$PLANETILER_URL" data/planetiler-0.10.2.jar
echo "$PLANETILER_SHA256  data/planetiler-0.10.2.jar" | sha256sum -c -
