# Design

Mockups chosen in the Plan 4.4 design pass: `plan-4-4/*.html` (open in a
browser). Design note: `docs/superpowers/specs/2026-12-28-plan-4-4-full-app-design.md`.
The older mockups in `old/` (blue navigation, old route types) are superseded.

## Brand and navigation

Violet is the brand (app chrome: search accents, switches, buttons, app icon)
and the navigation color (the route being driven, the position puck, the
turn card): `#7C3AED`, lifted to `#9B6BFF` on dark backgrounds. Route line:
day `#7C3AED` with casing `#4C1D95`; night `#9B6BFF` with casing `#2E1065`.

## Browsing screen

- Full-detail map, position, recenter button, attribution, menu (top left:
  map pack, day/night, About).
- Bottom sheet with a one-line "Search" bar (places, addresses, categories)
  and a violet directions button that opens the route selector.
- Tap an icon or place name: its place sheet. Long-press: a "Point on the
  map" pin.

## Search and place sheet

- Rows: icon disc, name, then "Category, street" (or "Address, town"),
  distance at the right. No "·" separators; distances never wrap; long names
  end with "…".
- Place sheet: name, category, address, distance; Directions (left) and Go
  (right, main button, same size). Go drives there now on Fastest from the
  current position.

## Route selector

- From / To (editable, ⇅ swaps). Start only when From is "My location".
- One row: ⚙ route options, toll switch (icon), Car chip.
- Routes on the map in their type colors with time labels; cards below;
  Start. A + adds stops (Plan 4.5).
- ⚙ Route options: Avoid highways; later Avoid dirt roads, Top speed.

## Driving screen

- Turn card at the top (distance, road, lanes), the following turn under it.
- Toll switch top right, under the turn card.
- Speed and speed limit bottom left.
- Bottom panel: arrival, time left, distance, End, "Offline map" and "Trip
  not recorded" badges.
- Recenter button after panning away; follow mode returns on its own.
- Hazard alert and report button come with hazards (Plan 5). No mute button.

## Toll icon

A gate with a € coin, on the driving screen and the route selector: icon A of
`plan-4-4/7-toll-icon.html`, chosen by the owner (2026-12-31). Violet when tolls
are allowed, struck through when avoided.

The € coin is for Europe only. Outside Europe the coin shows the local currency
sign, such as $ (owner's decisions, 2026-12-31 and 2027-01-02), to be built with the first map outside Europe: only a map
of France exists today.

## Position and route lines

- Position while browsing: a violet dot with a white border and its accuracy
  circle, grey when the last fix is over 30 s old.
- Planned routes: the selected one is drawn on top and wider. Each has a time
  tag in its color; tags never cover each other, and the selected route always
  keeps its own.

## Arrival

A card: "You've arrived", the place, its address, trip time and distance,
Done.

## Route colors

Each route type has one color, used everywhere: list, map line, time label.
A color always comes with its icon and name.

| Route type | Color | Icon | Meaning |
|---|---|---|---|
| Fastest | `#E3B505` gold | lightning | Quickest arrival, tolls per the toll switch |
| Eco | `#1FA463` green | leaf | Least fuel or battery used |
| Shortest | `#0FB5C9` cyan | double arrow | Fewest kilometres |
| Simplest | `#8C97A6` slate | straight arrow | Fewest turns and junctions |
| Truck-safe | `#A8743A` brown | truck | Fits the truck's height, weight and length (truck mode) |

Reserved, never used for a route type:

| Color | Use |
|---|---|
| Navigation violet `#7C3AED` / `#9B6BFF` | The route being driven, your position, turn card, brand |
| Hazard orange `#FF7A2F` | Hazard reports and the report button |
| Police blue `#3346C9` | Police reports |
| Closure red `#E5332A` | Closed roads, restrictions, end navigation |

Once driving starts, the active route switches to navigation violet.

## Map colors

Roads are drawn as a casing (outline) under a fill. Every casing draws under
every fill, so crossings read cleanly. Values are in `crates/core/src/style.rs`.

| Road | Fill day | Fill night | Casing day | Casing night |
|---|---|---|---|---|
| Motorway | `#E3E0EF` lavender | `#5A566E` | `#BCB7D0` | `#2C2A38` |
| Trunk | `#EEECF4` | `#4A4759` | `#BCB7D0` | `#2C2A38` |
| Other roads | white to light grey (unchanged) | greys (unchanged) | `#E4E0D8` | `#0C0E11` |

Fill widths in logical px at zoom 10 / 13 / 15 / 17 (linear between, constant
outside). Casing is the fill plus 1 px below zoom 13 and plus 2 px from zoom 13.

| Road | 10 | 13 | 15 | 17 |
|---|---|---|---|---|
| Motorway | 2.5 | 5 | 8 | 14 |
| Trunk | 2.5 | 4.5 | 7 | 12 |
| Primary | 2 | 4 | 7 | 12 |
| Secondary | 1.5 | 3.5 | 6 | 11 |
| Tertiary | 1 | 3 | 5 | 10 |
| Minor, service, track, path (from zoom 12) | 1 | 2 | 3.5 | 8 |

Draw order: casings 20 to 25 (minor to motorway), fills 30 to 35.

## Labels

Colors and sizes are in `crates/core/src/style.rs` (`LabelPalette`). Sizes are
logical px at depth 1, scaled by `clamp(1 / depth, 0.7, 1.15)`. Text has a halo
in the map background color. Reserved colors (navigation violet, hazard orange,
closure red, police blue) are never used for labels.

| Role | Day text / halo | Night text / halo | Size, weight |
|---|---|---|---|
| Street, road number | `#3A3F47` / `#F2F0EB` | `#D7DBE2` / `#111418` | 12.5, SemiBold |
| Neighbourhood (suburb, quarter, neighbourhood) | `#5A566E` / `#F2F0EB` | `#A39DC0` / `#111418` | 12, Bold, uppercase, letter spacing 0.14 em |
| City / town / village | `#2B2F36` / `#F2F0EB` | `#E8EAEE` / `#111418` | 16 / 14 / 12.5, Bold / Bold / SemiBold |
| POI name | `#6B717C` / `#F2F0EB` | `#A9B0BB` / `#111418` | 11.5, SemiBold |
| House number | `#8A919C` / `#F2F0EB` | `#8A919C` / `#111418` | 10, SemiBold |

POI icon: disc 20 px wide, 2 px border in the halo color, white symbol 13 px.
Disc colors: pharmacy `#2E8B57`, parking `#3D63C9`, fuel `#5B6472`, grocery
`#7A6A9E`, bakery and restaurant `#9A7B4F`, other POIs `#7D8590`.

Fuel price pill (neutral, never orange): day fill `#FFFFFF`, border `#C9CDD3`,
text `#22262C`; night fill `#2A2F37`, border `#3A404A`, text `#E8EAEE`. 11 px
Bold, 18 px high, 1 px border.
