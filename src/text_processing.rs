use regex::{Captures, Regex};
use std::sync::LazyLock;

static COMMANDS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:[,.!?;:]+[ \t]+)?\b(?P<command>question mark|exclamation (?:mark|point)|full stop|semicolon|comma|colon)\b(?:[ \t]*[,.!?;:])*").unwrap()
});

pub(crate) static ABBREVIATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:\p{L}\.\p{L}|vs|approx|fig)$").unwrap());

const LITERAL_BEFORE: &[&str] = &[
    "a", "an", "the", "every", "trailing", "my", "your", "our", "their",
];
const LITERAL_ADJECTIVES: &[&str] = &["missing", "extra", "big", "complete", "oxford"];
const LITERAL_AFTER: &[&str] = &["separated", "delimited", "symbol"];
const LITERAL_PAIRS: &[(&str, &str)] = &[("colon", "cancer"), ("question mark", "operator")];

pub fn whole_command(text: &str) -> Option<&'static str> {
    match text
        .trim()
        .trim_end_matches(['.', '!', '?'])
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "new line" => Some("\n"),
        "new paragraph" => Some("\n\n"),
        "period" | "full stop" => Some("."),
        "comma" => Some(","),
        "question mark" => Some("?"),
        "exclamation mark" | "exclamation point" => Some("!"),
        "scratch that" => Some(""),
        _ => None,
    }
}

pub fn spoken_punctuation(text: &str) -> String {
    COMMANDS
        .replace_all(text, |captures: &Captures<'_>| {
            let whole = captures.get(0).unwrap();
            let mut before = text[..captures.name("command").unwrap().start()]
                .split_whitespace()
                .rev();
            let previous = before.next().unwrap_or_default();
            let determiner =
                |word: &str| LITERAL_BEFORE.contains(&word.to_ascii_lowercase().as_str());
            let next = text[whole.end()..]
                .split(|character: char| !character.is_alphanumeric())
                .find(|word| !word.is_empty())
                .map(str::to_ascii_lowercase);
            let command = captures["command"].to_ascii_lowercase();
            if previous != "A" && determiner(previous)
                || LITERAL_ADJECTIVES.contains(&previous.to_ascii_lowercase().as_str())
                    && before.next().is_some_and(determiner)
                || next.is_some_and(|word| {
                    LITERAL_AFTER.contains(&word.as_str())
                        || LITERAL_PAIRS.contains(&(command.as_str(), word.as_str()))
                })
            {
                return whole.as_str().to_owned();
            }
            let mark = match command.as_str() {
                "question mark" => "?",
                "exclamation mark" | "exclamation point" => "!",
                "full stop" => ".",
                "comma" => ",",
                "colon" => ":",
                "semicolon" => ";",
                _ => unreachable!(),
            };
            let shortened = whole.as_str().starts_with('.')
                && !matches!(mark, "." | "?" | "!")
                && ABBREVIATION.is_match(&text[..whole.start()]);
            format!("{}{mark}", if shortened { "." } else { "" })
        })
        .into_owned()
}

pub fn capitalize_sentences(text: &str, protected: &[(usize, usize)]) -> String {
    static STARTS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:^|[.!?\n]\s+)(?P<word>\p{L}[\p{L}\p{N}_-]*)").unwrap());
    STARTS
        .replace_all(text, |captures: &Captures<'_>| {
            let word = captures.name("word").unwrap();
            if protected
                .iter()
                .any(|&(start, end)| start <= word.start() && word.start() < end)
                || word.as_str().chars().any(char::is_uppercase)
                || captures[0].starts_with('.')
                    && ABBREVIATION.is_match(&text[..captures.get(0).unwrap().start()])
            {
                return captures[0].to_owned();
            }
            let first = word.as_str().chars().next().unwrap();
            let mut matched = captures[0].to_owned();
            let offset = word.start() - captures.get(0).unwrap().start();
            matched.replace_range(
                offset..offset + first.len_utf8(),
                &first.to_uppercase().collect::<String>(),
            );
            matched
        })
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn commands_are_whole_utterance_and_punctuation_does_not_double() {
        assert_eq!(whole_command("New line."), Some("\n"));
        assert_eq!(whole_command("a new line of research"), None);
        assert_eq!(whole_command("scratch that!"), Some(""));
        assert_eq!(
            spoken_punctuation("hello comma, world full stop. next question mark?"),
            "hello , world . next ?"
        );
        for text in [
            "He has colon cancer.",
            "My colon hurts.",
            "The Oxford comma is useful.",
            "That's a big question mark.",
            "It came to a complete full stop.",
            "Rust's question mark operator is great.",
        ] {
            assert_eq!(spoken_punctuation(text), text);
        }
        assert_eq!(
            spoken_punctuation(
                "One way or another comma, Oxford comma cancer comma each full stop"
            ),
            "One way or another , Oxford , cancer , each ."
        );
        assert_eq!(
            spoken_punctuation("Pick plan A comma then go"),
            "Pick plan A , then go"
        );
        assert_eq!(
            capitalize_sentences("hello. world! iPhone stays. API stays.", &[]),
            "Hello. World! iPhone stays. API stays."
        );
    }
    #[test]
    fn bounded_restart_port_preserves_prose_and_negation() {
        for (text, expected) in [
            ("We need red. I mean, blue.", "Blue."),
            (
                "Send the report to. Send the report to Alice.",
                "Send the report to Alice.",
            ),
            (
                "It runs after the model. I'm sorry, it runs before the model.",
                "It runs before the model.",
            ),
            ("We need red. Scratch that. Blue.", "Blue."),
            ("We need red, scratch that, blue.", "Blue."),
            ("We need red; strike that; blue.", "Blue."),
            (
                "Kubernetes is. Kubernetes clusters scale.",
                "Kubernetes clusters scale.",
            ),
        ] {
            assert_eq!(crate::restarts::collapse_restarts(text), expected);
        }
        for text in [
            "I like it. It is good.",
            "That is the plan. That is what we agreed.",
            "No no, I had had enough.",
            "I do not want to cancel.",
            "Email Sarah. Sarah needs the file.",
            "We need the database. The database is down.",
            "Send it to Bob, I mean Alice.",
            "Hi John. I'm sorry I missed your call.",
            "Don't scratch that surface.",
            "Hi John. I'm sorry, I missed your call.",
            "Paris is lovely. Paris has great food.",
            "Sarah called. Sarah needs the file.",
            "The server crashed. The server restarted fine.",
            "The database is down. The database team is on it.",
            "Monday works. Monday is fine too.",
            "Prices rose. Prices fell sharply.",
            "The report is late. The report needs review.",
            "It's red, or rather, crimson.",
        ] {
            assert_eq!(crate::restarts::collapse_restarts(text), text);
        }
    }
}
