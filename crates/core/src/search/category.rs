// SPDX-License-Identifier: GPL-3.0-or-later
//! French category table: OSM tags to a label and search words.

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
    ($id:expr, $label:expr, [$($w:expr),+], [$(($k:expr, $v:expr)),+], $unnamed:expr) => {
        Category {
            id: $id,
            label: $label,
            words: &[$($w),+],
            osm: &[$(($k, $v)),+],
            also: None,
            findable_unnamed: $unnamed,
        }
    };
    ($id:expr, $label:expr, [$($w:expr),+], [$(($k:expr, $v:expr)),+], also ($ak:expr, $av:expr), $unnamed:expr) => {
        Category {
            id: $id,
            label: $label,
            words: &[$($w),+],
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
        [("shop", "bakery")],
        false
    ),
    cat!(
        2,
        "Restaurant",
        ["restaurant"],
        [("amenity", "restaurant")],
        false
    ),
    cat!(
        3,
        "Fast-food",
        ["fastfood", "burger"],
        [("amenity", "fast_food")],
        false
    ),
    cat!(
        4,
        "Café",
        ["cafe", "bar"],
        [("amenity", "cafe"), ("amenity", "bar")],
        false
    ),
    cat!(5, "Boucherie", ["boucherie"], [("shop", "butcher")], false),
    // Fuel and charging
    cat!(
        6,
        "Station-service",
        ["station", "essence", "carburant", "service", "gazole"],
        [("amenity", "fuel")],
        true
    ),
    cat!(
        7,
        "Borne de recharge",
        ["borne", "recharge", "electrique"],
        [("amenity", "charging_station")],
        true
    ),
    // Health
    cat!(
        8,
        "Pharmacie",
        ["pharmacie"],
        [("amenity", "pharmacy")],
        true
    ),
    cat!(
        9,
        "Hôpital",
        ["hopital", "urgences"],
        [("amenity", "hospital")],
        false
    ),
    cat!(
        10,
        "Médecin",
        ["medecin", "docteur"],
        [("amenity", "doctors")],
        false
    ),
    cat!(
        11,
        "Dentiste",
        ["dentiste"],
        [("amenity", "dentist")],
        false
    ),
    cat!(12, "Clinique", ["clinique"], [("amenity", "clinic")], false),
    cat!(
        13,
        "Vétérinaire",
        ["veterinaire"],
        [("amenity", "veterinary")],
        false
    ),
    // Shops
    cat!(
        14,
        "Supermarché",
        ["supermarche", "courses"],
        [("shop", "supermarket")],
        false
    ),
    cat!(
        15,
        "Supérette",
        ["superette", "epicerie"],
        [("shop", "convenience")],
        false
    ),
    cat!(
        16,
        "Centre commercial",
        ["commercial", "galerie"],
        [("shop", "mall")],
        false
    ),
    cat!(
        17,
        "Bricolage",
        ["bricolage", "brico"],
        [("shop", "doityourself")],
        false
    ),
    cat!(
        18,
        "Magasin de vêtements",
        ["vetements"],
        [("shop", "clothes")],
        false
    ),
    cat!(19, "Tabac", ["tabac"], [("shop", "tobacco")], false),
    cat!(20, "Librairie", ["librairie"], [("shop", "books")], false),
    cat!(
        21,
        "Garage",
        ["garage", "mecanicien"],
        [("shop", "car_repair")],
        false
    ),
    cat!(
        22,
        "Lavage auto",
        ["lavage"],
        [("amenity", "car_wash")],
        false
    ),
    // Money
    cat!(
        23,
        "Distributeur de billets",
        ["distributeur", "billets", "atm"],
        [("amenity", "atm")],
        true
    ),
    cat!(24, "Banque", ["banque"], [("amenity", "bank")], false),
    // Lodging
    cat!(25, "Hôtel", ["hotel"], [("tourism", "hotel")], false),
    cat!(
        26,
        "Camping",
        ["camping"],
        [("tourism", "camp_site")],
        false
    ),
    cat!(
        27,
        "Auberge de jeunesse",
        ["auberge", "hostel"],
        [("tourism", "hostel")],
        false
    ),
    cat!(
        28,
        "Chambre d'hôtes",
        ["chambre", "gite"],
        [("tourism", "guest_house")],
        false
    ),
    // Parking and toilets
    cat!(29, "Parking", ["parking"], [("amenity", "parking")], true),
    cat!(
        30,
        "Toilettes",
        ["toilettes", "wc"],
        [("amenity", "toilets")],
        true
    ),
    // Public services
    cat!(31, "Mairie", ["mairie"], [("amenity", "townhall")], false),
    cat!(32, "Poste", ["poste"], [("amenity", "post_office")], false),
    cat!(
        33,
        "Police",
        ["police", "gendarmerie"],
        [("amenity", "police")],
        false
    ),
    cat!(
        34,
        "Pompiers",
        ["pompiers"],
        [("amenity", "fire_station")],
        false
    ),
    cat!(
        35,
        "École",
        ["ecole", "college", "lycee"],
        [("amenity", "school")],
        false
    ),
    cat!(
        36,
        "Bibliothèque",
        ["bibliotheque", "mediatheque"],
        [("amenity", "library")],
        false
    ),
    // Transport
    cat!(
        37,
        "Gare",
        ["gare", "train"],
        [("railway", "station")],
        false
    ),
    cat!(
        38,
        "Arrêt de bus",
        ["arret", "bus"],
        [("highway", "bus_stop")],
        false
    ),
    cat!(
        39,
        "Aéroport",
        ["aeroport"],
        [("aeroway", "aerodrome")],
        false
    ),
    // Tourism and leisure
    cat!(40, "Musée", ["musee"], [("tourism", "museum")], false),
    cat!(
        41,
        "Office de tourisme",
        ["tourisme", "information"],
        [("tourism", "information")],
        also("information", "office"),
        false
    ),
    cat!(42, "Parc", ["parc", "jardin"], [("leisure", "park")], false),
    cat!(43, "Cinéma", ["cinema"], [("amenity", "cinema")], false),
    cat!(
        44,
        "Piscine",
        ["piscine"],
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::tokenize;
    use alloc::string::String;
    use alloc::vec::Vec;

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
}
