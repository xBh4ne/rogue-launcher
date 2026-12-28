// SPDX-License-Identifier: GPL-3.0-or-later

//! Title normalisation, progressive search variants and match scoring.
//!
//! Cover providers are fuzzy: a query can return sequels, DLC packs, remasters
//! and unrelated games. These helpers keep the queries tolerant of formatting
//! while rejecting results that are not the same game.

use std::collections::HashSet;

/// Score at which a provider result is considered the same game.
pub const MATCH_THRESHOLD: f64 = 0.82;

/// Folds the Latin accents commonly found in game titles to ASCII.
fn fold_char(ch: char) -> &'static str {
    match ch {
        'à' | 'á' | 'â' | 'ä' | 'ã' | 'å' | 'ā' => "a",
        'ç' | 'ć' | 'č' => "c",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ę' => "e",
        'ì' | 'í' | 'î' | 'ï' | 'ī' => "i",
        'ñ' | 'ń' | 'ň' => "n",
        'ò' | 'ó' | 'ô' | 'ö' | 'õ' | 'ø' | 'ō' => "o",
        'ù' | 'ú' | 'û' | 'ü' | 'ū' => "u",
        'ý' | 'ÿ' => "y",
        'ß' => "ss",
        'æ' => "ae",
        'œ' => "oe",
        _ => "",
    }
}

/// Lowercases, folds accents and turns punctuation into single spaces.
pub fn normalize(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut pending_space = false;
    for raw in value.chars() {
        // Trademark and copyright symbols carry no meaning for matching.
        if matches!(raw, '®' | '™' | '©' | '℠') {
            continue;
        }
        for ch in raw.to_lowercase() {
            let folded = fold_char(ch);
            if folded.is_empty() && !ch.is_alphanumeric() {
                pending_space = !out.is_empty();
                continue;
            }
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            if folded.is_empty() {
                out.push(ch);
            } else {
                out.push_str(folded);
            }
            pending_space = false;
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Joins runs of single letters (`r e p o` -> `repo`, `g t a` -> `gta`).
fn compact_acronyms(tokens: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(tokens.len());
    let mut run = String::new();
    for token in tokens {
        if token.chars().count() == 1 {
            run.push_str(&token);
            continue;
        }
        if run.chars().count() >= 2 {
            out.push(std::mem::take(&mut run));
        } else if !run.is_empty() {
            // A lone "s" is the remains of a possessive ("Assassin's").
            if run != "s" {
                out.push(std::mem::take(&mut run));
            } else {
                run.clear();
            }
        }
        out.push(token);
    }
    if !run.is_empty() && run != "s" {
        out.push(run);
    }
    out
}

fn roman_to_number(token: &str) -> Option<&'static str> {
    match token {
        "i" => Some("1"),
        "ii" => Some("2"),
        "iii" => Some("3"),
        "iv" => Some("4"),
        "v" => Some("5"),
        "vi" => Some("6"),
        "vii" => Some("7"),
        "viii" => Some("8"),
        "ix" => Some("9"),
        "x" => Some("10"),
        "xi" => Some("11"),
        "xii" => Some("12"),
        "xiii" => Some("13"),
        "xiv" => Some("14"),
        "xv" => Some("15"),
        "xvi" => Some("16"),
        "xvii" => Some("17"),
        "xviii" => Some("18"),
        "xix" => Some("19"),
        "xx" => Some("20"),
        _ => None,
    }
}

/// Turns a title into matching tokens, normalising Roman numerals.
pub fn title_tokens(value: &str) -> Vec<String> {
    let lowered = normalize(value);
    let mut tokens: Vec<String> = lowered
        .split_whitespace()
        .map(|token| roman_to_number(token).unwrap_or(token).to_string())
        .collect();
    tokens = compact_acronyms(tokens);
    // Leading articles are noise in game titles ("The Finals" vs "Finals").
    while matches!(tokens.first().map(String::as_str), Some("the" | "a" | "an")) {
        tokens.remove(0);
    }
    tokens
}

/// Words used by special editions. They are ignored when comparing the core
/// title so "Game - Complete Edition" can still match "Game".
fn is_edition_word(token: &str) -> bool {
    matches!(
        token,
        "edition"
            | "editions"
            | "complete"
            | "definitive"
            | "deluxe"
            | "ultimate"
            | "gold"
            | "enhanced"
            | "remastered"
            | "remaster"
            | "remake"
            | "goty"
            | "anniversary"
            | "collector"
            | "collectors"
            | "collector's"
            | "legendary"
            | "premium"
            | "standard"
            | "special"
            | "digital"
            | "bundle"
            | "pack"
            | "expansion"
            | "dlc"
            | "season"
            | "pass"
            | "content"
            | "update"
            | "year"
            | "game"
            | "of"
            | "the"
    )
}

/// Edit distance limited to 1. Used to tolerate plurals, possessives and
/// single-character typos (`Assassin` / `Assassins`).
fn token_matches(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    if !a.is_ascii() || !b.is_ascii() {
        return false;
    }
    if a.len().abs_diff(b.len()) > 1 || a.len() < 5 || b.len() < 5 {
        return false;
    }
    let mut edits = 0usize;
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    let mut i = 0usize;
    let mut j = 0usize;
    while i < short.len() && j < long.len() {
        if short.as_bytes()[i] == long.as_bytes()[j] {
            i += 1;
            j += 1;
            continue;
        }
        edits += 1;
        if edits > 1 {
            return false;
        }
        if short.len() == long.len() {
            i += 1;
            j += 1;
        } else {
            j += 1;
        }
    }
    true
}

/// Expands a small set of unambiguous franchise acronyms.
fn expand_abbreviation(value: &str) -> Option<String> {
    let (first, rest) = value.trim().split_once(' ')?;
    let expansion = match first.to_ascii_uppercase().as_str() {
        "GTA" => "Grand Theft Auto",
        "RDR" => "Red Dead Redemption",
        "COD" => "Call of Duty",
        "NFS" => "Need for Speed",
        "TLOU" => "The Last of Us",
        "TES" => "The Elder Scrolls",
        "GOW" => "God of War",
        _ => return None,
    };
    Some(format!("{expansion} {rest}"))
}

/// Similarity between a requested title and a provider result (0..1).
///
/// Exact titles score 1.0. The score combines how much of the provider title
/// is covered and how much of the requested title is present, so a result with
/// a large unrelated subtitle is rejected instead of being chosen just because
/// the first words match.
pub fn match_score(requested: &str, candidate: &str) -> f64 {
    let direct = score_titles(requested, candidate);
    if direct >= MATCH_THRESHOLD {
        return direct;
    }
    expand_abbreviation(requested)
        .map(|expanded| score_titles(&expanded, candidate))
        .map(|expanded| direct.max(expanded))
        .unwrap_or(direct)
}

fn score_titles(requested: &str, candidate: &str) -> f64 {
    let query = title_tokens(requested);
    let found = title_tokens(candidate);
    if query == found {
        return 1.0;
    }
    if query.is_empty() || found.is_empty() {
        return 0.0;
    }
    let query_core: Vec<&String> = query.iter().filter(|t| !is_edition_word(t)).collect();
    let found_core: Vec<&String> = found.iter().filter(|t| !is_edition_word(t)).collect();
    let (query_core, found_core) = if query_core.is_empty() || found_core.is_empty() {
        (
            query.iter().collect::<Vec<_>>(),
            found.iter().collect::<Vec<_>>(),
        )
    } else {
        (query_core, found_core)
    };

    let mut used = HashSet::new();
    let mut matched = 0usize;
    let mut fuzzy = 0usize;
    for token in &query_core {
        if let Some((index, candidate)) = found_core
            .iter()
            .enumerate()
            .find(|(index, candidate)| !used.contains(index) && token_matches(token, candidate))
        {
            used.insert(index);
            matched += 1;
            if token.as_str() != candidate.as_str() {
                fuzzy += 1;
            }
        }
    }
    if matched == 0 {
        return 0.0;
    }
    let coverage = matched as f64 / found_core.len() as f64;
    let precision = matched as f64 / query_core.len() as f64;
    let mut score = 0.75 * coverage + 0.25 * precision;

    // Same words in a different order are a different title:
    // "Doom Eternal" vs "Eternal Doom".
    if query_core.len() == found_core.len()
        && query_core != found_core
        && query_core
            .iter()
            .all(|token| found_core.iter().any(|candidate| candidate == token))
    {
        score *= 0.6;
    }

    // Prefer exact spellings over plural/typo tolerance ("Blackwood" must win
    // over "Blackwoods").
    score *= 1.0 - (0.03 * fuzzy as f64).min(0.12);

    // A trailing sequel number in the result but not in the query is a strong
    // signal for a different game ("Rocket League" vs "Rocket League 2").
    // Numbers embedded in the title (Assassin's Creed IV) are not penalised.
    let query_numbers: HashSet<&String> = query_core
        .iter()
        .filter(|t| t.chars().all(|c| c.is_ascii_digit()))
        .copied()
        .collect();
    let trailing_extra_number = found_core
        .last()
        .is_some_and(|t| t.chars().all(|c| c.is_ascii_digit()) && !query_numbers.contains(*t));
    if trailing_extra_number && query_numbers.is_empty() {
        score *= 0.8;
    }

    score.clamp(0.0, 1.0)
}

/// Ordered, de-duplicated queries to try for a title.
///
/// The first entry is always the exact user visible title. Later entries get
/// progressively more tolerant, but never lose so much context that they could
/// match an unrelated game. Providers still validate every result with
/// [`match_score`].
pub fn search_variants(title: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push = |value: String| {
        let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
        let key = value.to_lowercase();
        if value.len() >= 2 && !seen.contains(&key) {
            seen.insert(key);
            out.push(value);
        }
    };

    let cleaned = title
        .replace(['®', '™', '©', '℠'], "")
        .replace(['’', '‘', '`', '´'], "'")
        .replace(['“', '”'], "\"");
    push(cleaned.trim().to_string());

    // Drop a trailing parenthesised release year: "Doom (2016)".
    let without_year = cleaned
        .trim_end_matches(')')
        .rsplit_once('(')
        .filter(|(_, inside)| inside.len() == 4 && inside.chars().all(|c| c.is_ascii_digit()))
        .map(|(rest, _)| rest.trim().to_string())
        .unwrap_or_else(|| cleaned.trim().to_string());
    push(without_year.clone());

    // A punctuation-normalised version helps providers whose search is literal.
    let normal = normalize(&cleaned);
    if !normal.is_empty() {
        push(normal.clone());
    }

    // Remove a subtitle after a colon or a spaced dash.
    let core = without_year
        .split_once(':')
        .map(|(head, _)| head)
        .or_else(|| without_year.split_once(" - ").map(|(head, _)| head))
        .map(str::trim)
        .filter(|head| head.len() >= 3)
        .unwrap_or(&without_year)
        .to_string();
    if core != without_year {
        push(core.clone());
    }

    // Remove trailing edition words: "Game - Complete Edition" -> "Game".
    let mut edition_trimmed = core.as_str();
    while let Some((head, last)) = edition_trimmed.rsplit_once(' ') {
        if is_edition_word(&last.to_lowercase()) {
            edition_trimmed = head.trim_end_matches(['-', ':']).trim();
        } else {
            break;
        }
    }
    if edition_trimmed.len() >= 3 && edition_trimmed != core {
        push(edition_trimmed.to_string());
    }

    // Drop a leading article.
    let without_article = |value: &str| -> Option<String> {
        let (first, rest) = value.split_once(' ')?;
        matches!(first.to_lowercase().as_str(), "the" | "a" | "an")
            .then(|| rest.trim().to_string())
            .filter(|rest| rest.len() >= 2)
    };
    for value in [&cleaned, &without_year, &core, edition_trimmed] {
        if let Some(stripped) = without_article(value) {
            push(stripped);
        }
    }

    // Roman <-> Arabic variants for numbered sequels.
    for value in [&cleaned, &without_year, &core] {
        let tokens = normalize(value);
        let mut changed = Vec::new();
        for token in tokens.split_whitespace() {
            if let Some(number) = roman_to_number(token) {
                changed.push(number.to_string());
            } else if let Ok(number) = token.parse::<u32>() {
                let roman = match number {
                    1 => "I",
                    2 => "II",
                    3 => "III",
                    4 => "IV",
                    5 => "V",
                    6 => "VI",
                    7 => "VII",
                    8 => "VIII",
                    9 => "IX",
                    10 => "X",
                    _ => token,
                };
                changed.push(roman.to_string());
            } else {
                changed.push(token.to_string());
            }
        }
        if !changed.is_empty() {
            push(changed.join(" "));
        }
    }

    // Remove a possessive franchise prefix: "Tom Clancy's Rainbow Six Siege"
    // -> "Rainbow Six Siege", "Sid Meier's Civilization VI" -> "Civilization
    // VI". A prefix that is the whole title ("Assassin's Creed") is preserved.
    for value in [&cleaned, &without_year, &core] {
        let words: Vec<&str> = value.split_whitespace().collect();
        for (index, word) in words.iter().take(3).enumerate() {
            let lower = word.to_lowercase();
            if lower.ends_with("'s") || lower.ends_with("’s") {
                let rest = words[index + 1..].join(" ");
                let rest_words = rest.split_whitespace().count();
                if (index == 0 && rest_words >= 2) || (index > 0 && rest_words >= 1) {
                    push(rest);
                }
                break;
            }
        }
    }

    // Conservative abbreviation expansion. Only common, unambiguous acronyms
    // are expanded, and only after all literal variants failed.
    if let Some(expanded) = expand_abbreviation(&cleaned) {
        push(expanded);
    }

    // Keep the query list short: every extra query costs a request.
    out.truncate(8);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_titles_score_one() {
        assert_eq!(match_score("Elden Ring", "Elden Ring"), 1.0);
        assert_eq!(match_score("THE FINALS", "The Finals"), 1.0);
        assert_eq!(match_score("Rocket League®", "Rocket League"), 1.0);
        assert_eq!(match_score("R.E.P.O.", "R.E.P.O."), 1.0);
    }

    #[test]
    fn subtitles_and_editions_are_tolerated() {
        assert!(
            match_score(
                "Assassin's Creed Black Flag",
                "Assassin's Creed IV: Black Flag"
            ) >= 0.82
        );
        assert!(
            match_score(
                "Grand Theft Auto IV - The Complete Edition",
                "Grand Theft Auto IV"
            ) >= 0.82
        );
        assert!(
            match_score(
                "Assassins's Creed Black Flag Resynced",
                "Assassin's Creed Black Flag Resynced"
            ) >= 0.82
        );
        assert!(
            match_score(
                "The Legend Of Zelda: Ocarina of Time",
                "The Legend of Zelda: Ocarina of Time"
            ) >= 0.82
        );
        assert!(match_score("Doom (2016)", "Doom") >= 0.82);
    }

    #[test]
    fn different_games_are_rejected() {
        assert!(match_score("Rocket League", "Rocket League 2") < 0.82);
        assert!(match_score("Assassin's Creed", "Assassin's Creed Odyssey") < 0.82);
        assert!(match_score("The Finals", "Final Fantasy IV") < 0.82);
        assert!(match_score("How to Fish", "Fishing Fishing") < 0.82);
        assert!(match_score("Cyberpunk 2077", "Cyberpunk 2077: Phantom Liberty") < 0.82);
        assert!(match_score("Memetic Box", "Pato Box") < 0.82);
        assert!(match_score("DOOM Eternal", "Eternal Doom") < 0.82);
    }

    #[test]
    fn franchise_prefix_variant_recovers_base_title() {
        let variants = search_variants("Tom Clancy's Rainbow Six Siege");
        assert!(
            variants
                .iter()
                .any(|variant| variant == "Rainbow Six Siege"),
            "{variants:?}"
        );
        assert!(
            search_variants("Sid Meier's Civilization VI")
                .iter()
                .any(|variant| variant == "Civilization VI")
        );
        assert!(
            search_variants("GTA V")
                .iter()
                .any(|variant| variant == "Grand Theft Auto V")
        );
        assert!(match_score("GTA V", "Grand Theft Auto V") >= 0.82);
        assert!(match_score("Tom Clancy's Rainbow Six Siege", "Rainbow Six Siege") >= 0.82);
    }

    #[test]
    fn variants_progress_from_exact_to_normalized() {
        let variants = search_variants("Rocket League®");
        assert_eq!(variants.first().unwrap(), "Rocket League");

        let variants = search_variants("Grand Theft Auto IV - The Complete Edition");
        assert!(variants.iter().any(|v| v == "Grand Theft Auto IV"));
        assert!(
            variants
                .iter()
                .any(|v| v == "Grand Theft Auto IV - The Complete Edition")
        );

        let variants = search_variants("THE FINALS");
        assert!(variants.iter().any(|v| v == "FINALS"));

        let variants = search_variants("Resident Evil 4");
        assert!(variants.iter().any(|v| v.contains("IV")));
    }
}
