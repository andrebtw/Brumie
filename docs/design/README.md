# Design

Live mockups (interactive): https://claude.ai/artifact/DtYVvy42cuaRj5cAQiDwfL

- `screens.png`: driving screen and route choice screen, night and day.
- `route-colors.png`: the route color system.
- `*.dc.html`: source of each mockup screen. These open in the design canvas
  linked above, not as plain web pages.

## Driving screen

- Turn card at the top (distance, street, lanes, next turn).
- Hazard alert under it, with "gone" and "still there" buttons.
- Toll toggle always reachable on the left, above the speed. Switching it
  re-routes at once and updates arrival time, time left and distance.
- Speed and speed limit bottom left, report button bottom right.
- Bottom panel: arrival, time left, distance, end button, "Offline map" and
  "Trip not recorded" badges.

## Route choice screen

- From/To at the top, then the toll toggle, the highway toggle and vehicle
  type.
- Map with every proposed route in its route type color and a time label on
  each line. The selected route is drawn thicker.
- One card per route: icon in the route color, name, time, distance, a short
  note (tolls, fuel saved), arrival time.
- Switching the toll toggle recomputes every route with or without tolls;
  the highway toggle does the same with motorways. The highway toggle is on
  this screen only, never on the driving screen.

## Route colors

Each route type has one color, used everywhere: list, map line, time label.
Seven types at most. A color always comes with its icon and name.

| Route type | Color | Icon | Meaning |
|---|---|---|---|
| Fastest | `#8B5CF6` purple | lightning | Quickest arrival, tolls and highways per the toggles |
| Eco | `#1FA463` green | leaf | Least fuel or battery used |
| Shortest | `#0FB5C9` cyan | double arrow | Fewest kilometres |
| No tolls | `#E3B505` gold | crossed-out coin | Best route with no toll roads |
| No highways | `#E84393` pink | road | Stays on regular roads |
| Simplest | `#8C97A6` slate | straight arrow | Fewest turns and junctions |
| Truck-safe | `#A8743A` brown | truck | Fits the truck's height, weight and length (truck mode) |

Reserved, never used for a route type:

| Color | Use |
|---|---|
| Navigation blue `#2F6BFF` | The route being driven, your position, turn card |
| Hazard orange `#FF7A2F` | Hazard reports and the report button |
| Police blue `#3346C9` | Police reports |
| Closure red `#E5332A` | Closed roads, restrictions, end navigation |

Once driving starts, the active route switches to navigation blue.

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
in the map background color. Reserved colors (navigation blue, hazard orange,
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
