# Test data

Map data © OpenStreetMap contributors, ODbL 1.0.
Tiles © OpenMapTiles.
Adresses: Base Adresse Nationale, Licence Ouverte 2.0.

- `clermont.brumiepack`: central Clermont-Ferrand map pack (pack id `clermont`), with a map-tiles section, a Routing section, a Search section and an Atlas section (all built by the packer from the same extract and bounds), signed with the dev key `dev.pub` (key id 0). Dev key only, never used for releases.
- Map tiles and Routing built with `BOUNDS=3.05,45.76,3.12,45.80 OUT=testdata/clermont.brumiepack PACK_ID=clermont MAXZOOM=13 scripts/build-puy-de-dome.sh`: Planetiler 0.10.2, max zoom 13, from the Geofabrik Auvergne extract (`europe/france/auvergne/auvergne-latest.osm.pbf`; the plan's auvergne-rhone-alpes URL no longer exists). That run predates BAN in the script; the Search section was added afterwards, as below.
- Search section: BAN addresses (`adresses-63.csv.gz` from `scripts/fetch-ban.sh 63`, BAN date 2026-12-25) clipped to the same bounds, plus OSM places, localities and roads from the same extract. Added with `add-search`, which copies the map-tiles and Routing sections byte for byte and re-signs the pack:
  ```sh
  cargo run -p brumie-packer --release -- search --pbf data/auvergne-latest.osm.pbf --bounds=3.05,45.76,3.12,45.80 --ban data/ban/adresses-63.csv.gz --out data/tmp/clermont.search
  cargo run -p brumie-packer --release -- add-search --pack testdata/clermont.brumiepack --search data/tmp/clermont.search --ban-date 20261225 --key keys/dev.secret --key-id 0 --out testdata/clermont.brumiepack.new
  mv testdata/clermont.brumiepack.new testdata/clermont.brumiepack
  ```
  Result (2026-12-30, search format 2): section 434 436 bytes, pack 2 724 100 bytes (7 communes, 1397 streets, 53 localities, 2321 places).
  The manifest attribution is `© OpenStreetMap contributors, © OpenMapTiles, Base Adresse Nationale`; re-running `add-search` is also how the fixture is re-signed after an attribution change.
- Atlas section (glyph atlas: Figtree SemiBold and Bold SDF glyphs for every label character in the tiles plus a fixed set, kerning pairs, and Maki POI icons): added with `add-atlas`, which builds it from the pack's own map tiles, copies every other section byte for byte and re-signs the pack (manifest unchanged but the build date):
  ```sh
  cargo run -p brumie-packer --release -- add-atlas --pack testdata/clermont.brumiepack --key keys/dev.secret --key-id 0 --out testdata/clermont.brumiepack.new
  mv testdata/clermont.brumiepack.new testdata/clermont.brumiepack
  ```
  Result (2026-12-27): 77 label characters, 264 glyphs (132 per weight), 804 kerning pairs, 1024 × 320 px, 134 852 bytes, no missing characters. The section is also the fuzz seed `crates/core/fuzz/seeds/atlas/clermont.bin`. `wrap` and `build` add the Atlas section themselves.
- Font: Figtree (SIL OFL 1.1, `android/licenses/Figtree-OFL.txt`). Icons: Maki 8.2.0 (CC0-1.0, `crates/packer/icons/LICENSE.md`).
- Tiles are OpenMapTiles-schema: © OpenMapTiles.
