# Plan 3: Offline search — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build a Search section (BAN addresses, OSM places, communes, localities) into the signed pack, search it offline as you type with typo, accent and abbreviation tolerance, and in the desktop viewer turn a picked result into the destination of the route choice screen.

**Architecture:** `brumie-core` gets a `search` module: shared text rules (normalization, abbreviations, stop words, French category table), the section format (writer behind `write`, zero-copy validating reader), fuzzy dictionary matching and the query engine with caller-owned bounded scratch. `brumie-packer` reads BAN CSVs and a new OSM search pass, assembles entries and writes the section. `brumie-viewer` adds a search box whose pick feeds Plan 2's `RouteUi`.

**Tech Stack:** Rust 2024 workspace. Core: no new crates. Packer: `flate2` (MIT OR Apache-2.0, packer only) for `.csv.gz`; `osmpbf` as before. Viewer: `cosmic-text` overlay as before.

**Spec:** `docs/superpowers/specs/2026-12-25-plan-3-search-design.md` (read it; section numbers below refer to it), §7 of `docs/superpowers/specs/2026-12-19-v0.1-build-design.md`, and `CLAUDE.md`. Plan 2 deferred items live in `docs/superpowers/followups/plan-2-deferred.md`; don't fix them unless a task names one.

**Branch:** `plan-3-search` off master. Commit per task, never push.

## Global Constraints

- Every source file starts with `// SPDX-License-Identifier: GPL-3.0-or-later`.
- `brumie-core` stays `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, builds for `riscv32imafc-unknown-none-elf`. Core deps stay `ed25519-dalek`, `miniz_oxide`, `libm`, `sha2`.
- Every dependency licence GPLv3-compatible.
- **Never print a query, a result tied to a query, or any coordinate** — not in stderr, logs, panics, or test failure messages built from real data. Viewer and packer print counts and durations only ("search: N results in X ms").
- The Search section is untrusted input: no panics, every offset/length/count bounds-checked, varints length-capped, counts checked against remaining bytes before allocating; fuzz target `search`.
- Query path memory bounded: nothing allocates in proportion to index size or hit count. Caps (exact): `MAX_QUERY_BYTES = 128`, `MAX_QUERY_WORDS = 8`, `MAX_WORD_CANDIDATES = 64`, `MAX_RESULTS = 16`, `MAX_POSTINGS_SCANNED = 2_000_000`.
- Fuzzy limits (exact): Damerau (OSA) distance ≤ 1 for words of 4–7 letters, ≤ 2 for 8+; under 4 letters exact or prefix only; digit tokens exact or prefix only.
- Ranking: text score first, then entry kind, then distance to the reference.
- Manifest attribution with BAN: `© OpenStreetMap contributors · Base Adresse Nationale`.
- `cargo test --workspace`, `cargo clippy --workspace -- -D warnings`, `cargo fmt --check` and the riscv core build pass at the end of every task.
- Before heavy steps (Task 8) run `free -g` and `nproc`; stop and report on OOM.

## Review Focus

1. **Numbers that belong to the street name** ("place du 11 novembre", "rue du 8 mai 1945"): the street is found with no "number not found" flag. → Task 4 test `number_in_street_name`.
2. **One very common word** ("rue", "r", "de"): returns at most `max_results`, nearest first, within the scan cap, no allocation growth. → Task 4 tests `common_word_is_bounded`, `stop_words_only`.
3. **House number absent from the street** ("999 rue blatin"): street returned with `number_found == false` at the nearest number's position. → Task 4 `missing_house_number`, Task 8 on real data.
4. **Corrupt or hostile section** (offset past end, huge counts, invalid UTF-8 name, unsorted dictionary): error or `None`, never panic; queries on it never panic. → Tasks 2 and 4 (the fuzz target runs queries).
5. **Typing state in the viewer** (T/H/digits/N typed while the box is open, Enter with no results, Esc after a route is shown): keys go to the text box only; Enter with no result does nothing; Esc keeps the route. → Task 9 tests.

---

### Task 1: Text rules and categories

**Files:**
- Create: `crates/core/src/search/mod.rs`, `crates/core/src/search/text.rs`, `crates/core/src/search/category.rs`
- Modify: `crates/core/src/lib.rs` (`pub mod search;`)

**Interfaces:**
- Produces:
  - `pub fn tokenize(s: &str, out: &mut Vec<String>)` — fold + lowercase + split + abbreviation expansion (spec §7.1–7.2). Clears `out` first. Tokens longer than `MAX_TOKEN_BYTES = 48` are truncated at a char boundary.
  - `pub fn fold_into(s: &str, out: &mut String)` — lowercase + accent fold only (used for the typed last word before expansion).
  - `pub fn expand(token: &str) -> Option<&'static str>` — abbreviation table.
  - `pub fn is_stop_word(token: &str) -> bool`.
  - `pub struct Category { pub id: u16, pub label: &'static str, pub words: &'static [&'static str], pub osm: &'static [(&'static str, &'static str)], pub findable_unnamed: bool }`, `pub const CATEGORIES: &[Category]`, `pub fn category(id: u16) -> Option<&'static Category>`, `pub fn is_category_word(token: &str) -> bool`. Ids start at 1 and are **append-only** (stored in packs; doc comment says so). About 40 entries covering spec §7.4; `findable_unnamed` true for fuel, pharmacy, ATM, toilets, parking, charging station.
- Abbreviation table (exact): `st` saint, `ste` sainte, `av`/`ave` avenue, `bd`/`bld`/`bvd` boulevard, `pl` place, `rte` route, `ch`/`chem`/`che` chemin, `imp` impasse, `all` allee, `fg`/`fbg` faubourg, `sq` square, `crs` cours, `qu`/`qua` quai, `res` residence, `lot` lotissement, `za`/`zi` zone, `mt` mont. Stop words (exact): `l d de du des la le les a au aux et en sur`.

- [ ] **Step 1: Failing tests** (inline in `text.rs` / `category.rs`):
  - `folds_french`: `tokenize("L'Église-Saint-Pierre")` = `["l","eglise","saint","pierre"]`; `tokenize("Cœur ÆBß")` = `["coeur","aebss"]`; `tokenize("ÇA  va,  12bis")` = `["ca","va","12bis"]`.
  - `expands_abbreviations`: `tokenize("Av. St-Jean")` = `["avenue","saint","jean"]`; `tokenize("bd")` = `["boulevard"]`; `expand("avenue")` = `None`.
  - `stop_words`: `is_stop_word("de")`, `!is_stop_word("gare")`.
  - `long_token_truncated`: a 100-letter word yields one token of ≤ 48 bytes, valid UTF-8 (use a multibyte letter at the cut).
  - `categories_well_formed`: ids are 1..=N in order, unique; every word is already in `tokenize` normal form (tokenize(word) == [word]); `category(id)` round-trips; `is_category_word("boulangerie")`, `is_category_word("essence")`.
- [ ] **Step 2: Run** `cargo test -p brumie-core search::` — FAIL (module missing).
- [ ] **Step 3: Implement.** Hand-written fold table (Latin-1 + Latin Extended-A, œ→oe, æ→ae, ß→ss); `char::to_lowercase` for the rest; split on `!c.is_alphanumeric()`. `mod.rs` holds the module doc (entry model, conventions from spec §7.3) and re-exports.
- [ ] **Step 4: Run** the tests, clippy, riscv build — PASS.
- [ ] **Step 5: Commit** `feat(core): search text rules and French categories`.

### Task 2: Search section writer and reader

**Files:**
- Create: `crates/core/src/search/format.rs` (reader + layout doc), `crates/core/src/search/write.rs` (feature `write`)
- Create: `crates/core/fuzz/fuzz_targets/search.rs`, seeds `crates/core/fuzz/seeds/search/` (a few small sections written by a test helper)
- Modify: `crates/core/src/search/mod.rs`, `crates/core/fuzz/Cargo.toml` (bin `search`)

**Interfaces:**
- Consumes: `tokenize`, `category` (Task 1).
- Produces:
  - `#[repr(u8)] pub enum EntryKind { Commune = 1, Street = 2, Locality = 3, Place = 4 }`.
  - `pub struct HouseNumber { pub number: u16, pub suffix: u8, pub pos: LonLat }`; suffix codes: 0 none, 1 bis, 2 ter, 3 quater, 4 quinquies, 10..=35 letters a..z. `pub fn parse_suffix(s: &str) -> Option<u8>`, `pub fn format_house(number: u16, suffix: u8, out: &mut String)` ("12", "12 bis", "12 B").
  - Reader: `pub struct SearchIndex<'a>`; `open(bytes: &'a [u8]) -> Result<Self, SearchError>`; `entry_count() -> u32`; `entry(id: u32) -> Option<Entry<'a>>`; `house_numbers(id: u32) -> impl Iterator<Item = HouseNumber> + 'a` (empty on error); `token_count() -> u32`; `dict() -> DictIter<'a>` yielding `(&[u8] /*token, valid until next()*/, Postings)` via a lending `next(&mut self) -> Option<(&[u8], Postings)>`; `postings(p: Postings) -> PostingsIter<'a>` yielding `(u32 /*entry id*/, bool /*context*/)` in ascending id order, stopping at the first malformed varint or out-of-range id.
  - `pub struct Entry<'a> { pub kind: EntryKind, pub category: u16, pub commune: Option<u32>, pub pos: LonLat, pub name: &'a str, pub context: &'a str }` (strings checked as UTF-8 here; `None` if invalid).
  - `#[derive(Clone, Copy)] pub struct Postings { pub count: u32, offset: u32 }`.
  - `pub enum SearchError { BadMagic, UnsupportedVersion(u16), Truncated, BadHeader }`.
  - Writer: `pub struct BuildEntry { pub kind: EntryKind, pub category: u16, pub commune: Option<u32>, pub pos: LonLat, pub name: String, pub context: String, pub search_context: Vec<String>, pub numbers: Vec<HouseNumber> }`; `pub struct IndexBuilder`; `new()`, `add(&mut self, e: BuildEntry) -> u32` (returns the entry id, in insertion order), `finish(self) -> Vec<u8>`. Tokens: name tokens + category words → name postings; `search_context` strings tokenized → context postings; a token that is both keeps the name flag.
- Layout (document byte-exact in `format.rs`'s module doc): magic `BRSX`, version `1`; header of u32 offsets/lengths for every table; fixed 28-byte entry records (kind u8, flags u8, category u16, commune u32 or `u32::MAX`, lon/lat e7 i32, name u32, context u32, numbers u32 or `u32::MAX`); string pool of varint-length-prefixed UTF-8; dictionary sorted bytewise, front-coded in blocks of 16 (per token: shared u8, suffix len u8, suffix, postings offset varint, count varint) plus a u32 block index; postings as varint `(delta << 1) | context`; house numbers as count varint then per number `number` varint, `suffix` u8, zigzag-varint e7 deltas from the entry position, sorted by (number, suffix). Limits: entries ≤ `1 << 24`, tokens ≤ `1 << 22`, strings ≤ 255 bytes, tokens ≤ 48 bytes, ≤ 4096 numbers per entry, varint ≤ 5 bytes.

- [ ] **Step 1: Failing tests** (inline):
  - `round_trip`: 4 entries (one of each kind; the street with numbers 1, 3 bis, 5 B) → every field equal, positions within 1e-7°, numbers in order.
  - `dictionary_sorted_and_complete`: `dict()` yields every token of the entries once, strictly ascending; postings of `"jaude"` = the expected ids; context flag set on the commune-name token of a street.
  - `name_flag_wins`: street "Rue de Clermont" with search_context ["Clermont-Ferrand"] → posting for `clermont` has context = false.
  - `category_words_indexed`: an unnamed bakery place is in the postings of `boulangerie`.
  - `truncated_never_panics`: every prefix of a valid section → `open` errors or every accessor returns without panic.
  - `hostile_counts`: a header claiming `u32::MAX` entries → `Err`, no allocation.
- [ ] **Step 2: Run** `cargo test -p brumie-core search::format` — FAIL.
- [ ] **Step 3: Implement** reader and writer. `open` checks the header against the section length only; per-record checks happen in accessors (like `TileView`).
- [ ] **Step 4: Fuzz target** `search.rs`: `open`, walk up to 256 entries + their numbers, the whole dictionary with up to 64 postings lists. Run `cd crates/core && cargo +nightly fuzz run search fuzz/corpus/search fuzz/seeds/search -- -max_total_time=60` — no crash.
- [ ] **Step 5: Run** tests, clippy, riscv build — PASS. **Commit** `feat(core): search section format`.

### Task 3: Fuzzy dictionary matching

**Files:**
- Create: `crates/core/src/search/fuzzy.rs`

**Interfaces:**
- Consumes: `SearchIndex::dict()`, `Postings` (Task 2).
- Produces:
  - `#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)] pub enum Tier { Exact = 0, Prefix = 1, Fuzzy1 = 2, Fuzzy2 = 3 }`.
  - `pub fn distance(a: &[u8], b: &[u8], max: u8) -> Option<u8>` — OSA distance with transpositions, banded, `None` above `max`.
  - `pub fn prefix_distance(q: &[u8], cand: &[u8], max: u8) -> Option<u8>` — min distance between `q` and any prefix of `cand`.
  - `pub(crate) struct WordQuery<'q> { pub text: &'q [u8], pub alt: Option<&'static str> /*expanded form*/, pub is_last: bool }`.
  - `pub(crate) fn collect(index: &SearchIndex, words: &[WordQuery], out: &mut [Vec<(Postings, Tier)>])` — **one** dictionary pass for all words; each `out[i]` keeps at most `MAX_WORD_CANDIDATES`, best tier first, then larger `count`. Rules: exact → Exact; last word: `starts_with` → Prefix, fuzzy prefix (≤ 1, words ≥ 4) → Fuzzy1; fuzzy per the global limits; digit words exact (non-last) or prefix (last) only; `alt` matched the same way as `text`.
- [ ] **Step 1: Failing tests:** `distance(b"jaures", b"jaures", 1) == Some(0)`; transposition `b"jaurse"` → 1; `b"jaure"` vs `b"jaures"` → 1; `distance(b"abcdef", b"ghijkl", 2) == None`; `prefix_distance(b"boulan", b"boulangerie", 1) == Some(0)`, `b"boulna"` → `Some(1)`; `collect_tiers` on a small built index: "jaude" Exact, last word "jau" Prefix, "jaudr" Fuzzy1, "republiqeu" (10 letters, transposition) Fuzzy1, "rpublque" Fuzzy2, "jau" as non-last word → no candidates, "63" last → prefix of "63000", "av" last → candidates from both `av…` prefixes and `avenue`; `candidate_cap`: last word "a" against an index with 200 `a…` tokens keeps exactly 64.
- [ ] **Step 2: Run** — FAIL. **Step 3: Implement.** Length filter before DP. **Step 4: Run** — PASS. **Commit** `feat(core): fuzzy dictionary matching`.

### Task 4: Query engine

**Files:**
- Create: `crates/core/src/search/query.rs`
- Modify: `crates/core/src/search/mod.rs`, `crates/core/fuzz/fuzz_targets/search.rs` (run 4 queries per input: `"a"`, `"rue de la"`, `"12 jaude"`, a query built from the first 12 input bytes lossily decoded)

**Interfaces:**
- Consumes: Tasks 1–3.
- Produces:
  - `pub struct SearchScratch` (`new()`; holds token, candidate, cursor and heap buffers, all pre-sized to the global caps and reused).
  - `pub struct SearchResult<'a> { pub id: u32, pub entry: Entry<'a>, pub pos: LonLat, pub house: Option<(u16, u8)>, pub number_found: bool, pub score: u32 }` (`pos` = the house number position when one applies, else the entry position; `number_found` true when no house number was asked).
  - `pub fn search<'a>(index: &SearchIndex<'a>, query: &str, reference: LonLat, scratch: &mut SearchScratch, max_results: usize) -> Vec<SearchResult<'a>>` (`max_results` clamped to `MAX_RESULTS`; query truncated to `MAX_QUERY_BYTES` at a char boundary, words beyond `MAX_QUERY_WORDS` dropped).
- Algorithm (spec §7.6, with these exact choices):
  - Readings: always the **name reading** (every word required, stop words optional unless all words are stop words). If the first or last word matches `^\d{1,4}(bis|ter|quater|quinquies|[a-z])?$` (or is 1–4 digits followed by a separate one-letter/suffix word, merged) and is not the only word, also run the **house reading**: that word removed, only Street entries kept, number attached via `house_numbers`. Merge by entry id; on equal score the name reading wins.
  - Intersection: per required word, a merged ascending stream over its candidate postings (cursor heap); leapfrog-intersect the streams; stop after `MAX_POSTINGS_SCANNED` decoded postings in total; keep a top-`max_results` heap.
  - Score (lower is better): per required word `tier as u32 * 10 + if context { 15 } else { 0 }`, summed. Order key: `(score, kind_rank, distance_m as u32)` with kind_rank Commune 0, Street/Locality 1, Place 2 — Place 0 when any query word exactly matches a category word (`is_category_word`). Distance: equirectangular metres from `reference`.
  - House reading: number present → `pos` of that number, `number_found = true`; absent → nearest number (by numeric distance) position, `number_found = false`; street with no numbers → entry pos, `number_found = false`.
- [ ] **Step 1: Failing tests** on a synthetic index (test helper in `query.rs` building ~30 entries: communes Clermont-Ferrand 63000 and Chamalières 63400; streets "Place de Jaude", "Rue Blatin" (numbers 1, 2, 10, 10 bis), "Avenue Jean Jaurès" in both communes, "Place du 11 Novembre", "Rue du 8 Mai 1945"; places: unnamed fuel station, "Boulangerie Dupont", a pharmacy; filler streets):
  - `exact_beats_fuzzy`: "jaude" ranks Place de Jaude first; "jaudr" still finds it with a higher score.
  - `name_beats_context` and `context_word_filters`: "jaures chamalieres" → the Chamalières avenue first.
  - `nearer_wins_on_tie`: "jaures" with the reference next to each avenue in turn flips the order.
  - `prefix_as_you_type`: "place de jau" finds Place de Jaude.
  - `abbreviation`: "pl jaude" and "av jean jaures" find them.
  - `house_number`: "10 bis rue blatin" → house `(10, 1)`, `number_found`, `pos` equals that number's position; "rue blatin 2" works too.
  - `missing_house_number`: "999 rue blatin" → Rue Blatin, `number_found == false`, `pos` = number 10 bis's or 10's position (nearest numeric).
  - `number_in_street_name`: "place du 11 novembre" → that street, `house == None`; "8 mai 1945" → Rue du 8 Mai 1945 first, `house == None`.
  - `category_word`: "station essence" → the unnamed fuel station first; "boulangerie" → both bakeries, places ranked before any street named "Boulangerie".
  - `postcode`: "jaures 63400" → only the Chamalières avenue.
  - `common_word_is_bounded`: an index with 50 000 streets named "Rue N…" → "rue" returns exactly `max_results`, sorted by distance, and `scratch` buffer capacities are unchanged after a second call (assert via a test-only `SearchScratch::capacity_sum()`).
  - `stop_words_only`: "de la" returns results without panicking.
  - `empty_and_junk`: "", "   ", "!!!" → empty; a 1 000-byte query → no panic.
- [ ] **Step 2: Run** — FAIL. **Step 3: Implement.** **Step 4: Run** tests, clippy, riscv build; rerun the fuzz target 60 s — PASS. **Step 5: Commit** `feat(core): offline search query engine`.

### Task 5: BAN reader in the packer

**Files:**
- Create: `crates/packer/src/ban.rs`, `scripts/fetch-ban.sh`
- Modify: `crates/packer/src/lib.rs` (`pub mod ban;`), `crates/packer/Cargo.toml` (`flate2 = "1"`)

**Interfaces:**
- Produces: `pub struct BanRow { pub numero: u32, pub rep: String, pub nom_voie: String, pub code_postal: String, pub code_insee: String, pub nom_commune: String, pub lon: f64, pub lat: f64, pub nom_ld: String }`; `pub fn read(path: &Path, bounds: Bounds, out: &mut Vec<BanRow>) -> Result<usize, String>` (streams a `.csv.gz` or `.csv`, columns located by header name, keeps rows inside `bounds`, skips malformed rows and counts them in the returned value; errors never include row content or coordinates); `pub fn parse_line(line: &str, cols: &Columns) -> Option<BanRow>` with semicolon separation and `"…"` quoted fields (`""` escapes).
- `fetch-ban.sh <dep>...` downloads `https://adresse.data.gouv.fr/data/ban/adresses/latest/csv/adresses-<dep>.csv.gz` into `data/ban/` with `curl -fL --retry 3`, skipping files already present.
- [ ] **Step 1: Failing tests:** `parses_row` (header + one row with `rep=bis`, accents in `nom_voie`); `quoted_fields` (a field `"Rue ""du"" Pont; Bas"`); `missing_column_errors` (header without `lon`); `bounds_filter` (two rows, one outside); `lieu_dit_row` (`numero=99999`, `nom_ld` set); `gz_round_trip` (write a gz fixture in a temp dir, read it).
- [ ] **Step 2–4:** FAIL → implement → PASS. **Step 5: Commit** `feat(packer): BAN address reader and fetch script`.

### Task 6: OSM search pass

**Files:**
- Create: `crates/packer/src/osm/places.rs`
- Modify: `crates/packer/src/osm/mod.rs`

**Interfaces:**
- Consumes: `CATEGORIES` (Task 1), `Bounds`.
- Produces: `pub struct OsmSearchData { pub pois: Vec<OsmPoi>, pub places: Vec<OsmPlace>, pub addresses: Vec<OsmAddress>, pub roads: Vec<OsmRoad> }`; `OsmPoi { name: Option<String>, category: u16, pos: LonLat }`; `OsmPlace { name: String, place: String /*city, town, village, suburb, …*/, pos: LonLat }`; `OsmAddress { housenumber: String, street: String, city: Option<String>, postcode: Option<String>, pos: LonLat }`; `OsmRoad { name: String, pos: LonLat, length_m: f64 }` (one per way: the way's middle node); `pub fn load_search(pbf: &Path, bounds: Bounds) -> Result<OsmSearchData, String>`.
- Pass shape: pass 1 reads nodes (POIs, places, addresses on nodes) and ways (POI/address areas, named car-routable highways — reuse `tags::parse_way` for "car-routable") keeping only node ids needed (centroid = mean of up to all nodes for areas, middle node for roads); pass 2 resolves those ids. Keep strings only for kept objects. Unnamed POIs kept only when `findable_unnamed`. Everything outside `bounds` dropped.
- [ ] **Step 1: Failing tests:** use the existing test style in `read.rs` (tag-level helpers, no PBF): `poi_category_from_tags` (shop=bakery named → bakery id; unnamed bakery dropped; unnamed fuel kept), `place_kinds` (suburb kept, `place=county` dropped), `address_from_tags`, `named_road_only_car_routable` (footway dropped). Plus `load_search_on_fixture_pbf` if a small PBF fixture exists in packer tests; otherwise cover `load_search` in Task 8.
- [ ] **Step 2–4:** FAIL → implement → PASS. **Step 5: Commit** `feat(packer): OSM pass for search`.

### Task 7: Search section assembly and CLI

**Files:**
- Create: `crates/packer/src/search.rs`, `crates/packer/tests/search.rs`
- Modify: `crates/packer/src/lib.rs`, `crates/packer/src/main.rs`, `scripts/build-puy-de-dome.sh`

**Interfaces:**
- Consumes: Tasks 2, 5, 6.
- Produces: `pub fn build_search(ban: &[BanRow], osm: &OsmSearchData) -> (Vec<u8>, SearchStats)` (`SearchStats` implements `Display` with counts only).
- Assembly rules (spec §7.3, §7.7):
  - Communes: one per BAN `code_insee` (name `nom_commune`, postcodes = distinct `code_postal`, pos = OSM `place=city|town|village` node of the same normalized name within 10 km, else mean of its rows; context `"<postcodes> · <département name>"` from a 2-digit table for the départements in scope). Then each OSM city/town/village node with no commune of the same normalized name within 10 km → a commune entry (context = département from nearest commune or empty).
  - Streets from BAN: group by (`code_insee`, normalized `nom_voie`); numbers from rows (`numero` < 99999, suffix via `parse_suffix(rep)`), dedup (number, suffix); pos = number closest to the median number. Lieux-dits: `numero == 99999` rows → street entries without numbers at the row position, name `nom_ld` (or `nom_voie`).
  - OSM roads: group by (nearest commune, normalized name); skip if that commune has a BAN street of the same normalized name; pos = point of the longest way.
  - OSM addresses: skip if a BAN number with the same normalized street + number lies within 200 m; else add to the same-named street in the nearest commune, or create a street (commune from `addr:city` match, else nearest).
  - Localities: OSM suburb, quarter, neighbourhood, hamlet, isolated_dwelling, locality.
  - Places: OSM POIs, commune = nearest commune; context `"<category label> · <commune>"`.
  - `search_context` for streets, localities and places: commune name + its postcodes.
- CLI: subcommand `search --pbf --bounds --ban <file>... --out`; `build` gains `--ban <file>...` and `--ban-date yyyymmdd` (required together; without `--ban` no Search section); `wrap` gains `--search <file>` and `--ban-date`; new `add-search --pack <in> --search <file> --ban-date <d> --key <secret> --key-id <u8> --out <pack>`: verifies `<in>` with the public key of `--key` (the pack must already be signed with that key), copies its MapTiles and Routing sections and manifest fields (pack id, osm date), adds/replaces Search, sets `ban_date` and the BAN attribution, re-signs, self-checks like `wrap`. When a Search section built with BAN is present, attribution = the global-constraint string.
- `build-puy-de-dome.sh`: runs `scripts/fetch-ban.sh 03 15 19 23 42 43 63` and passes `--ban data/ban/adresses-*.csv.gz --ban-date` (mtime of the newest file, yyyymmdd).
- [ ] **Step 1: Failing tests** (`tests/search.rs`, synthetic `BanRow`/`OsmSearchData`): `ban_groups_streets` (3 rows same street → 1 street with 3 numbers, bis kept); `lieu_dit_entry`; `osm_road_added_only_without_ban_twin`; `osm_address_dedup_200m` (same number 50 m away dropped, 500 m away kept); `osm_town_without_ban_commune`; `places_get_nearest_commune`; `end_to_end_searchable`: build → `SearchIndex::open` → `search("10 rue blatin")` finds the number. CLI test in `tests/wrap.rs` style: `add_search_keeps_other_sections` (sections MapTiles and Routing byte-identical, Search present, attribution and `ban_date` set, pack verifies).
- [ ] **Step 2–4:** FAIL → implement → PASS. **Step 5: Commit** `feat(packer): build and add Search sections`.

### Task 8: Real data — fixtures, integration and timing

**Files:**
- Modify: `testdata/clermont.brumiepack`, `testdata/README.md`, `.gitignore` (`data/ban/`)
- Create: `crates/core/tests/search_clermont.rs`, `crates/core/tests/search_timing.rs`

- [ ] **Step 1:** `free -g; nproc`. `scripts/fetch-ban.sh 03 15 19 23 42 43 63`.
- [ ] **Step 2:** Build the Clermont Search section: `cargo run -p brumie-packer --release -- search --pbf data/auvergne-latest.osm.pbf --bounds=3.05,45.76,3.12,45.80 --ban data/ban/adresses-63.csv.gz --out data/tmp/clermont.search`, then `add-search --pack testdata/clermont.brumiepack … --key keys/dev.secret --key-id 0 --out testdata/clermont.brumiepack.new` and move it over the fixture. Existing routing and renderer tests still pass (sections unchanged).
- [ ] **Step 3:** `testdata/README.md`: Search section line, the `add-search` command, "Adresses: Base Adresse Nationale, Licence Ouverte 2.0".
- [ ] **Step 4: Integration tests** (`search_clermont.rs`, fixture loaded like `routing_clermont.rs`, reference = Place de Jaude area; assertion messages name the case, never coordinates): "place de jaude" → first result name "Place de Jaude", kind Street; "plce de jaud" → same; "clermont" → first result kind Commune named "Clermont-Ferrand"; "rue blatin" → "Rue Blatin" in the top 3; "10 rue blatin" → house 10 with `number_found`; "pharmacie" → ≥ 1 Place with the pharmacy category in the top 3; "station essence" → ≥ 1 fuel Place. If a real-data case doesn't hold, investigate (systematic-debugging) before changing the expectation; report any change.
- [ ] **Step 5:** Rebuild `data/puy-de-dome.brumiepack` with `scripts/build-puy-de-dome.sh` (heavy: watch memory; record peak RSS with `/usr/bin/time -v`). `search_timing.rs` (`#[ignore]`, skips when the pack is missing, like `routing_timing.rs`): 20 fixed queries typed char by char, prints max and mean ms per keystroke and the Search section size. Target max < 20 ms (release). Report numbers; don't tune here if over — record it.
- [ ] **Step 6: Commit** `test: Clermont search fixture and real-data search tests`.

### Task 9: Viewer search state

**Files:**
- Create: `crates/viewer/src/search_ui.rs`
- Modify: `crates/viewer/src/routing_ui.rs`, `crates/viewer/src/pack_source.rs`, `crates/viewer/src/main.rs` (`mod search_ui;`)

**Interfaces:**
- Consumes: `search`, `SearchIndex`, `format_house` (core).
- Produces:
  - `LoadedPack::search(&self) -> Option<SearchIndex<'_>>` (same pattern as `routing()`).
  - `RouteUi::pending_start(&self) -> Option<LonLat>`; `RouteUi::set_route(&mut self, src: &dyn RoutingSource, from: LonLat, to: LonLat)` (clears, sets `Stage::Done`, computes).
  - `pub enum SearchKey { Backspace, Up, Down, Enter, Escape }`; `pub enum SearchOutcome { Ignored, Changed, Picked(LonLat) }`.
  - `pub struct SearchView { pub query: String, pub rows: Vec<(String, bool /*selected*/)>, pub notice: Option<&'static str> }`.
  - `pub struct SearchUi`: `new()`, `is_open()`, `open()`, `on_text(&mut self, idx: Option<&SearchIndex>, text: &str, reference: LonLat) -> bool`, `on_key(&mut self, idx: Option<&SearchIndex>, key: SearchKey, reference: LonLat) -> SearchOutcome`, `view(&self) -> Option<SearchView>`. Shows up to 8 results; row text `"<name>  <context>"`, with the house number prefixed ("10 bis Rue Blatin") and `" (n° introuvable)"` when `!number_found`. No index → notice `"no search data"`. Enter picks the selected row and closes; Enter with no rows → `Ignored`; Esc closes and keeps the query cleared. Query capped at `MAX_QUERY_BYTES`. Prints at most `search: N results in X ms`.
- [ ] **Step 1: Failing tests** (no window; build a small index with the core writer): `typing_updates_results`, `arrows_move_selection_and_clamp`, `enter_picks_selected_position`, `enter_without_results_ignored`, `escape_closes`, `backspace_edits`, `no_index_notice`, `number_missing_label`; in `routing_ui.rs`: `set_route_computes_cards` (on the Clermont fixture like existing tests) and `pending_start_after_one_click`.
- [ ] **Step 2–4:** FAIL → implement → PASS. **Step 5: Commit** `feat(viewer): search box state`.

### Task 10: Viewer wiring and drawing

**Files:**
- Modify: `crates/viewer/src/app.rs`, `crates/viewer/src/overlay.rs`

**Interfaces:**
- Consumes: Task 9.
- `/` opens the box. While open, `KeyEvent.text` goes to `on_text` (filtered to non-control chars) and Backspace/arrows/Enter/Escape (named keys) to `on_key`; nothing reaches `ui_key`, the N toggle or digits. Reference = `unproject(camera.center)`. On `Picked(to)`: `from = route_ui.pending_start().unwrap_or(unproject(camera.center))`; `route_ui.set_route` (or `no_routing()` without a routing section); camera centre moves to `to`; `routes_changed()`.
- `Overlay::draw` gains `search: Option<&SearchView>`: a panel under the status line (query line with a caret, then rows, selected row highlighted in navigation blue `#2F6BFF` text or background); route cards are hidden while the box is open. Attribution unchanged (comes from the manifest).
- [ ] **Step 1: Failing test:** `ui_key` unchanged; new pure helper `fn typed_text(text: &str) -> Option<&str>` (drops control chars) with a test; overlay layout helper test if a pure function is extracted (rows ≤ 8, panel does not overlap the attribution at 800×600).
- [ ] **Step 2–4:** FAIL → implement → PASS (`cargo test --workspace`, clippy, fmt).
- [ ] **Step 5: Manual check by the user.** Ask the user to run `cargo run -p brumie-viewer --release -- data/puy-de-dome.brumiepack --key testdata/dev.pub --key-id 0` and try: `/`, "place de jaude", a typo, "10 rue blatin", "station essence", Enter → route cards; Esc; T/H typed in the box. Screenshot with `niri msg action screenshot-window --id <id>` when asked. Fix what they report.
- [ ] **Step 6: Commit** `feat(viewer): search box picks the destination`.

### Wrap-up

- [ ] Update `docs/superpowers/followups/plan-3-deferred.md` with review findings left open, `.superpowers/RESUME.md` with the new state, and CLAUDE.md "Commands" if a command was added (fuzz target name list is generic, no change needed). Ask the user before merging.
