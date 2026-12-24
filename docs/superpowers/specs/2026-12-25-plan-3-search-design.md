# Plan 3: offline search, design

Date: 2026-12-25. Status: draft for approval.

Builds on §7 of `docs/superpowers/specs/2026-12-19-v0.1-build-design.md` and
the rules in `CLAUDE.md`. Plan 3 of 5 (map on screen → routing → **search**
→ Android app → hazards).

## 1. Intent

Let a driver find where they are going (an address, a street, a town, a
shop) with no network, so that no query ever leaves the device. Search is
the front door of the route choice screen built in Plan 2: pick a result,
get the route cards.

Success for this plan: in the desktop viewer, on the Puy-de-Dôme pack, the
owner types a query, results update on every keystroke, and picking one
opens the route choice screen to it. Typos, missing accents and common
abbreviations still find the right result.

## 2. Goals

- A `Search` pack section (kind 3, already reserved in the pack format)
  built by the packer from BAN + OSM, read by core.
- Addresses from **BAN** (Base Adresse Nationale), with OSM `addr:*` as
  fallback where BAN has nothing.
- Places from OSM, by name and by French category word ("boulangerie",
  "station essence", "pharmacie").
- Communes (towns, villages) by name and postcode.
- Typo tolerant, accent and case insensitive, abbreviation aware
  ("st" → "saint", "av" → "avenue", "bd" → "boulevard").
- As-you-type: the last word of the query matches as a prefix.
- Ranking by text match first, then distance to a reference point.
- Viewer: a search box; picking a result sets the destination and opens the
  route choice screen (decided: option A, see §5).
- "Base Adresse Nationale" credit next to the OSM credit on the map screen.

## 3. Non-goals (this plan)

- Base/région pack split and searching across several packs at once. The
  viewer opens one pack; the packer builds one pack per bounds. The split
  comes with whichever plan builds the France pack set.
- Android UI (Plan 4).
- Search history, favourites, recent destinations.
- Reverse geocoding ("what is at this point").
- Category words in other languages than French.
- Online or server-side search of any kind.

## 4. Anti-goals

These make the plan a failure even if search works:

- A query, a result name tied to a query, or any coordinate appears in a
  log, stderr line, panic message or test output. Timing and result counts
  only.
- Unbounded allocation per keystroke (a common word like "rue" must not
  allocate in proportion to its hit count).
- A reader that panics or reads out of bounds on a corrupt or hostile
  section (rule 5: fuzz-tested).
- A new core crate. Approved: `ed25519-dalek`, `miniz_oxide`, `libm`,
  `sha2`. Everything here is written in core.

## 5. Decisions made in the conversation

- **Viewer flow, option A.** Picking a result makes it the destination. The
  start is the first right-click if one was made, otherwise the map centre.
  The route choice screen opens at once (same cards, toggles and keys as
  Plan 2). This mirrors the phone, where the start is the GPS position.
  Rejected: B (result only drops a pin; routing stays on right-clicks),
  because it does not rehearse the phone flow.
- **As-you-type.** Results refresh on every keystroke.
- **Index approach 1: word dictionary + fuzzy lookup.** See §6.

## 6. Approaches considered (index)

All three index **streets, places and communes, not single addresses**:
each street carries a table of its house numbers and their positions.
Puy-de-Dôme has about 400k BAN addresses on about 25k streets.

| | Approach | Trade-off | |
|---|---|---|---|
| 1 | Sorted word dictionary (normalized words → posting lists), fuzzy walk of the dictionary per query word, prefix match on the last word | Scales to a full région and to France; best on short partial words. Most code. | **Chosen** |
| 2 | Trigram index, candidates by shared trigrams, then edit distance | Simple, good on typos; weak on 2–4 letter prefixes (most of as-you-type), 2–3× bigger | Rejected |
| 3 | No index, scan every entry per keystroke | Least code, fine for one département; too slow and battery hungry for a région on a phone, rules out tier 0 | Rejected |

## 7. Design

### 7.1 Normalization (core, shared by packer and query)

One function turns any name or query into tokens:

1. Lowercase and fold accents with a hand-written table covering Latin-1
   and Latin Extended-A (à â ä é è ê ë î ï ô ö ù û ü ÿ ç ñ; œ → oe,
   æ → ae, ß → ss). Other characters pass through lowercased.
2. Split on anything that is not a letter or digit (spaces, hyphens,
   apostrophes, dots, commas). "L'Église-Saint-Pierre" → `l`, `eglise`,
   `saint`, `pierre`.
3. Expand abbreviations from a fixed table (§7.2).
4. Stop words (`l`, `d`, `de`, `du`, `des`, `la`, `le`, `les`, `a`, `au`,
   `aux`, `et`, `en`, `sur`) are indexed but optional in a query: a stop
   word may match nothing without excluding an entry. A query made only of
   stop words still searches with them.

The packer and the query use the exact same function, so they cannot drift
(build design §3).

### 7.2 Abbreviations

Fixed table in core, applied to query words and names alike, whole words
only: `st` saint, `ste` sainte, `av` / `ave` avenue, `bd` / `bld` / `bvd`
boulevard, `pl` place, `rte` route, `ch` / `chem` chemin, `imp` impasse,
`all` allée→`allee`, `fg` / `fbg` faubourg, `sq` square, `crs` cours,
`che` chemin, `qu` / `qua` quai, `res` résidence→`residence`, `lot`
lotissement, `za` zone, `zi` zone, `mt` mont, `ld` lieu-dit→`lieu`, `dit`.

An abbreviation that is the last, still-being-typed word is matched both
as itself (prefix) and expanded, so "av" while typing "avenue" still
works.

### 7.3 Entries

Four entry kinds, each with a display name (original spelling, accents
kept), a context line, a position, and its tokens:

- **Commune**: name, postcode(s), INSEE code, position (OSM `place=*` node
  of the same name inside the commune if found, else the mean of its BAN
  addresses). Context: postcode + département.
- **Street**: name, commune, postcode, a position, and a house-number
  table (number, suffix: bis, ter, quater, a–z; position). Context:
  postcode + commune. Sources, in order *(builder-check call)*:
  - BAN voies, grouped from the address rows by (INSEE code, `nom_voie`).
    The BAN address CSV has no voie position, so the street position is
    the house number closest to the median of its numbers.
  - BAN lieux-dits (rows with `numero = 99999`): a street entry without
    numbers, at the row's position.
  - **Named OSM roads with no BAN street of the same normalized name in
    that commune** (roads without any numbered address, D roads with a
    name, new streets): one entry per (commune, normalized name), at a
    representative point (middle point of the longest way of that name).
    The OSM pass keeps one point per named way, not the way geometry.
- **Locality** *(builder-check call)*: OSM `place=suburb`, `quarter`,
  `neighbourhood`, `hamlet`, `isolated_dwelling`, `locality` nodes
  (Montferrand, hamlets). Context: commune. Ranks with streets.
- **Place** (OSM POI): name, category, commune (nearest commune), position
  (node, or way/area centroid). Context: category label + commune.
  A place without a name is indexed by category only if its category is in
  the "findable without a name" list (fuel, pharmacy, ATM, toilets,
  parking, EV charging), so "station essence" finds unnamed stations.

Tokens of an entry = its name tokens + (for streets and places) its
commune's tokens + its postcode + (for places) its category words. Commune
tokens and postcodes are marked as **context tokens** in the posting
lists, so "rue de la gare clermont" matches but scores below a name
match.

### 7.4 Categories

A table in core maps OSM tags to a category id, a French label and its
French search words, about 40 entries for v0.1. Examples:

| OSM | Label | Words |
|---|---|---|
| `shop=bakery` | Boulangerie | boulangerie, pain |
| `amenity=fuel` | Station-service | station, essence, carburant, service, gazole |
| `amenity=pharmacy` | Pharmacie | pharmacie |
| `amenity=charging_station` | Borne de recharge | borne, recharge, electrique |
| `shop=supermarket` | Supermarché | supermarche, courses |
| `amenity=parking` | Parking | parking |
| `amenity=hospital` | Hôpital | hopital, urgences |
| `tourism=hotel` | Hôtel | hotel |
| `amenity=restaurant` | Restaurant | restaurant |

The full list is the builder's (cover what drivers look for: food, fuel,
charging, health, shops, lodging, parking, public services, transport,
tourism). The category table is shared by packer and core.

### 7.5 Section format

Brumie's own, little-endian, memory-mappable (read in place from the
section slice, nothing copied at open), versioned. Builder's call on exact
layout; it must contain:

- **Header**: magic, format version, counts, offsets and lengths of every
  table, checked at open against the section length.
- **Entry table**: fixed-size records (kind, category, commune index,
  position as e7 lon/lat i32, offsets into the string pool and number
  table). Fixed size gives O(1) access by entry id.
- **String pool**: UTF-8 display names and contexts. Validated as UTF-8 on
  read (not at open).
- **Dictionary**: the sorted normalized tokens, front-coded in blocks of
  16 with a block index, so an exact or prefix lookup is a binary search
  over blocks then a scan of one block, and the fuzzy walk is a linear
  scan of the blocks.
- **Postings**: per token, sorted entry ids (delta + varint), each with a
  name/context flag.
- **House-number tables**: per street, numbers sorted, positions as small
  deltas from the street position.

Every offset and length is bounds-checked; every varint has a length cap;
counts are checked against what the remaining bytes can hold before any
allocation. `brumie-core::search` owns both the reader and (behind the
`write` feature) the writer.

### 7.6 Query

```
search(index, query, reference: LonLat, scratch, max_results) -> results
```

1. Normalize the query (§7.1). Number tokens are read two ways
   *(builder-check call)*, because French street names hold numbers
   ("Rue du 8 Mai 1945", "Place du 11 Novembre"):
   - as a **name word** (digits are indexed as ordinary tokens);
   - a token of 1–4 digits with an optional suffix (`12`, `12bis`,
     `12 b`) may also be the **house number**, only if it is the first or
     the last token and not the only token;
   - a 5-digit token may also be the **postcode**.
   Both readings are scored; the name reading wins when it matches the
   name ("11 novembre" finds Place du 11 Novembre, not number 11).
   At most one token is taken as the house number.
2. For each word token, collect candidate dictionary tokens:
   - exact match (score tier 0);
   - prefix match, last token only (tier 1), at least 1 letter;
   - fuzzy match with Damerau-Levenshtein distance ≤ 1 for words of 4–7
     letters, ≤ 2 for 8+ (tier 2 for distance 1, tier 3 for 2). Words
     under 4 letters are exact or prefix only. The fuzzy walk is a banded
     DP over the dictionary with early cutoff.
   Each word keeps at most a fixed number of candidate tokens (best first),
   so one word cannot fan out without bound.
3. Intersect: an entry matches when every non-stop word matches one of its
   tokens. Start from the word with the shortest candidate postings; stop
   collecting after a fixed candidate cap (builder's call, a few thousand)
   and keep a bounded top-K.
4. Score each match: sum of word tiers, name match better than context
   match, all-words-in-name bonus, then entry-kind order on ties (commune
   > street = locality > place, except when a category word matched, then place
   first). **Text score first; distance from `reference` breaks ties and
   orders entries within a score band.**
5. House number: if the query has one and a matched street has it, the
   result is that address (display "12 Rue X", position of the number).
   If the street lacks the number, the street is returned with the nearest
   existing number's position and a flag so the UI can show "number not
   found". House numbers filter nothing else.
6. Postcode: keeps only entries in that postcode.

Memory: a caller-owned `SearchScratch` with fixed caps (candidate tokens
per word, candidate entries, results). Nothing in the query path allocates
in proportion to the index size. Results borrow display strings from the
section.

Target: under 20 ms per keystroke on the desktop for the Puy-de-Dôme pack
(builder measures; phone is expected 3–5× slower).

### 7.7 Packer

- New inputs: `--ban <adresses-XX.csv.gz>` (one or more) and
  `--ban-date yyyymmdd`. Source: the BAN address CSV
  (`adresses-XX.csv.gz`), not the addok NDJSON export *(builder-check
  call: the CSV is the documented, stable product; street positions are
  derived as in §7.3)*. The BAN CSV is semicolon-separated; the packer
  reads `numero`, `rep`, `nom_voie`, `code_postal`, `code_insee`,
  `nom_commune`, `lon`, `lat`, `nom_ld` and keeps rows inside `--bounds`.
  Parser: hand-written (handles quoted fields), with tests. gzip through
  `miniz_oxide` (already a dependency of core) or `flate2` in the packer
  (builder's call; any new packer crate needs a GPLv3-compatible license).
- A new OSM pass collects named POIs with a category from §7.4, unnamed
  POIs in the "findable without a name" list, `place=*` nodes,
  `addr:housenumber` + `addr:street` objects, and one representative point
  per named car-routable `highway=*` way (§7.3). Memory: keep only what
  search needs, not whole ways (see the Plan 2 pass-1 RSS followup).
- **OSM address fallback**: an OSM address is added when BAN has no
  address with the same normalized street name and number within 200 m.
  If its street exists in BAN in that commune, the number goes into that
  street's table; otherwise a new street entry is made (commune from
  `addr:city` or the nearest commune).
- `build` gains the Search section; `wrap` gains `--search`. A `search`
  subcommand writes the section alone, like `routing`.
- When BAN is used, the manifest attribution becomes
  "© OpenStreetMap contributors · Base Adresse Nationale" and `ban_date`
  is set.
- `scripts/fetch-ban.sh` downloads `adresses-XX.csv.gz` from
  `https://adresse.data.gouv.fr/data/ban/adresses/latest/csv/` for every
  département given. The Puy-de-Dôme bounds are a rectangle that also
  covers edges of Allier, Cantal, Corrèze, Creuse, Haute-Loire and Loire,
  so `build-puy-de-dome.sh` fetches and passes 03, 15, 19, 23, 42, 43 and
  63; the packer keeps rows inside `--bounds` *(builder-check call)*.
- Communes come from BAN (INSEE code, name, postcodes). An OSM
  `place=city/town/village` node inside the bounds with no BAN commune of
  that name nearby becomes a commune entry too, so a pack edge without BAN
  data still has towns. An OSM address or place takes the commune of the
  nearest commune entry *(builder-check call)*.

### 7.8 Viewer

- `/` opens the search box (top left, under the status line). While it is
  open, keys type into it: T, H and digits do not reach the route screen.
- Every keystroke reruns the search with the map centre as reference and
  shows up to 8 results.
- ↑/↓ moves the selection, Enter picks, Esc closes the box (keeps the
  route state), Backspace edits.
- Picking a result: destination = result position; start = the pending
  first right-click if there is one, else the map centre. The route choice
  screen opens (Plan 2's state machine gets a "set start and end" entry
  point). The map moves to show the destination.
- A pack without a Search section: the box shows "no search data".

```
┌──────────────────────────────────────────────┐
│ puy-de-dome · signed (dev key)               │
│ ┌──────────────────────────────────────────┐ │
│ │ 12 av jean jau▌                           │ │
│ ├──────────────────────────────────────────┤ │
│ │▶12 Avenue Jean Jaurès  63000 Clermont-Fd │ │
│ │ 12 Avenue Jean Jaurès  63100 Clermont-Fd │ │
│ │ Avenue Jean Jaurès     63400 Chamalières │ │
│ └──────────────────────────────────────────┘ │
│                                              │
│                   (map)                      │
│                                              │
│   © OpenStreetMap contributors · Base Adresse│
│                                    Nationale │
└──────────────────────────────────────────────┘
```

- stderr: "search: N results in X ms" at most. Never the query, never a
  result name, never a position.

### 7.9 Attribution

The viewer already shows the manifest attribution bottom right; the BAN
credit comes through the manifest (§7.7). The viewer fallback string stays
OSM-only.

## 8. Testing

- Core unit tests: normalization (accents, œ, apostrophes, hyphens),
  abbreviations, dictionary lookup (exact, prefix, fuzzy 1 and 2,
  transposition), house numbers and suffixes, postcodes, stop words.
- Ranking cases on a small synthetic index built with the writer: exact
  beats fuzzy; name beats context; nearer wins on equal text score; a
  category word finds unnamed fuel stations; "st" finds "Saint"; a typo in
  the commune still finds the street.
- Bounds: a query matching every entry stays within the scratch caps.
- Reader robustness: truncated and corrupted sections return an error,
  never panic. New fuzz target `search` runs open + several queries on a
  fuzzed section (cargo-fuzz, like the existing targets).
- Packer: BAN CSV parser (quoted fields, missing columns, bounds filter),
  OSM fallback dedup, end-to-end section build on a small fixture.
- `testdata/clermont.brumiepack` rebuilt with a Search section (BAN 63
  clipped to the Clermont bounds); integration tests search real Clermont
  addresses and places. `testdata/README.md` gains the BAN licence line
  (Licence Ouverte 2.0).
- Viewer: search-box state machine tested without a window (typing,
  selection, Enter sets start and end, Esc, keys not leaking to the route
  screen).
- Timing test (ignored by default, like `routing_timing`) on the
  Puy-de-Dôme pack.

## 9. Constraints

- Core stays `no_std` + `alloc`; `cargo build -p brumie-core --target
  riscv32imafc-unknown-none-elf` keeps passing.
- No new core crate. Packer crates: GPLv3-compatible licences only.
- Never print queries or coordinates (rule 1).
- Check `free -g` / `nproc` before the Puy-de-Dôme build; stop on OOM.
- Commit per task, no push.

## 10. Left to the builder

- Exact byte layout of the Search section, block size, varint scheme.
- Candidate caps, top-K size, scoring weights (within §7.6's order).
- The full category table (§7.4) and the final abbreviation list (§7.2).
- How the commune of an OSM place is found (nearest BAN commune position
  is enough for v0.1).
- gzip crate in the packer.
- Whether `build` without `--ban` still writes an OSM-only Search
  section.
- How the Clermont fixture is rebuilt (keeping its map and routing
  sections unchanged is preferred, so reference images and routing tests
  stay valid).
