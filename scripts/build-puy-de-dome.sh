#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Builds the Puy-de-Dome map pack. Overrides (environment variables):
#   BOUNDS    minlon,minlat,maxlon,maxlat  (default: Puy-de-Dome)
#   OUT       output pack path             (default: data/puy-de-dome.brumiepack)
#   MAXZOOM   optional Planetiler max zoom
#   PACK_ID   pack id                      (default: puy-de-dome)
#   OSM_DATE  yyyymmdd                     (default: mtime of the downloaded extract)
# BAN addresses for the départements the bounds touch are fetched into
# data/ban/ (skipped when present); the BAN date is the mtime of the newest file.
set -euo pipefail

cd "$(dirname "$0")/.."

PBF=data/auvergne-latest.osm.pbf
JAR=data/planetiler-0.10.2.jar
BOUNDS="${BOUNDS:-2.38,45.28,3.99,46.26}"
OUT="${OUT:-data/puy-de-dome.brumiepack}"
PACK_ID="${PACK_ID:-puy-de-dome}"
OSM_DATE="${OSM_DATE:-$(date -u -r "$PBF" +%Y%m%d)}"

# Départements the Puy-de-Dôme rectangle touches.
scripts/fetch-ban.sh 03 15 19 23 42 43 63
BAN_FILES=(data/ban/adresses-*.csv.gz)
BAN_DATE="$(date -u -r "$(ls -t "${BAN_FILES[@]}" | head -n 1)" +%Y%m%d)"

if [ ! -f keys/dev.secret ]; then
    cargo run -p brumie-packer --release -- keygen --out keys --name dev
fi

args=(build
    --pbf "$PBF"
    --bounds="$BOUNDS"
    --planetiler "$JAR"
    --pack-id "$PACK_ID"
    --osm-date "$OSM_DATE"
    --ban "${BAN_FILES[@]}"
    --ban-date "$BAN_DATE"
    --key keys/dev.secret
    --key-id 0
    --out "$OUT")
if [ -n "${MAXZOOM:-}" ]; then
    args+=(--maxzoom "$MAXZOOM")
fi

cargo run -p brumie-packer --release -- "${args[@]}"
