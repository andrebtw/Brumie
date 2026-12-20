#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Builds the Puy-de-Dome map pack. Overrides (environment variables):
#   BOUNDS    minlon,minlat,maxlon,maxlat  (default: Puy-de-Dome)
#   OUT       output pack path             (default: data/puy-de-dome.brumiepack)
#   MAXZOOM   optional Planetiler max zoom
#   PACK_ID   pack id                      (default: puy-de-dome)
#   OSM_DATE  yyyymmdd                     (default: mtime of the downloaded extract)
set -euo pipefail

cd "$(dirname "$0")/.."

PBF=data/auvergne-rhone-alpes-latest.osm.pbf
JAR=data/planetiler-0.10.2.jar
BOUNDS="${BOUNDS:-2.38,45.28,3.99,46.26}"
OUT="${OUT:-data/puy-de-dome.brumiepack}"
PACK_ID="${PACK_ID:-puy-de-dome}"
OSM_DATE="${OSM_DATE:-$(date -u -r "$PBF" +%Y%m%d)}"

if [ ! -f keys/dev.secret ]; then
    cargo run -p brumie-packer --release -- keygen --out keys --name dev
fi

args=(build
    --pbf "$PBF"
    --bounds "$BOUNDS"
    --planetiler "$JAR"
    --pack-id "$PACK_ID"
    --osm-date "$OSM_DATE"
    --key keys/dev.secret
    --key-id 0
    --out "$OUT")
if [ -n "${MAXZOOM:-}" ]; then
    args+=(--maxzoom "$MAXZOOM")
fi

cargo run -p brumie-packer --release -- "${args[@]}"
