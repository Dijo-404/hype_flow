use crate::cleanup::{PROTECTED, corrections, pattern};
use crate::config::Config;
use crate::vocabulary::terms;
use anyhow::Result;
use fancy_regex::Regex as FancyRegex;
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

const PAIRS: [[&str; 2]; 6] = [
    ["a", "an"],
    ["is", "are"],
    ["was", "were"],
    ["has", "have"],
    ["do", "does"],
    ["need", "needs"],
];

static TAKES_A: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s+(?:[bcdgjkpqtuvwyz]|[fhlmnrs][aeiou]\w\w)").unwrap());
static TAKES_AN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s+(?:[aeio][a-z]|u[np]|hour|hon|heir|[AFHILMNORSX][A-Z]|E[A-TV-Z])").unwrap()
});
static BASE_VERB_FOLLOWS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\b(?:(?:every|some|any|no)(?:body|one)|no one|rather \w+|aircraft|species|series)\s+$",
        r"|\b(?:see|watch|hear|let|make|help)\b.* and (?:\w+ )?\w+\s+$",
    ))
    .unwrap()
});
static PAST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\b(?:yesterday|ago|last (?:time|night|week|weekend|month|year|",
        r"spring|summer|fall|winter|\w+day))\b",
    ))
    .unwrap()
});
static NAME_LIKE_A_PLURAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b\p{Lu}\w*s\s+$").unwrap());

type Edit = (usize, usize, String, String);

fn allowed(old: &str, new: &str, label: &str) -> bool {
    let plain = |word: &str| word.bytes().all(|byte| byte.is_ascii_lowercase());
    let verb = label.starts_with("$TRANSFORM_VERB_") && !matches!(old, "mine" | "second");
    plain(old)
        && plain(new)
        && (verb
            || PAIRS
                .iter()
                .any(|pair| *pair == [old, new] || *pair == [new, old]))
}

fn fits(text: &str, start: usize, end: usize, new: &str, label: &str) -> bool {
    let stops = ['.', '!', '?', '\n'];
    let before = text[..start].rsplit(stops).next().unwrap_or_default();
    let after = text[end..].split(stops).next().unwrap_or_default();
    let singular =
        label == "$TRANSFORM_VERB_VB_VBZ" || matches!(new, "is" | "was" | "has" | "does" | "needs");
    let plural =
        label == "$TRANSFORM_VERB_VBZ_VB" || matches!(new, "are" | "were" | "have" | "do" | "need");
    let past = PAST.is_match(before) || PAST.is_match(after);
    match new {
        "a" => TAKES_A.is_match(after),
        "an" => TAKES_AN.is_match(after),
        _ if singular => !BASE_VERB_FOLLOWS.is_match(before) && (new == "was" || !past),
        _ => !plural || !NAME_LIKE_A_PLURAL.is_match(before),
    }
}

fn stands_alone(text: &str, start: usize, end: usize) -> bool {
    let after = text[end..].trim_start_matches([',', '.', ';', ':', '!', '?']);
    text[..start]
        .chars()
        .next_back()
        .is_none_or(char::is_whitespace)
        && after.chars().next().is_none_or(char::is_whitespace)
}

pub(crate) fn apply(
    text: &str,
    mut response: Value,
    values: &Config,
    learned: Vec<String>,
) -> Result<String> {
    let edits: Vec<Edit> = serde_json::from_value(response["edits"].take())?;
    let mut result = text.to_owned();
    if edits.is_empty() {
        return Ok(result);
    }
    let mut phrases = terms(&values.prompt)?;
    phrases.extend(learned);
    phrases.extend(
        corrections(&values.corrections)?
            .into_iter()
            .map(|(_, target)| target),
    );
    let mut own = "“[^”\n]*”".to_owned();
    if let Some(phrases) = pattern(phrases.iter().map(String::as_str)) {
        own = format!("{own}|{phrases}");
    }
    let own = FancyRegex::new(&own)?;
    let mut protected = Vec::new();
    for found in PROTECTED.find_iter(text).chain(own.find_iter(text)) {
        protected.push(found?.range());
    }
    for (start, end, new, label) in edits.iter().rev() {
        if let Some(old) = text.get(*start..*end)
            && allowed(old, new, label)
            && stands_alone(text, *start, *end)
            && fits(text, *start, *end, new, label)
            && !protected.iter().any(|range| {
                let article = matches!(new.as_str(), "a" | "an");
                let next = text[*end..].trim_start();
                let reach = if article {
                    text.len() - next.len() + 1
                } else {
                    *end
                };
                range.start < reach && *start < range.end
            })
        {
            result.replace_range(*start..*end, new);
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixed(text: &str, changes: &[(&str, &str, &str)], values: &Config) -> String {
        let edits: Vec<_> = changes
            .iter()
            .map(|(old, new, label)| {
                let end = text.find(old).unwrap() + old.len();
                let word = old.split(' ').next_back().unwrap();
                json!([end - word.len(), end, new, label])
            })
            .collect();
        apply(
            text,
            json!({ "edits": edits }),
            values,
            vec!["infrared".into()],
        )
        .unwrap()
    }

    #[test]
    fn small_grammar_edits_apply_and_everything_else_is_refused() {
        let values = Config::default();
        let verb = "$TRANSFORM_VERB_VB_VBZ";
        assert_eq!(
            fixed(
                "He go home, and they was a hour late.",
                &[
                    ("go", "goes", verb),
                    ("was", "were", "$REPLACE_were"),
                    ("was a", "an", "$REPLACE_an"),
                ],
                &values
            ),
            "He goes home, and they were an hour late."
        );
        for (text, old, new, label) in [
            ("There house is big.", "There", "Their", "$REPLACE_Their"),
            (
                "Your late for work.",
                "Your",
                "You're",
                "$TRANSFORM_SUF_r_'re",
            ),
            ("I saw them there.", "them", "they", "$REPLACE_they"),
            (
                "I saw two amendment there.",
                "amendment",
                "amendments",
                "$TRANSFORM_SUF__s",
            ),
            ("She really really go.", "really", "", "$DELETE"),
            (
                "He don't like it.",
                "don't",
                "doesn't",
                "$TRANSFORM_VERB_VB_VBZ",
            ),
            ("Go to Go now.", "Go", "Goes", verb),
            ("That is mine now.", "mine", "mines", verb),
            ("Call foo.run now please.", "run", "runs", verb),
            ("Pass --watch to it.", "watch", "watches", verb),
            ("He said \"I go\" to me.", "go", "goes", verb),
            ("He said “I go” to me.", "go", "goes", verb),
            ("Set `he go` to true.", "go", "goes", verb),
            ("Open https://go.dev/go now.", "go", "goes", verb),
            ("Mail go@example.com about it.", "go", "goes", verb),
        ] {
            assert_eq!(fixed(text, &[(old, new, label)], &values), text);
        }
    }

    #[test]
    fn edits_that_would_break_correct_or_past_sentences_are_refused() {
        let values = Config {
            prompt: "tmux".into(),
            corrections: "cube => kubernetes".into(),
            ..Config::default()
        };
        let verb = "$TRANSFORM_VERB_VB_VBZ";
        for (text, old, new, label) in [
            ("I need a infrared light.", "a", "an", "$REPLACE_an"),
            ("I set up an nginx server.", "an", "a", "$REPLACE_a"),
            ("Add an rsync job to it.", "an", "a", "$REPLACE_a"),
            ("It was an ssh issue.", "an", "a", "$REPLACE_a"),
            ("Put it in an xargs call.", "an", "a", "$REPLACE_a"),
            ("Open an tmux window now.", "an", "a", "$REPLACE_a"),
            ("Run an kubernetes job now.", "an", "a", "$REPLACE_a"),
            ("It was a EU issue.", "a", "an", "$REPLACE_an"),
            ("We signed a EULA today.", "a", "an", "$REPLACE_an"),
            ("Write a udev rule now.", "a", "an", "$REPLACE_an"),
            ("Everybody stay calm.", "stay", "stays", verb),
            (
                "Everyone have a great day.",
                "have",
                "has",
                "$TRANSFORM_SUF_ve_s",
            ),
            ("No one touch the keyboard.", "touch", "touches", verb),
            ("I'd rather she stay home.", "stay", "stays", verb),
            (
                "See the page load and the image fade in.",
                "fade",
                "fades",
                verb,
            ),
            ("The species are endangered.", "are", "is", "$REPLACE_is"),
            ("The aircraft were grounded.", "were", "was", "$REPLACE_was"),
            ("Teams is down again.", "is", "are", "$REPLACE_are"),
            (
                "Yes, Teams crashes a lot.",
                "crashes",
                "crash",
                "$TRANSFORM_VERB_VBZ_VB",
            ),
            ("She lead the meeting yesterday.", "lead", "leads", verb),
            ("Last week she send it.", "send", "sends", verb),
            (
                "Two days ago he have it.",
                "have",
                "has",
                "$TRANSFORM_SUF_ve_s",
            ),
        ] {
            assert_eq!(fixed(text, &[(old, new, label)], &values), text);
        }
        for (text, old, new, label, want) in [
            (
                "He is an good cook.",
                "an",
                "a",
                "$REPLACE_a",
                "He is a good cook.",
            ),
            (
                "Send an letter now.",
                "an",
                "a",
                "$REPLACE_a",
                "Send a letter now.",
            ),
            (
                "Add an url here.",
                "an",
                "a",
                "$REPLACE_a",
                "Add a url here.",
            ),
            (
                "We need a API key.",
                "a",
                "an",
                "$REPLACE_an",
                "We need an API key.",
            ),
            (
                "Add a unusual name.",
                "a",
                "an",
                "$REPLACE_an",
                "Add an unusual name.",
            ),
            (
                "It were bad last week.",
                "were",
                "was",
                "$REPLACE_was",
                "It was bad last week.",
            ),
            (
                "I left yesterday. He go too.",
                "go",
                "goes",
                verb,
                "I left yesterday. He goes too.",
            ),
        ] {
            assert_eq!(fixed(text, &[(old, new, label)], &values), want);
        }
    }

    #[test]
    fn vocabulary_and_corrections_are_never_changed() {
        let values = Config {
            prompt: "team go".into(),
            corrections: "torch has => torch have".into(),
            ..Config::default()
        };
        let verb = "$TRANSFORM_VERB_VB_VBZ";
        assert_eq!(
            fixed(
                "The Team go page and torch have it but he go.",
                &[
                    ("Team go", "goes", verb),
                    ("torch have", "has", "$TRANSFORM_SUF_ve_s"),
                    ("he go", "goes", verb),
                ],
                &values
            ),
            "The Team go page and torch have it but he goes."
        );
    }
}
