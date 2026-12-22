// Adapted from Voxtype (MIT), copyright 2025 Peter Jackson.
// Original license: ../docs/licenses/voxtype.txt.

use regex::Regex;
use std::sync::OnceLock;

const MAX_REPARANDUM_TOKENS: usize = 8;

const MAX_ANCHOR_TOKENS: usize = 4;

const MIN_SINGLE_ANCHOR_LEN: usize = 4;

const MAX_PASSES: usize = 12;

const FUNCTION_WORDS: &[&str] = &[
    "that", "this", "these", "those", "they", "them", "their", "there", "then", "than", "with",
    "what", "when", "which", "while", "would", "could", "should", "have", "has", "had", "been",
    "were", "was", "will", "your", "yours", "ours", "from", "into", "just", "also", "only", "some",
    "such", "here", "does", "did", "not", "and", "but", "for", "the", "you", "our", "its",
];

const JOINING_WORDS: &[&str] = &[
    "about", "after", "all", "an", "any", "as", "at", "because", "before", "by", "he", "if", "in",
    "it", "of", "on", "or", "she", "so", "to", "we",
];

pub(crate) fn function_word(word: &str) -> bool {
    FUNCTION_WORDS.contains(&word) || JOINING_WORDS.contains(&word)
}

const LEGITIMATE_DOUBLES: &[&str] = &[
    "had", "that", "very", "no", "yes", "ha", "so", "bye", "knock", "win",
];

pub(crate) fn legitimate_double(word: &str) -> bool {
    LEGITIMATE_DOUBLES.contains(&word)
        || crate::itn::number_words().contains(word)
        || word.chars().all(char::is_numeric)
}

const EDITING_PHRASES: &[&str] = &[
    "scratch that",
    "i am sorry",
    "i'm sorry",
    "strike that",
    "i meant to say",
    "or rather",
    "i mean",
];

const KEPT_CONNECTIVES: &[&str] = &["so", "and", "but", "because", "or", "then"];

fn word_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"[\p{Alphabetic}\p{Nd}][\p{Alphabetic}\p{Nd}'\u{2019}_-]*")
            .expect("BUG: word regex is a compile-time constant and must be valid")
    })
}

#[derive(Debug, Clone)]
struct Tok {
    start: usize,
    end: usize,
    lower: String,
    stem: String,
}

fn stem_of(lower: &str) -> String {
    if lower.len() >= 4
        && let Some(rest) = lower.strip_suffix('s')
        && rest.len() >= 3
        && !rest.ends_with('s')
    {
        return rest.to_string();
    }
    lower.to_string()
}

fn tokenize(text: &str) -> Vec<Tok> {
    word_re()
        .find_iter(text)
        .map(|m| {
            let lower = m.as_str().to_lowercase();
            Tok {
                start: m.start(),
                end: m.end(),
                stem: stem_of(&lower),
                lower,
            }
        })
        .collect()
}

fn gap_is_sentence_boundary(text: &str, a: &Tok, b: &Tok) -> bool {
    text[a.end..b.start].contains(['.', '?', '!'])
}

fn gap_is_clause_break(text: &str, a: &Tok, b: &Tok) -> bool {
    text[a.end..b.start].contains(['.', '?', '!', ',', ';', ':'])
}

fn recase_like(anchor: &str, repair: &str) -> Option<String> {
    let anchor_lower = anchor.chars().next()?.is_lowercase();
    let mut chars = repair.chars();
    let first = chars.next()?;
    if anchor_lower && first.is_uppercase() {
        if repair.chars().skip(1).any(|c| c.is_uppercase()) {
            return None;
        }
        let mut out = first.to_lowercase().to_string();
        out.push_str(chars.as_str());
        return Some(out);
    }
    None
}

fn find_restart(text: &str, toks: &[Tok]) -> Option<(usize, usize, Option<String>)> {
    for i in 0..toks.len().saturating_sub(1) {
        if !gap_is_sentence_boundary(text, &toks[i], &toks[i + 1]) {
            continue;
        }
        let repair_start = i + 1;
        let max_anchor = MAX_ANCHOR_TOKENS.min(toks.len() - repair_start).min(i + 1);

        for len in (1..=max_anchor).rev() {
            let has_content = (0..len).any(|k| {
                let t = &toks[repair_start + k];
                t.stem.len() >= MIN_SINGLE_ANCHOR_LEN && !FUNCTION_WORDS.contains(&t.stem.as_str())
            });
            if !has_content {
                continue;
            }
            let highest_j = (i + 1).saturating_sub(len);
            let lowest_j = (i + 2).saturating_sub(MAX_REPARANDUM_TOKENS.min(i + 2));
            for j in (lowest_j..=highest_j).rev() {
                let matches = (0..len).all(|k| toks[j + k].stem == toks[repair_start + k].stem);
                if !matches {
                    continue;
                }
                if j > 0 && !gap_is_sentence_boundary(text, &toks[j - 1], &toks[j]) {
                    continue;
                }
                if len == 1 && repair_start - j > 2 {
                    continue;
                }
                let fragment = toks[j + len..=i]
                    .iter()
                    .all(|t| t.stem.len() <= 2 || FUNCTION_WORDS.contains(&t.stem.as_str()));
                if !fragment {
                    continue;
                }
                let crosses =
                    (j..i).any(|k| gap_is_sentence_boundary(text, &toks[k], &toks[k + 1]));
                if crosses {
                    continue;
                }
                let recased = recase_like(&text[toks[j].start..toks[j].end], {
                    &text[toks[repair_start].start..toks[repair_start].end]
                });
                return Some((toks[j].start, toks[repair_start].start, recased));
            }
        }
    }
    None
}

fn find_editing_phrase(text: &str, toks: &[Tok]) -> Option<(usize, usize)> {
    for phrase in EDITING_PHRASES {
        let words: Vec<&str> = phrase.split(' ').collect();
        for start in 0..toks.len() {
            if start + words.len() > toks.len() {
                break;
            }
            if !(0..words.len()).all(|k| toks[start + k].lower == words[k]) {
                continue;
            }
            if start == 0 {
                continue;
            }
            let end_tok = start + words.len() - 1;
            let after = &text[toks[end_tok].end..];
            let opens = if gap_is_sentence_boundary(text, &toks[start - 1], &toks[start]) {
                after.starts_with([',', ':', '.', '!', '?'])
            } else {
                matches!(*phrase, "scratch that" | "strike that")
                    && gap_is_clause_break(text, &toks[start - 1], &toks[start])
                    && after.starts_with([',', ';'])
            };
            if !opens {
                continue;
            }
            let mut clause_start = start - 1;
            while clause_start > 0
                && !gap_is_clause_break(text, &toks[clause_start - 1], &toks[clause_start])
            {
                clause_start -= 1;
            }
            if KEPT_CONNECTIVES.contains(&toks[clause_start].lower.as_str())
                && clause_start + 1 < start
            {
                clause_start += 1;
            }
            if start - clause_start > MAX_REPARANDUM_TOKENS {
                continue;
            }
            if phrase.contains("sorry") {
                let mut repair_end = (end_tok + 2).min(toks.len());
                while repair_end < toks.len()
                    && !gap_is_sentence_boundary(text, &toks[repair_end - 1], &toks[repair_end])
                {
                    repair_end += 1;
                }
                let repair = &toks[(end_tok + 1).min(toks.len())..repair_end];
                let repeated = toks[clause_start..start].iter().any(|t| {
                    t.stem.len() >= MIN_SINGLE_ANCHOR_LEN
                        && !FUNCTION_WORDS.contains(&t.stem.as_str())
                        && repair.iter().any(|r| r.stem == t.stem)
                });
                if !repeated {
                    continue;
                }
            }
            let mut cut_to = toks[end_tok].end;
            let tail: &str = &text[cut_to..];
            let consumed: usize = tail
                .char_indices()
                .take_while(|(_, c)| c.is_whitespace() || matches!(c, ',' | ':' | ';'))
                .map(|(i, c)| i + c.len_utf8())
                .last()
                .unwrap_or(0);
            cut_to += consumed;
            let rest = &text[cut_to..];
            if rest.starts_with(['.', '!', '?']) {
                cut_to += 1;
                cut_to += text[cut_to..].len() - text[cut_to..].trim_start().len();
            }
            let mut from = toks[clause_start].start;
            if text[..from].trim().is_empty() {
                from = 0;
            }
            return Some((from, cut_to));
        }
    }
    None
}

fn collapse_adjacent(text: &str, toks: &[Tok]) -> Option<(usize, usize)> {
    for i in 0..toks.len().saturating_sub(1) {
        let a = &toks[i];
        let b = &toks[i + 1];
        if a.lower != b.lower || legitimate_double(&a.lower) {
            continue;
        }
        if text[a.end..b.start].chars().any(|c| !c.is_whitespace()) {
            continue;
        }
        return Some((a.start, b.start));
    }
    None
}

fn is_sentence_start(text: &str, at: usize) -> bool {
    let before = text[..at].trim_end();
    before.is_empty() || before.ends_with(['.', '!', '?'])
}

fn recapitalize_at(text: &mut String, at: usize) {
    if at > text.len() || !is_sentence_start(text, at) {
        return;
    }
    let rest = &text[at..];
    let word_end = rest.find(|c: char| c.is_whitespace()).unwrap_or(rest.len());
    let word = &rest[..word_end];
    if word.is_empty() || word.chars().any(|c| c.is_uppercase()) {
        return;
    }
    let Some(first) = word.chars().next() else {
        return;
    };
    if !first.is_lowercase() {
        return;
    }
    let upper: String = first.to_uppercase().collect();
    text.replace_range(at..at + first.len_utf8(), &upper);
}

pub fn collapse_restarts(text: &str) -> String {
    let mut out = text.to_string();

    for _ in 0..MAX_PASSES {
        let toks = tokenize(&out);
        if toks.len() < 2 {
            break;
        }

        if let Some((from, to)) = collapse_adjacent(&out, &toks) {
            out.replace_range(from..to, "");
            recapitalize_at(&mut out, from);
            continue;
        }
        if let Some((from, to, recased)) = find_restart(&out, &toks) {
            if let Some(word) = recased {
                let repair = toks
                    .iter()
                    .find(|t| t.start == to)
                    .expect("BUG: repair token start came from this token list");
                out.replace_range(repair.start..repair.end, &word);
            }
            out.replace_range(from..to, "");
            recapitalize_at(&mut out, from);
            continue;
        }
        if let Some((from, to)) = find_editing_phrase(&out, &toks) {
            out.replace_range(from..to, "");
            recapitalize_at(&mut out, from);
            continue;
        }
        break;
    }

    out
}
