// SPDX-License-Identifier: GPL-3.0-or-later
//! Offline search: text rules, the French category table, the search section
//! format, the query engine ([`search`]) and the places of one category near
//! a point ([`nearest_in_category`]).
//!
//! # Entry model
//!
//! Search entries come in four kinds: commune, street, locality and place
//! (an OSM point of interest). Each has a display name in its original
//! spelling, a detail (département or postcode), for places a street and house
//! number, a position and a set of tokens. A table maps map feature ids to
//! entries. The tokens of an
//! entry are its name tokens, plus (for streets and places) the tokens and
//! postcode of its commune, plus (for places) the words of its category.
//! Commune tokens and postcodes are context tokens: they match but score
//! below a name match.
//!
//! # Conventions later tasks rely on
//!
//! * The index writer, the query engine and the packer all normalize text
//!   with [`tokenize`], so they cannot drift apart.
//! * A query's last word is still being typed: match it as a prefix, using
//!   [`fold_into`] (no abbreviation expansion) as well as its expansion.
//! * Stop words are indexed but optional in a query.
//! * Category ids ([`Category::id`]) are stored in packs and never change.

mod category;
mod format;
mod fuzzy;
mod nearby;
mod query;
mod text;
#[cfg(feature = "write")]
mod write;

pub use category::{
    CATEGORIES, Category, category, category_class, category_of_query, is_category_word,
};
pub use format::{
    DictIter, Entry, EntryKind, HouseNumber, HouseNumbers, Postings, PostingsIter, SearchError,
    SearchIndex, format_house, parse_suffix,
};
pub use fuzzy::{MAX_WORD_CANDIDATES, Tier, distance, prefix_distance};
pub use nearby::{MAX_NEARBY, nearest_in_category};
pub use query::{
    MAX_POSTINGS_SCANNED, MAX_QUERY_BYTES, MAX_QUERY_WORDS, MAX_RESULTS, SearchResult,
    SearchScratch, search,
};
pub use text::{MAX_TOKEN_BYTES, expand, fold_into, is_stop_word, tokenize};
#[cfg(feature = "write")]
pub use write::{BuildEntry, IndexBuilder};
