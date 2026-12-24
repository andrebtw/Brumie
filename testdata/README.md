# Test data

Map data © OpenStreetMap contributors, ODbL 1.0.

- `clermont.brumiepack`: central Clermont-Ferrand map pack (pack id `clermont`), with a map-tiles section and a Routing section (both built by the packer from the same extract and bounds), signed with the dev key `dev.pub` (key id 0). Dev key only, never used for releases.
- Built with `BOUNDS=3.05,45.76,3.12,45.80 OUT=testdata/clermont.brumiepack PACK_ID=clermont MAXZOOM=13 scripts/build-puy-de-dome.sh`: Planetiler 0.10.2, max zoom 13, from the Geofabrik Auvergne extract (`europe/france/auvergne/auvergne-latest.osm.pbf`; the plan's auvergne-rhone-alpes URL no longer exists).
- Tiles are OpenMapTiles-schema: © OpenMapTiles.
