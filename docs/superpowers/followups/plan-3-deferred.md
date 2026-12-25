# Plan 3 follow-ups (deferred review findings)

Findings from the Plan 3 ("search") task reviews and the final
whole-branch review that were left for later. The final fix wave
(a3b5a68..4255792) fixed the category flood ("gare" now shows the
station), "12 r …" house numbers, the as-you-type "rue du 8 mai 19" case,
key repeat in the search box, the place-of-worship and tourist-office
categories, and the fuzz target's query input. Everything below is still
open. Delete an entry when it is fixed.

## Product questions for the owner

- **Bus stops in a car app.** `highway=bus_stop` is a search category.
  Same-named stops within 300 m are now merged, so each shows once, but a
  driver rarely wants a bus stop. Keep, demote, or drop the category?
- **A category word lists every place of that category**, nearest first
  ("mosquee" lists any place of worship). Fine for "pharmacie"; for
  words that name a subtype, consider matching the name too.
- Unnamed places of one category show as identical rows ("Parking ·
  Clermont-Ferrand" six times). A distance column would tell them apart.

## Before France-scale packs

- **Dictionary walk is linear per keystroke.** `block_start` exists but no
  `DictIter` can start from a block, so exact and prefix lookups can't
  binary-search the blocks. Fine for Puy-de-Dôme (max about 13 ms per
  keystroke on desktop); revisit for a France dictionary and for tier 0.
- Département name table covers 03 15 19 23 42 43 63 only (ruling R11).
  Unknown codes give an empty département in the commune context.
- Packer: `w.refs().collect()` runs for every way before filtering; the
  category lookup scans the whole table per tag; the twin map holds one
  `String` per BAN row; `ban::read` allocates a `Vec<String>` per row.
  Peak RSS was 565 MiB on Puy-de-Dôme (Planetiler 3.46 GiB).
- OSM relations (multipolygon POIs) and `addr:place`-only addresses are
  skipped (ruling R9).
- `build` checks the `--ban` paths only after the routing step.
- The Puy-de-Dôme pack was refreshed with `add-search` after the last
  search fixes; the full `build-puy-de-dome.sh` run (including `build
  --ban`) last ran before rulings R15/R16.

## Ranking and query

- House word at the end loses the prefix on the street word: "rue blat
  10" finds nothing (rare typing order).
- Two query words can match the same entry token ("rue du 19 mars 19").
- Fuzzy prefix noise on 4-letter last words ("rue de la gare" lists "Rue
  maréchal Foch" lower down via "mare").
- `r` → `rue` also applies to names (a lone "R" in a name becomes "rue").
- A merged place sits at its first object, not at the group's centre.
  Two real branches of one chain within 300 m merge into one entry.
- Trailing "12 r" ("rue blatin 12 r") no longer reads "r" as a house
  suffix, since "r" now expands to "rue"; "12r" and leading "12 r …" work.
- The 300 m place merge scans each (category, name) group linearly:
  quadratic for very common names ("Mairie" bus stops) at France scale.
  A coarse grid key fixes it.
- Ctrl/Alt/Super + letter types into the viewer's search box.
- `fastfood` can't match "fast-food" (tokenize splits it); add "fast".
- Spec §7.6's "all words in name" bonus was replaced by the plan's score
  formula; stop words are unscored (ruling R6).

## Packer and data

- OSM twin check ignores the suffix: an OSM "12 bis" near a BAN "12" on
  the same street is dropped.
- An unparseable BAN `rep` becomes suffix 0 (can merge into the plain
  number).
- `stats.osm_addresses` counts numbers before the final dedup.
- A street created from OSM addresses keeps its first postcode only.
- `ATTRIBUTION_BAN` repeats the OSM string, and `add-search` overwrites
  the input's attribution: the "© OpenMapTiles" credit TODO must touch
  both.
- `build-puy-de-dome.sh` globs every file in `data/ban/`; `BAN_DATE` is
  the download time, and present files are never refreshed.
- BAN reader: gzip detected by extension only; invalid UTF-8 replaced
  silently; quoted newlines unsupported (undocumented).
- `fetch-ban.sh` doesn't validate the département code.
- The 2 stray Pont-du-Château BAN rows inside the Clermont bounds still
  make a one-street commune entry in the fixture.
- Leading "ß" capitalizes to "SS" (irrelevant for French data).

## Section format and writer

- Writer checks latitude against ±180° (reader rejects > 90°, so a bad
  latitude drops the entry silently) and doesn't validate commune ids.
- Writer silently cuts more than 4096 house numbers per entry and doesn't
  dedup (the packer dedups).
- Repeated literals (48, `1_800_000_000`, the suffix check) instead of
  `MAX_TOKEN_BYTES`, `LON_LIMIT_E7`, `valid_suffix`; a bare
  `u32_len(out.len());` statement.

## Viewer

- The query line gets the "> " prefix through the selected-card flag.
- `place_search` duplicates the `place_cards` loop.
- `query_is_capped`'s second assertion is trivially true; redundant
  `.take(MAX_ROWS)`.

## Test gaps

- Format: no targeted tests that an invalid UTF-8 name, a commune id ≥
  count or postings past the end give `None` (fuzz and byte-flip tests
  cover no-panic only); no dictionary-order test across a 16-token block
  boundary.
- Fuzzy: `candidate_cap` checks only the count, not eviction order;
  `distance` edge cases (empty, length gap > max, transposition at the
  ends) and the fuzzy-prefix tier branch are untested.
- Query: no test for the more-than-8-words path; `corrupt_entry_skipped`
  hard-codes the 64-byte header and 28-byte record.
- Packer: `search` subcommand and `build --ban` have no automated test (no
  small PBF fixture); no tests for `Pass1::node`, the pass-2 centroid, or
  the missing-middle-node fallback; BAN reader lacks BOM, CRLF, empty-file
  and gz+bounds tests; test temp dirs aren't removed.
- Viewer: `pick_destination` is untested (needs a window).
- `cargo clippy --all-targets` reports 3 `repeat_n` lints in
  `search/text.rs` tests (the CLAUDE.md clippy command is clean).

## Process

- Tasks 1, 2, 3 and 9 have no clean RED capture (tests and code written
  together, RED reproduced afterwards or not at all).

## Rulings made during execution

Decisions taken on the owner's behalf while running the plan, with the
cost if each turns out wrong.

- R1: no `ld` abbreviation (single-token expansions only). Cost: "ld"
  doesn't expand to "lieu dit".
- R2: the query test index has a second bakery and a "Rue de la
  Boulangerie". Cost: none.
- R3: no `.gitignore` change (`data/` already ignored). Cost: none.
- R4: the two `SearchScratch` types are referred to by module path.
  Cost: none.
- R5: non-last query words use the expanded form; the last word matches
  as typed and expanded. Cost: none.
- R6: stop words are optional and unscored (all required if the query is
  only stop words). Cost: "rue de la gare" and "rue la gare" rank equal.
- R7: the house number comes from the first word if it qualifies, else
  the last. Cost: "8 mai 1945" tries 8 only (the name reading still wins).
- R8: a postcode is an ordinary required word (context postings), no
  separate filter. Cost: a postcode inside a street name would also
  match.
- R9: the OSM search pass reads nodes and ways only; `addr:place`-only
  addresses skipped. Cost: some large-area POIs and hamlet addresses
  missing.
- R10: no PBF fixture in packer tests; `load_search` runs on real data in
  Task 8. Cost: the PBF path has no automated test.
- R11: département names for 03 15 19 23 42 43 63 only. Cost: other packs
  need the table extended.
- R12: a Search section is written only with at least one `--ban`. Cost:
  no OSM-only section.
- R13: lieux-dits come from distinct `nom_ld` values (the current BAN has
  no `numero = 99999` rows). Cost: some cadastral-only names become
  entries.
- R14: an OSM road or fallback address with a same-named BAN street within
  1 km in any commune is skipped or attached. Cost: a different
  same-named street within 1 km across a border is lost (rare).
- R15: the first letter of BAN street and lieu-dit names is capitalized.
  Cost: none known.
- R16: OSM objects take the commune of the nearest BAN address within
  1 km, else the nearest commune centre. Cost: a place within 1 km of a
  neighbour's address across a border may take that commune.
- R17: `SearchUi::open(has_index)` so "no search data" shows at once.
  Cost: one-argument change against the plan.
- R18: the viewer's key routing is a pure, tested function. Cost: none.
- R19: bus stops kept; same-named places within 300 m merged; a place
  ranks first only when its own category words match. Cost: bus stops
  still appear, once each.
- R20: the final fix wave also took the place-of-worship and
  tourist-office category fixes, the fuzz query from the input tail and
  extra real-data tests. Cost: one fixture rebuild.
