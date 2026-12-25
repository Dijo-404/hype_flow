use std::ops::Range;

use serde_json::{Value, json};

const LONGEST: usize = 6;
const NEAR: f64 = 0.35;
const LIKELY: f64 = -0.7;
const MARGIN: f64 = 7.5;

#[derive(Default)]
struct Word {
    key: String,
    start: f64,
    end: f64,
    tokens: Range<usize>,
    spelled: usize,
    score: f64,
}

fn key(text: &str) -> String {
    let letters = text.chars().filter(|letter| letter.is_alphanumeric());
    letters.flat_map(char::to_lowercase).collect()
}

fn words(reading: &Value) -> Vec<Word> {
    let list = |field: &str| reading[field].as_array().into_iter().flatten();
    let tokens = list("tokens").filter_map(Value::as_str);
    let times = list("timestamps").filter_map(Value::as_f64);
    let scores = list("ys_log_probs").filter_map(Value::as_f64);
    let mut words: Vec<Word> = Vec::new();
    for (index, ((token, time), score)) in tokens.zip(times).zip(scores).enumerate() {
        if words.is_empty() || token.starts_with([' ', '▁']) {
            words.push(Word {
                start: time,
                end: time,
                tokens: index..index,
                ..Word::default()
            });
        }
        let word = words.last_mut().unwrap();
        let letters = key(token);
        if !letters.is_empty() {
            word.end = time;
            word.spelled += 1;
            word.score += score;
        }
        word.key += &letters;
        word.tokens.end = index + 1;
    }
    words
}

/// When the first and the last letters of each word were heard.
pub fn times(reading: &Value) -> Vec<(f64, f64)> {
    let words = words(reading);
    words.iter().map(|word| (word.start, word.end)).collect()
}

fn listed(words: &[Word], vocabulary: &str) -> Vec<Range<usize>> {
    let terms: Vec<_> = vocabulary.lines().map(key).collect();
    let mut found = Vec::new();
    let mut at = 0;
    while at < words.len() {
        let mut ends = (at + 1..=words.len().min(at + LONGEST)).rev();
        let end = ends.find(|&end| {
            let text: String = words[at..end].iter().map(|w| w.key.as_str()).collect();
            !text.is_empty() && terms.contains(&text)
        });
        found.extend(end.map(|end| at..end));
        at = end.unwrap_or(at + 1);
    }
    found
}

fn support(name: &[Word], boost: f64) -> f64 {
    let bonus = |word: &Word| boost * word.spelled as f64;
    name.iter().map(|word| word.score - bonus(word)).sum()
}

/// Whether the audio alone hardly supports a vocabulary word in the text.
pub fn doubtful(reading: &Value, vocabulary: &str, boost: f64) -> bool {
    let words = words(reading);
    let names = listed(&words, vocabulary);
    let mut scores = names.into_iter().map(|name| support(&words[name], boost));
    scores.any(|score| score <= -MARGIN)
}

/// Writes the plain reading where the audio supports it far better than a vocabulary word,
/// and nothing where only the vocabulary made a poor reading of sound without words.
pub fn check(boosted: &Value, plain: &Value, vocabulary: &str, boost: f64) -> Option<Value> {
    let (old, new) = (words(boosted), words(plain));
    if new.is_empty() && !crate::sure(boosted) {
        return Some(json!({"text": ""}));
    }
    let names = listed(&old, vocabulary);
    let same =
        |a: usize, b: usize| old[a].key == new[b].key && (old[a].start - new[b].start).abs() < NEAR;
    let mut swaps = Vec::new();
    let mut done = 0;
    for name in &names {
        let (from, first) = (done + 1..=name.start)
            .rev()
            .find_map(|at| Some((at, (0..new.len()).rev().find(|&b| same(at - 1, b))? + 1)))
            .unwrap_or((0, 0));
        let (to, last) = (name.end..old.len())
            .find_map(|at| Some((at, (first..new.len()).find(|&b| same(at, b))?)))
            .unwrap_or((old.len(), new.len()));
        if from < done {
            continue;
        }
        done = to;
        let (mut best, mut others) = (f64::NEG_INFINITY, to - from);
        for again in names
            .iter()
            .filter(|again| from <= again.start && again.end <= to)
        {
            best = best.max(support(&old[again.clone()], boost));
            others -= again.len();
        }
        let instead = &new[first..last];
        let score: f64 = instead.iter().map(|word| word.score).sum();
        if others == 0
            && (1..=name.len()).contains(&instead.len())
            && listed(instead, vocabulary).is_empty()
            && score >= LIKELY
            && best <= score - MARGIN
        {
            swaps.push((
                old[from].tokens.start..old[to - 1].tokens.end,
                instead[0].tokens.start..instead[instead.len() - 1].tokens.end,
            ));
        }
    }
    let mut result = (!swaps.is_empty()).then(|| boosted.clone())?;
    for (before, after) in swaps.into_iter().rev() {
        for field in ["tokens", "timestamps", "ys_log_probs"] {
            let values = plain[field].as_array()?[after.clone()].to_vec();
            result[field].as_array_mut()?.splice(before.clone(), values);
        }
    }
    let tokens = result["tokens"].as_array()?.iter();
    let text: String = tokens.filter_map(Value::as_str).collect();
    result["text"] = json!(text.replace('▁', " ").trim());
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "Blake\nHype Flow\nMCP";

    fn reading(tokens: &[(&str, f64)]) -> Value {
        let times: Vec<_> = (0..tokens.len()).map(|at| at as f64 * 0.1).collect();
        json!({
            "text": tokens.iter().map(|token| token.0).collect::<String>().trim(),
            "tokens": tokens.iter().map(|token| token.0).collect::<Vec<_>>(),
            "timestamps": times,
            "ys_log_probs": tokens.iter().map(|token| token.1).collect::<Vec<_>>(),
        })
    }

    fn written(boosted: &[(&str, f64)], plain: &[(&str, f64)]) -> String {
        let (boosted, plain) = (reading(boosted), reading(plain));
        let checked = doubtful(&boosted, LIST, 1.5)
            .then(|| check(&boosted, &plain, LIST, 1.5))
            .flatten();
        let result = checked.unwrap_or(boosted);
        let count = |field: &str| result[field].as_array().unwrap().len();
        assert_eq!(count("tokens"), count("timestamps"));
        assert_eq!(count("tokens"), count("ys_log_probs"));
        result["text"].as_str().unwrap().to_owned()
    }

    const WEAK: [(&str, f64); 4] = [(" B", -6.0), ("l", 1.4), ("ake", 0.5), (" paint.", -0.1)];

    #[test]
    fn a_sure_ordinary_word_replaces_a_poorly_heard_name() {
        let plain = |word, score| [(word, score), ("ck", 0.0), (",", -2.0), (" paint.", 0.0)];
        assert_eq!(written(&WEAK, &plain(" Bla", -0.2)), "Black, paint.");
        assert_eq!(written(&WEAK, &plain(" Bla", -0.9)), "Blake paint.");
        let mut heard = WEAK;
        heard[0].1 = 1.0;
        assert!(!doubtful(&reading(&heard), LIST, 1.5));
        assert_eq!(written(&heard, &plain(" Bla", -0.2)), "Blake paint.");
    }

    #[test]
    fn only_the_name_changes_and_repeats_of_it_go() {
        let boosted = [
            (" The", 0.0),
            (" B", -5.0),
            ("lake", 0.0),
            (" B", -6.0),
            ("lake", 0.0),
            (" paint", -0.1),
            (" drys", -0.1),
            (" the", 0.0),
        ];
        let plain = [
            (" The", 0.0),
            (" black", -0.1),
            ("", 0.0),
            (" paint", 0.0),
            (" dries", 0.0),
            (" the", 0.0),
        ];
        assert_eq!(written(&boosted, &plain), "The black paint drys the");
        assert_eq!(written(&boosted[1..], &plain[1..]), "black paint drys the");
    }

    #[test]
    fn a_name_stays_when_the_plain_reading_has_it_splits_it_or_has_nothing() {
        let weak = [(" MC", -7.0), ("P", 0.0), (" runs", 0.0)];
        for plain in [
            [(" mcp", 0.0), ("", 0.0), (" runs", 0.0)],
            [(" em", 0.0), (" see", 0.0), (" runs", 0.0)],
            [(" runs", 0.0), ("", 0.0), ("", 0.0)],
            [(" Yeah", 0.0), ("", 0.0), ("", 0.0)],
            [(" Empty", 0.0), ("", 0.0), (" guns", 0.0)],
        ] {
            assert_eq!(written(&weak, &plain), "MCP runs");
        }
        assert_eq!(
            written(&weak, &[(" Empty", 0.0), ("", 0.0), (" runs", 0.0)]),
            "Empty runs"
        );
    }

    #[test]
    fn a_poor_reading_goes_when_the_plain_reading_is_empty() {
        let silent = reading(&[]);
        let empty = Some(json!({"text": ""}));
        let poor = reading(&[(" B", -6.0), ("lake", 1.0), (" mine.", -1.0)]);
        assert_eq!(check(&poor, &silent, LIST, 1.5), empty);
        let twice = reading(&[(" B", -5.0), ("lake", 1.0), (" B", -5.0), ("lake.", 1.0)]);
        assert_eq!(check(&twice, &silent, LIST, 1.5), empty);
        let soft = reading(&[(" B", -3.0), ("l", 1.4), ("ake.", 1.4)]);
        assert_eq!(check(&soft, &silent, LIST, 1.5), None);
    }

    #[test]
    fn every_doubtful_name_in_a_text_is_checked() {
        let boosted = [
            (" MCP", -8.0),
            (" and", 0.0),
            (" Hype", -4.0),
            (" Flow", -4.0),
            (" now", 0.0),
            (" MCP", 1.4),
        ];
        let plain = [
            (" Em", 0.0),
            ("pty", 0.0),
            (" and", 0.0),
            (" hide", 0.0),
            (" flour", 0.0),
            (" now", 0.0),
            (" empty", 0.0),
        ];
        assert_eq!(written(&boosted, &plain), "Empty and hide flour now MCP");
    }
}
