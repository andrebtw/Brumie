#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Downloads BAN address files (adresses-<dep>.csv.gz) into data/ban/, skipping files already present.
# Usage: scripts/fetch-ban.sh 63 03 15 ...
set -euo pipefail

if [ "$#" -eq 0 ]; then
    echo "usage: $0 <departement>..." >&2
    exit 2
fi

cd "$(dirname "$0")/.."
mkdir -p data/ban

BASE_URL="https://adresse.data.gouv.fr/data/ban/adresses/latest/csv"

for dep in "$@"; do
    dest="data/ban/adresses-$dep.csv.gz"
    if [ -f "$dest" ]; then
        echo "present: $dest"
        continue
    fi
    curl -fL --retry 3 -o "$dest.part" "$BASE_URL/adresses-$dep.csv.gz"
    mv "$dest.part" "$dest"
done
