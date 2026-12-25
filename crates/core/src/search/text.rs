// SPDX-License-Identifier: GPL-3.0-or-later
//! Text normalization shared by the packer and the query: accent folding,
//! splitting, abbreviation expansion and stop words.

use alloc::string::String;
use alloc::vec::Vec;

/// Longest token in bytes; longer tokens are cut at a char boundary.
pub const MAX_TOKEN_BYTES: usize = 48;

/// Abbreviations expanded in whole tokens, applied to queries and names alike.
const ABBREVIATIONS: &[(&str, &str)] = &[
    ("st", "saint"),
    ("ste", "sainte"),
    ("av", "avenue"),
    ("ave", "avenue"),
    ("bd", "boulevard"),
    ("bld", "boulevard"),
    ("bvd", "boulevard"),
    ("pl", "place"),
    ("r", "rue"),
    ("rte", "route"),
    ("ch", "chemin"),
    ("chem", "chemin"),
    ("che", "chemin"),
    ("imp", "impasse"),
    ("all", "allee"),
    ("fg", "faubourg"),
    ("fbg", "faubourg"),
    ("sq", "square"),
    ("crs", "cours"),
    ("qu", "quai"),
    ("qua", "quai"),
    ("res", "residence"),
    ("lot", "lotissement"),
    ("za", "zone"),
    ("zi", "zone"),
    ("mt", "mont"),
];

const STOP_WORDS: &[&str] = &[
    "l", "d", "de", "du", "des", "la", "le", "les", "a", "au", "aux", "et", "en", "sur",
];

/// Expansion of an abbreviation token (already folded), if it is one.
pub fn expand(token: &str) -> Option<&'static str> {
    ABBREVIATIONS
        .iter()
        .find(|(k, _)| *k == token)
        .map(|(_, v)| *v)
}

/// True for the optional-in-a-query stop words.
pub fn is_stop_word(token: &str) -> bool {
    STOP_WORDS.contains(&token)
}

/// Append the accent-folded form of one (already lowercase) char.
fn push_folded(c: char, out: &mut String) {
    let s: &str = match c {
        // Combining marks (decomposed accents) are dropped.
        '\u{0300}'..='\u{036f}' => "",
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
        'æ' => "ae",
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => "c",
        'ď' | 'đ' | 'ð' => "d",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => "g",
        'ĥ' | 'ħ' => "h",
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => "i",
        'ĳ' => "ij",
        'ĵ' => "j",
        'ķ' => "k",
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => "l",
        'ñ' | 'ń' | 'ņ' | 'ň' | 'ŉ' => "n",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => "o",
        'œ' => "oe",
        'ŕ' | 'ŗ' | 'ř' => "r",
        'ś' | 'ŝ' | 'ş' | 'š' | 'ſ' => "s",
        'ß' => "ss",
        'ţ' | 'ť' | 'ŧ' => "t",
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u",
        'ŵ' => "w",
        'ý' | 'ÿ' | 'ŷ' => "y",
        'ź' | 'ż' | 'ž' => "z",
        _ => {
            out.push(c);
            return;
        }
    };
    out.push_str(s);
}

/// Lowercase and accent-fold `s` into `out` (cleared first). No splitting and
/// no abbreviation expansion: used for the word still being typed.
pub fn fold_into(s: &str, out: &mut String) {
    out.clear();
    for c in s.chars() {
        for l in c.to_lowercase() {
            push_folded(l, out);
        }
    }
}

/// Cut `s` to at most `max` bytes at a char boundary.
fn truncate_boundary(s: &mut String, max: usize) {
    if s.len() > max {
        let mut end = max;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
    }
}

fn flush(cur: &mut String, out: &mut Vec<String>) {
    if cur.is_empty() {
        return;
    }
    truncate_boundary(cur, MAX_TOKEN_BYTES);
    let tok = match expand(cur) {
        Some(full) => String::from(full),
        None => core::mem::take(cur),
    };
    cur.clear();
    out.push(tok);
}

/// Normalize `s` into tokens: fold and lowercase, split on anything that is
/// not a letter or digit, expand abbreviations. `out` is cleared first.
pub fn tokenize(s: &str, out: &mut Vec<String>) {
    out.clear();
    let mut cur = String::new();
    for c in s.chars() {
        for l in c.to_lowercase() {
            let before = cur.len();
            push_folded(l, &mut cur);
            // A char that folds to a non-alphanumeric one ends the token.
            if cur[before..].chars().any(|f| !f.is_alphanumeric()) {
                cur.truncate(before);
                flush(&mut cur, out);
            }
        }
        if cur.len() > MAX_TOKEN_BYTES * 4 {
            // Bound memory on hostile input; the token is cut at flush anyway.
            truncate_boundary(&mut cur, MAX_TOKEN_BYTES);
        }
    }
    flush(&mut cur, out);
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn toks(s: &str) -> Vec<String> {
        let mut v = Vec::new();
        tokenize(s, &mut v);
        v
    }

    #[test]
    fn folds_french() {
        assert_eq!(
            toks("L'Église-Saint-Pierre"),
            vec!["l", "eglise", "saint", "pierre"]
        );
        assert_eq!(toks("Cœur ÆBß"), vec!["coeur", "aebss"]);
        assert_eq!(toks("ÇA  va,  12bis"), vec!["ca", "va", "12bis"]);
    }

    #[test]
    fn expands_abbreviations() {
        assert_eq!(toks("Av. St-Jean"), vec!["avenue", "saint", "jean"]);
        assert_eq!(toks("bd"), vec!["boulevard"]);
        assert_eq!(
            toks("12 r de la Paix"),
            vec!["12", "rue", "de", "la", "paix"]
        );
        assert_eq!(toks("12r"), vec!["12r"]);
        assert_eq!(expand("avenue"), None);
    }

    #[test]
    fn stop_words() {
        assert!(is_stop_word("de"));
        assert!(!is_stop_word("gare"));
    }

    #[test]
    fn long_token_truncated() {
        let word: String = core::iter::repeat('é').take(100).collect();
        let t = toks(&word);
        assert_eq!(t.len(), 1);
        assert!(t[0].len() <= MAX_TOKEN_BYTES);
        // Multibyte char at the cut: 'œ' folds to "oe", use a char that stays 2 bytes.
        let word: String = core::iter::once('a')
            .chain(core::iter::repeat('ж').take(100))
            .collect();
        let t = toks(&word);
        assert_eq!(t.len(), 1);
        assert!(t[0].len() <= MAX_TOKEN_BYTES);
        assert!(t[0].starts_with('a'));
    }

    #[test]
    fn fold_into_keeps_everything_but_case_and_accents() {
        let mut s = String::from("old");
        fold_into("Av. Étoile", &mut s);
        assert_eq!(s, "av. etoile");
    }
}
