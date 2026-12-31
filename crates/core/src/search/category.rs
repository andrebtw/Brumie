// SPDX-License-Identifier: GPL-3.0-or-later
//! French category table: OSM tags to a label and search words. Also which
//! category a query names, and the icon class of a category.

use alloc::string::String;
use alloc::vec::Vec;

use super::query::{MAX_QUERY_BYTES, cut, last_word};
use super::{fold_into, is_stop_word, tokenize};
use crate::labels::PoiClass;

/// Fewest letters (bytes, once folded) that stand for the start of a word.
const MIN_PREFIX: usize = 3;

/// One category of point of interest.
///
/// Ids are stored in packs: **append-only**. Never renumber, reorder ids or
/// reuse one; add new categories at the end with the next id.
#[derive(Debug)]
pub struct Category {
    /// Stable id, starting at 1.
    pub id: u16,
    /// French display label.
    pub label: &'static str,
    /// Search words, in `tokenize` normal form (one token each).
    pub words: &'static [&'static str],
    /// English words, in the same form. Only [`category_of_query`] knows
    /// them: they are neither indexed nor ranked. One of another category's
    /// words, in either language, must not be repeated here.
    pub words_en: &'static [&'static str],
    /// OSM `(key, value)` tags that map to this category (any one of them).
    pub osm: &'static [(&'static str, &'static str)],
    /// A second `(key, value)` tag the object must also carry, if any
    /// (`information=office` for `tourism=information`: boards and
    /// guideposts are not tourist offices).
    pub also: Option<(&'static str, &'static str)>,
    /// True when a place of this category is indexed even without a name.
    pub findable_unnamed: bool,
}

macro_rules! cat {
    ($id:expr, $label:expr, [$($w:expr),+], [$($e:expr),+], [$(($k:expr, $v:expr)),+], $unnamed:expr) => {
        Category {
            id: $id,
            label: $label,
            words: &[$($w),+],
            words_en: &[$($e),+],
            osm: &[$(($k, $v)),+],
            also: None,
            findable_unnamed: $unnamed,
        }
    };
    ($id:expr, $label:expr, [$($w:expr),+], [$($e:expr),+], [$(($k:expr, $v:expr)),+], also ($ak:expr, $av:expr), $unnamed:expr) => {
        Category {
            id: $id,
            label: $label,
            words: &[$($w),+],
            words_en: &[$($e),+],
            osm: &[$(($k, $v)),+],
            also: Some(($ak, $av)),
            findable_unnamed: $unnamed,
        }
    };
}

/// All categories, ordered by id (1..=N).
pub const CATEGORIES: &[Category] = &[
    // Food
    cat!(
        1,
        "Boulangerie",
        ["boulangerie", "pain"],
        ["bakery", "bread"],
        [("shop", "bakery")],
        false
    ),
    cat!(
        2,
        "Restaurant",
        ["restaurant"],
        ["restaurant"],
        [("amenity", "restaurant")],
        false
    ),
    cat!(
        3,
        "Fast-food",
        ["fastfood", "burger"],
        ["fastfood", "fast", "food", "burger"],
        [("amenity", "fast_food")],
        false
    ),
    cat!(
        4,
        "Café",
        ["cafe", "bar"],
        ["cafe", "coffee", "bar", "pub"],
        [("amenity", "cafe"), ("amenity", "bar")],
        false
    ),
    cat!(
        5,
        "Boucherie",
        ["boucherie"],
        ["butcher"],
        [("shop", "butcher")],
        false
    ),
    // Fuel and charging
    cat!(
        6,
        "Station-service",
        ["station", "essence", "carburant", "service", "gazole"],
        ["fuel", "petrol", "gas", "gasoline", "diesel", "station"],
        [("amenity", "fuel")],
        true
    ),
    cat!(
        7,
        "Borne de recharge",
        ["borne", "recharge", "electrique"],
        ["charging", "charger", "electric"],
        [("amenity", "charging_station")],
        true
    ),
    // Health
    cat!(
        8,
        "Pharmacie",
        ["pharmacie"],
        ["pharmacy", "chemist", "drugstore"],
        [("amenity", "pharmacy")],
        true
    ),
    cat!(
        9,
        "Hôpital",
        ["hopital", "urgences"],
        ["hospital", "emergency"],
        [("amenity", "hospital")],
        false
    ),
    cat!(
        10,
        "Médecin",
        ["medecin", "docteur"],
        ["doctor", "doctors"],
        [("amenity", "doctors")],
        false
    ),
    cat!(
        11,
        "Dentiste",
        ["dentiste"],
        ["dentist"],
        [("amenity", "dentist")],
        false
    ),
    cat!(
        12,
        "Clinique",
        ["clinique"],
        ["clinic"],
        [("amenity", "clinic")],
        false
    ),
    cat!(
        13,
        "Vétérinaire",
        ["veterinaire"],
        ["veterinary", "vet"],
        [("amenity", "veterinary")],
        false
    ),
    // Shops
    cat!(
        14,
        "Supermarché",
        ["supermarche", "courses"],
        ["supermarket", "grocery", "groceries"],
        [("shop", "supermarket")],
        false
    ),
    cat!(
        15,
        "Supérette",
        ["superette", "epicerie"],
        ["convenience", "minimarket"],
        [("shop", "convenience")],
        false
    ),
    cat!(
        16,
        "Centre commercial",
        ["commercial", "galerie"],
        ["mall", "shopping"],
        [("shop", "mall")],
        false
    ),
    cat!(
        17,
        "Bricolage",
        ["bricolage", "brico"],
        ["hardware", "diy"],
        [("shop", "doityourself")],
        false
    ),
    cat!(
        18,
        "Magasin de vêtements",
        ["vetements"],
        ["clothes", "clothing"],
        [("shop", "clothes")],
        false
    ),
    cat!(
        19,
        "Tabac",
        ["tabac"],
        ["tobacco", "tobacconist"],
        [("shop", "tobacco")],
        false
    ),
    cat!(
        20,
        "Librairie",
        ["librairie"],
        ["bookshop", "bookstore", "books"],
        [("shop", "books")],
        false
    ),
    cat!(
        21,
        "Garage",
        ["garage", "mecanicien"],
        ["garage", "mechanic", "repair"],
        [("shop", "car_repair")],
        false
    ),
    cat!(
        22,
        "Lavage auto",
        ["lavage"],
        ["carwash", "wash"],
        [("amenity", "car_wash")],
        false
    ),
    // Money
    cat!(
        23,
        "Distributeur de billets",
        ["distributeur", "billets", "atm"],
        ["atm", "cash"],
        [("amenity", "atm")],
        true
    ),
    cat!(
        24,
        "Banque",
        ["banque"],
        ["bank"],
        [("amenity", "bank")],
        false
    ),
    // Lodging
    cat!(
        25,
        "Hôtel",
        ["hotel"],
        ["hotel"],
        [("tourism", "hotel")],
        false
    ),
    cat!(
        26,
        "Camping",
        ["camping"],
        ["campsite", "campground", "camping"],
        [("tourism", "camp_site")],
        false
    ),
    cat!(
        27,
        "Auberge de jeunesse",
        ["auberge", "hostel"],
        ["hostel"],
        [("tourism", "hostel")],
        false
    ),
    cat!(
        28,
        "Chambre d'hôtes",
        ["chambre", "gite"],
        ["guesthouse"],
        [("tourism", "guest_house")],
        false
    ),
    // Parking and toilets
    cat!(
        29,
        "Parking",
        ["parking"],
        ["parking", "carpark"],
        [("amenity", "parking")],
        true
    ),
    cat!(
        30,
        "Toilettes",
        ["toilettes", "wc"],
        ["toilets", "toilet"],
        [("amenity", "toilets")],
        true
    ),
    // Public services
    cat!(
        31,
        "Mairie",
        ["mairie"],
        ["townhall", "town", "hall"],
        [("amenity", "townhall")],
        false
    ),
    cat!(
        32,
        "Poste",
        ["poste"],
        ["post"],
        [("amenity", "post_office")],
        false
    ),
    cat!(
        33,
        "Police",
        ["police", "gendarmerie"],
        ["police"],
        [("amenity", "police")],
        false
    ),
    cat!(
        34,
        "Pompiers",
        ["pompiers"],
        ["fire", "firefighters"],
        [("amenity", "fire_station")],
        false
    ),
    cat!(
        35,
        "École",
        ["ecole", "college", "lycee"],
        ["school"],
        [("amenity", "school")],
        false
    ),
    cat!(
        36,
        "Bibliothèque",
        ["bibliotheque", "mediatheque"],
        ["library"],
        [("amenity", "library")],
        false
    ),
    // Transport
    cat!(
        37,
        "Gare",
        ["gare", "train"],
        ["train", "railway"],
        [("railway", "station")],
        false
    ),
    cat!(
        38,
        "Arrêt de bus",
        ["arret", "bus"],
        ["bus", "stop"],
        [("highway", "bus_stop")],
        false
    ),
    cat!(
        39,
        "Aéroport",
        ["aeroport"],
        ["airport"],
        [("aeroway", "aerodrome")],
        false
    ),
    // Tourism and leisure
    cat!(
        40,
        "Musée",
        ["musee"],
        ["museum"],
        [("tourism", "museum")],
        false
    ),
    cat!(
        41,
        "Office de tourisme",
        ["tourisme", "information"],
        ["tourist", "tourism", "office", "information"],
        [("tourism", "information")],
        also("information", "office"),
        false
    ),
    cat!(
        42,
        "Parc",
        ["parc", "jardin"],
        ["park", "garden"],
        [("leisure", "park")],
        false
    ),
    cat!(
        43,
        "Cinéma",
        ["cinema"],
        ["cinema", "movies"],
        [("amenity", "cinema")],
        false
    ),
    cat!(
        44,
        "Piscine",
        ["piscine"],
        ["swimming", "pool"],
        [("leisure", "swimming_pool")],
        false
    ),
    cat!(
        45,
        "Lieu de culte",
        [
            "eglise",
            "culte",
            "mosquee",
            "synagogue",
            "temple",
            "chapelle"
        ],
        [
            "church",
            "worship",
            "mosque",
            "synagogue",
            "temple",
            "chapel"
        ],
        [("amenity", "place_of_worship")],
        false
    ),
];

/// The category with this id, if any.
pub fn category(id: u16) -> Option<&'static Category> {
    let i = usize::from(id).checked_sub(1)?;
    CATEGORIES.get(i)
}

/// True if `token` (in `tokenize` normal form) is a search word of any category.
pub fn is_category_word(token: &str) -> bool {
    CATEGORIES.iter().any(|c| c.words.contains(&token))
}

/// The one category that `query` names, in French or English ("pharmacie",
/// "gas station").
///
/// Every query word but stop words must be a word of the category. The last
/// word is still being typed: the first [`MIN_PREFIX`] letters or more of a
/// word are enough, but a category with the whole word goes before those
/// with only its start. `None` when no category or more than one is left.
pub fn category_of_query(query: &str) -> Option<u16> {
    let query = cut(query, MAX_QUERY_BYTES);
    let mut words: Vec<String> = Vec::new();
    tokenize(query, &mut words);
    let mut folded = String::new();
    fold_into(query, &mut folded);
    // As typed: `tokenize` may have expanded it as an abbreviation.
    let typed = last_word(&folded);
    if let Some(last) = words.last_mut() {
        last.clear();
        last.push_str(typed);
    }
    words.retain(|w| !is_stop_word(w));
    let (last, before) = words.split_last()?;
    // When the query ends with a stop word, no word is unfinished.
    let prefix = last == typed && last.len() >= MIN_PREFIX;

    let mut whole = Only::default();
    let mut started = Only::default();
    for c in CATEGORIES {
        let has = |w: &String| c.words.iter().chain(c.words_en).any(|x| x == w);
        if !before.iter().all(has) {
            continue;
        }
        if has(last) {
            whole.add(c.id);
        } else if prefix && (c.words.iter().chain(c.words_en)).any(|x| x.starts_with(last.as_str()))
        {
            started.add(c.id);
        }
    }
    if whole.count > 0 {
        whole.id()
    } else {
        started.id()
    }
}

/// Counts ids and keeps one.
#[derive(Default)]
struct Only {
    last: u16,
    count: usize,
}

impl Only {
    fn add(&mut self, id: u16) {
        self.last = id;
        self.count += 1;
    }

    /// The id, when there was exactly one.
    fn id(&self) -> Option<u16> {
        (self.count == 1).then_some(self.last)
    }
}

/// The map icon class of a category; `Other` for an unknown id.
pub fn category_class(id: u16) -> PoiClass {
    match id {
        1 => PoiClass::Bakery,
        2 | 3 => PoiClass::Restaurant,
        6 => PoiClass::Fuel,
        8 => PoiClass::Pharmacy,
        14 | 15 => PoiClass::Grocery,
        29 => PoiClass::Parking,
        _ => PoiClass::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn categories_well_formed() {
        let mut toks: Vec<String> = Vec::new();
        for (i, c) in CATEGORIES.iter().enumerate() {
            assert_eq!(usize::from(c.id), i + 1, "ids are 1..=N in order");
            assert_eq!(category(c.id).map(|x| x.id), Some(c.id));
            assert!(!c.label.is_empty() && !c.words.is_empty() && !c.osm.is_empty());
            for w in c.words {
                tokenize(w, &mut toks);
                assert_eq!(toks.len(), 1, "word {w} is one token");
                assert_eq!(toks[0], *w, "word {w} is in normal form");
            }
        }
        assert_eq!(category(0).map(|c| c.id), None);
        assert!(category(CATEGORIES.len() as u16 + 1).is_none());
        assert!(is_category_word("boulangerie"));
        assert!(is_category_word("essence"));
        assert!(!is_category_word("xyzzy"));
    }

    /// The phone app names every category in French and English: a new one
    /// also needs its two names in `strings.xml` and its ids in
    /// `android/app/src/main/kotlin/org/brumie/app/place/CategoryNames.kt`.
    #[test]
    fn category_count_is_the_apps() {
        assert_eq!(CATEGORIES.len(), 45);
    }

    #[test]
    fn unnamed_findable_exactly_for_the_spec_list() {
        let ids: Vec<u16> = CATEGORIES
            .iter()
            .filter(|c| c.findable_unnamed)
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, [6, 7, 8, 23, 29, 30]);
    }

    fn of(key: &str, value: &str) -> &'static Category {
        CATEGORIES
            .iter()
            .find(|c| c.osm.contains(&(key, value)))
            .unwrap()
    }

    #[test]
    fn place_of_worship_is_any_faith() {
        let c = of("amenity", "place_of_worship");
        assert_eq!(c.id, 45, "id kept");
        assert_eq!(c.label, "Lieu de culte");
        for w in [
            "eglise",
            "culte",
            "mosquee",
            "synagogue",
            "temple",
            "chapelle",
        ] {
            assert!(c.words.contains(&w), "{w}");
        }
    }

    #[test]
    fn tourist_office_needs_information_office() {
        let c = of("tourism", "information");
        assert_eq!(c.id, 41, "id kept");
        assert_eq!(c.also, Some(("information", "office")));
        let others: Vec<u16> = CATEGORIES
            .iter()
            .filter(|c| c.also.is_some())
            .map(|c| c.id)
            .collect();
        assert_eq!(others, [41], "only the tourist office needs a second tag");
    }

    #[test]
    fn osm_tags_are_unique() {
        let mut seen: Vec<(&str, &str)> = Vec::new();
        for c in CATEGORIES {
            for t in c.osm {
                assert!(!seen.contains(t), "tag {t:?} maps to two categories");
                seen.push(*t);
            }
        }
    }

    #[test]
    fn category_of_query_cases() {
        for (q, id) in [
            ("pharm", Some(8)),
            ("pharmacie", Some(8)),
            ("pharmacy", Some(8)),
            ("Pharmacie ", Some(8)),
            ("station service", Some(6)),
            ("station-serv", Some(6)),
            ("gas station", Some(6)),
            ("borne de recharge", Some(7)),
            ("medecin", Some(10)),
            ("Médecin", Some(10)),
            ("parc", Some(42)),
            // The whole word, though "parking" starts with it.
            ("park", Some(42)),
            // French words are not hidden by English ones.
            ("rest", Some(2)),
            ("parki", Some(29)),
            // Short, but whole words.
            ("wc", Some(30)),
            ("atm", Some(23)),
            // Too short to be the start of a word.
            ("ph", None),
            // Parc or parking.
            ("par", None),
            // Only the last word may be unfinished.
            ("stat service", None),
            // Words of two categories, a word of none.
            ("pharmacie de la gare", None),
            ("pharmacie lafayette", None),
            ("rue", None),
            // Nothing to go by: not every category.
            ("", None),
            (" -", None),
            ("de la", None),
        ] {
            assert_eq!(category_of_query(q), id, "{q:?}");
        }
        // Long queries end quickly.
        assert_eq!(category_of_query(&"é ".repeat(100_000)), None);
    }

    #[test]
    fn every_category_has_english_words() {
        let mut toks: Vec<String> = Vec::new();
        let mut owner: Vec<(&str, u16)> = Vec::new();
        for c in CATEGORIES {
            assert!(!c.words_en.is_empty(), "category {}", c.id);
            for w in c.words.iter().chain(c.words_en) {
                tokenize(w, &mut toks);
                assert_eq!(toks, [*w], "one token, in normal form");
                let other = owner.iter().find(|(o, id)| o == w && *id != c.id);
                assert!(other.is_none(), "{w} is in {} and {other:?}", c.id);
                owner.push((w, c.id));
            }
        }
    }

    #[test]
    fn classes_of_categories() {
        use PoiClass::*;
        for c in CATEGORIES {
            let class = match c.id {
                1 => Bakery,
                2 | 3 => Restaurant,
                6 => Fuel,
                8 => Pharmacy,
                14 | 15 => Grocery,
                29 => Parking,
                _ => Other,
            };
            assert_eq!(category_class(c.id), class, "{}", c.label);
        }
        assert_eq!(category_class(0), Other);
        assert_eq!(category_class(u16::MAX), Other);
    }
}
