// Adapted from Voxtype (MIT), copyright 2025 Peter Jackson.
// Original license: ../docs/licenses/voxtype.txt.

use std::collections::HashSet;
use std::sync::OnceLock;

const CURRENCY: &[&str] = &[
    "dollar", "dollars", "cent", "cents", "euro", "euros", "pound", "pounds", "pence", "yen",
    "percent",
];

const YEAR_BEFORE: &[&str] = &[
    "in", "by", "since", "before", "after", "until", "during", "early", "late",
];

const MONTHS: &[&str] = &[
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

const UNITS: &[&str] = &[
    "second",
    "seconds",
    "minute",
    "minutes",
    "hour",
    "hours",
    "day",
    "days",
    "week",
    "weeks",
    "month",
    "months",
    "year",
    "years",
    "millisecond",
    "milliseconds",
    "ms",
    "kilobyte",
    "kilobytes",
    "kb",
    "megabyte",
    "megabytes",
    "mb",
    "gigabyte",
    "gigabytes",
    "gb",
    "terabyte",
    "terabytes",
    "tb",
    "megahertz",
    "mhz",
    "gigahertz",
    "ghz",
    "bit",
    "bits",
    "pixel",
    "pixels",
    "metre",
    "metres",
    "meter",
    "meters",
    "millimetre",
    "millimetres",
    "millimeter",
    "millimeters",
    "mm",
    "centimetre",
    "centimetres",
    "centimeter",
    "centimeters",
    "cm",
    "km",
    "kilogram",
    "kilograms",
    "kg",
    "kilometre",
    "kilometres",
    "kilometer",
    "kilometers",
    "mile",
    "miles",
    "degree",
    "degrees",
    "o'clock",
];

const PROSE_AFTER_ONE: &[&str] = &[
    "second", "minute", "hour", "day", "week", "month", "year", "bit", "mile",
];

const PRONOUN_BEFORE_ONE: &[&str] = &[
    "no", "any", "every", "some", "each", "this", "that", "which", "the", "another", "only",
];

const NOUNS_AFTER_NUMBER: &[&str] = &[
    "twenties",
    "thirties",
    "forties",
    "fifties",
    "sixties",
    "seventies",
    "eighties",
    "nineties",
    "niners",
];

const ORDINALS: &[(&str, &str)] = &[
    ("first", "1st"),
    ("third", "3rd"),
    ("fourth", "4th"),
    ("fifth", "5th"),
    ("sixth", "6th"),
    ("seventh", "7th"),
    ("eighth", "8th"),
    ("ninth", "9th"),
];

const NUMBER_WORDS: &[&str] = &[
    "zero",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
    "thirteen",
    "fourteen",
    "fifteen",
    "sixteen",
    "seventeen",
    "eighteen",
    "nineteen",
    "twenty",
    "thirty",
    "forty",
    "fifty",
    "sixty",
    "seventy",
    "eighty",
    "ninety",
    "hundred",
    "thousand",
    "million",
    "billion",
];

const SCALES: &[&str] = &["hundred", "thousand", "million", "billion"];

fn set_of(words: &'static [&'static str]) -> HashSet<&'static str> {
    words.iter().copied().collect()
}

pub(crate) fn number_words() -> &'static HashSet<&'static str> {
    static S: OnceLock<HashSet<&'static str>> = OnceLock::new();
    S.get_or_init(|| set_of(NUMBER_WORDS))
}

fn normalize_word(w: &str) -> String {
    w.trim_matches(|c: char| !c.is_alphanumeric() && c != '.' && c != '\'')
        .to_lowercase()
}

fn small_value(w: &str) -> Option<u64> {
    match NUMBER_WORDS.iter().position(|n| *n == w)? as u64 {
        i @ 0..=19 => Some(i),
        i @ 20..=27 => Some((i - 18) * 10),
        _ => None,
    }
}

fn cardinal(run: &[String]) -> Option<u64> {
    let (mut total, mut group, mut last_scale) = (0u64, 0u64, u64::MAX);
    for w in run {
        let scale = match w.as_str() {
            "and" => continue,
            "hundred" if group < 100 => {
                group = group.max(1) * 100;
                continue;
            }
            "thousand" => 1_000,
            "million" => 1_000_000,
            "billion" => 1_000_000_000,
            w => {
                let v = small_value(w)?;
                let low = group % 100;
                if low != 0 && !(low >= 20 && low % 10 == 0 && (1..10).contains(&v)) {
                    return None;
                }
                group += v;
                continue;
            }
        };
        if scale >= last_scale {
            return None;
        }
        total += group.max(1) * scale;
        group = 0;
        last_scale = scale;
    }
    Some(total + group)
}

pub(crate) fn one_number(words: [&str; 2]) -> bool {
    let run = words.map(|word| normalize_word(word).trim_end_matches('.').to_string());
    run.iter()
        .all(|word| number_words().contains(word.as_str()))
        && cardinal(&run).is_some()
}

fn parts(run: &[String]) -> Option<Vec<u64>> {
    let mut parts: Vec<u64> = Vec::new();
    for w in run {
        let v = small_value(w)?;
        match parts.last_mut() {
            Some(last) if *last >= 20 && *last % 10 == 0 && (1..10).contains(&v) => *last += v,
            _ => parts.push(v),
        }
    }
    Some(parts)
}

fn split_run(run: &[String]) -> Option<Vec<(usize, u64)>> {
    if let Some(value) = cardinal(run) {
        return Some(vec![(run.len(), value)]);
    }
    let whole = |part: &[String]| {
        !SCALES.contains(&part[0].as_str()) && part.iter().any(|w| SCALES.contains(&w.as_str()))
    };
    (1..run.len()).find_map(|at| {
        let (left, right) = run.split_at(at);
        let right = right.strip_prefix(&["and".to_string()]).unwrap_or(right);
        if left.last()? == "and" || right.is_empty() || !whole(left) || !whole(right) {
            return None;
        }
        let skipped = run.len() - right.len();
        let mut numbers = vec![(at, cardinal(left)?)];
        numbers.extend(
            split_run(right)?
                .into_iter()
                .map(|(end, v)| (end + skipped, v)),
        );
        Some(numbers)
    })
}

fn written(value: u64) -> String {
    match value {
        v if v >= 1_000_000_000 && v % 1_000_000_000 == 0 => {
            format!("{} billion", v / 1_000_000_000)
        }
        v if (1_000_000..1_000_000_000).contains(&v) && v % 1_000_000 == 0 => {
            format!("{} million", v / 1_000_000)
        }
        v => v.to_string(),
    }
}

struct Count {
    start: usize,
    end: usize,
    text: String,
    strong: bool,
}

fn digits(sentence: &str) -> String {
    let mut words: Vec<(&str, &str)> = Vec::new();
    let mut rest = sentence;
    while let Some(at) = rest.find(|c: char| !c.is_whitespace()) {
        let (gap, tail) = rest.split_at(at);
        let end = tail.find(char::is_whitespace).unwrap_or(tail.len());
        let (word, after) = tail.split_at(end);
        rest = after;
        match word.split_once('-') {
            Some((a, b))
                if number_words().contains(normalize_word(a).as_str())
                    && (number_words().contains(normalize_word(b).trim_end_matches('.'))
                        || ORDINALS
                            .iter()
                            .any(|(o, _)| *o == normalize_word(b).trim_end_matches('.'))) =>
            {
                words.push((gap, a));
                words.push(("-", b));
            }
            _ => words.push((gap, word)),
        }
    }
    let bare: Vec<String> = words
        .iter()
        .map(|(_, w)| normalize_word(w).trim_end_matches('.').to_string())
        .collect();
    let at = |i: usize| bare.get(i).map_or("", String::as_str);
    let before = |i: usize, back: usize| i.checked_sub(back).map_or("", &at);
    let is_number = |i: usize| number_words().contains(at(i));
    let is_digits = |i: usize| !at(i).is_empty() && at(i).chars().all(|c| c.is_ascii_digit());
    let open = |i: usize| words[i].1.ends_with(char::is_alphanumeric);
    let tens = |i: usize| small_value(at(i)).is_some_and(|v| v >= 20);
    let unit = |i: usize| {
        let per_cent = at(i) == "per" && at(i + 1) == "cent" && open(i);
        i < words.len()
            && open(i - 1)
            && (UNITS.contains(&at(i)) || CURRENCY.contains(&at(i)) || per_cent)
    };

    let mut counts: Vec<Count> = Vec::new();
    let mut i = 0;
    while i < words.len() {
        if is_digits(i) {
            let end = i + 1 + usize::from(open(i) && SCALES.contains(&at(i + 1)));
            counts.push(Count {
                start: i,
                end,
                text: at(i).to_string(),
                strong: true,
            });
            i = end;
            continue;
        }
        if !is_number(i) {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < words.len() {
            let and = at(i) == "and" && SCALES.contains(&at(i - 1)) && is_number(i + 1) && open(i);
            if !open(i - 1) || !is_number(i) && !and {
                break;
            }
            i += 1;
        }
        let run = &bare[start..i];
        if at(i) == "point" && is_number(i + 1) && open(i - 1) {
            let whole = split_run(run).filter(|numbers| numbers.len() == 1);
            let mut text = whole.map(|numbers| numbers[0].1.to_string());
            while at(i) == "point" && is_number(i + 1) && open(i - 1) && open(i) {
                let from = i + 1;
                i = from;
                while small_value(at(i)).is_some() && (i == from || open(i - 1)) {
                    i += 1;
                }
                let fraction = parts(&bare[from..i]).filter(|parts| !parts.is_empty());
                text = text.zip(fraction).map(|(text, fraction)| {
                    let fraction: String = fraction.iter().map(u64::to_string).collect();
                    format!("{text}.{fraction}")
                });
            }
            let phrase = run == ["one"] && matches!(before(start, 1), "at" | "the" | "this");
            if let Some(text) = text.filter(|_| !phrase) {
                counts.push(Count {
                    start,
                    end: i,
                    text,
                    strong: true,
                });
            }
            continue;
        }
        let said = parts(run).filter(|_| !unit(i));
        let year = || {
            let previous = before(start, 1);
            let ends = i == words.len() || !open(i - 1);
            let amount = matches!(previous, "cost" | "costs" | "paid" | "pay")
                || at(i) == "people" && !ends && !YEAR_BEFORE.contains(&previous);
            let dated = ends
                || YEAR_BEFORE.contains(&previous)
                || MONTHS.contains(&previous)
                || matches!(previous, "of" | "the");
            let p = said.as_ref().filter(|p| p.len() == 2 && !amount)?;
            ((13..=21).contains(&p[0]) && p[1] >= 10 && (dated || matches!(p[0], 19 | 20)))
                .then(|| vec![(run.len(), p[0] * 100 + p[1])])
        };
        let meridiem = open(i - 1)
            && (matches!(at(i), "am" | "pm" | "a.m" | "p.m")
                || matches!(at(i), "a" | "p") && at(i + 1) == "m");
        let restated_range = open(i - 1)
            && matches!(at(i), "to" | "or" | "and")
            && is_number(i + 1)
            && !is_number(i + 2);
        let text = match parts(run).as_deref() {
            Some([hour @ 1..=12, minute @ 10..=59]) if meridiem => Some(format!("{hour}:{minute}")),
            Some(p) if p.len() >= 3 && p.iter().all(|v| *v < 10) && !unit(i) && !restated_range => {
                Some(p.iter().map(u64::to_string).collect())
            }
            _ => None,
        };
        if let Some(text) = text {
            counts.push(Count {
                start,
                end: i,
                text,
                strong: true,
            });
            continue;
        }
        let Some(numbers) = split_run(run).or_else(year) else {
            continue;
        };
        let mut from = start;
        for (end, value) in numbers {
            let end = start + end;
            if at(from) == "and" {
                from += 1;
            }
            let mut count = Count {
                start: from,
                end,
                text: written(value),
                strong: value >= 10 || meridiem,
            };
            from = end;
            if at(end) == "oh" && is_number(end + 1)
                || before(count.start, 1) == "oh" && number_words().contains(before(count.start, 2))
            {
                continue;
            }
            if open(end - 1) && NOUNS_AFTER_NUMBER.contains(&at(end)) {
                continue;
            }
            if SCALES.contains(&at(count.start)) {
                let (one, two) = (before(count.start, 1), before(count.start, 2));
                if one != "a" || matches!(two, "half" | "quarter" | "many") {
                    continue;
                }
                count.strong = end - count.start > 1;
                let plural = format!("{}s", at(end));
                let describes = open(end - 1)
                    && [UNITS, CURRENCY]
                        .iter()
                        .any(|words| words.contains(&plural.as_str()))
                    && open(end)
                    && !crate::restarts::function_word(at(end + 1))
                    && !matches!(at(end + 1), "" | "a" | "each" | "is" | "now" | "per");
                count.start -= usize::from(!describes);
            }
            if open(end - 1) && tens(end - 1) {
                if at(end) == "second" {
                    continue;
                }
                if let Some((_, ending)) = ORDINALS.iter().find(|(word, _)| *word == at(end)) {
                    let previous = before(count.start, 1);
                    if words[end].0 != "-"
                        && at(end + 1) != "of"
                        && !MONTHS.contains(&previous)
                        && !crate::cleanup::DETERMINERS
                            .split(' ')
                            .any(|word| word == previous)
                    {
                        continue;
                    }
                    count.text = format!("{}{ending}", value / 10);
                    count.end += 1;
                }
            }
            let pronoun = PRONOUN_BEFORE_ONE.contains(&before(count.start, 1))
                || at(end) == "of"
                || at(end) == "and" && before(count.start, 1) != "between";
            if value == 1 && pronoun && !unit(end) {
                continue;
            }
            let halves = is_digits(end) && open(end - 1)
                || count.start > 0 && is_digits(count.start - 1) && open(count.start - 1);
            if value < 100 && halves {
                continue;
            }
            counts.push(count);
        }
    }

    let mut out = String::with_capacity(sentence.len());
    let mut done = 0;
    let mut first = 0;
    while first < counts.len() {
        let mut last = first;
        while let Some(next) = counts.get(last + 1) {
            let end = counts[last].end;
            let linked = next.start == end
                || next.start == end + 1 && matches!(at(end), "to" | "or" | "and") && open(end);
            if !linked {
                break;
            }
            last += 1;
        }
        let group = &counts[first..=last];
        let shares_scale = group.windows(2).any(|pair| {
            let mut scales = bare[pair[1].start..pair[1].end].iter().rev();
            let scale = scales.find(|word| !matches!(word.as_str(), "million" | "billion"));
            let size = match scale.map(String::as_str) {
                Some("hundred") => 100.0,
                Some("thousand") => 1_000.0,
                _ => return false,
            };
            let [low, high] = [0, 1].map(|side| {
                let number = pair[side].text.split(' ').next();
                number.and_then(|number| number.parse().ok()).unwrap_or(0.0)
            });
            (1.0..high / size).contains(&low)
        });
        if shares_scale {
            first = last + 1;
            continue;
        }
        let end = counts[last].end;
        let prose = group.len() == 1
            && matches!(group[0].text.as_str(), "0" | "1")
            && PROSE_AFTER_ONE.contains(&at(end));
        if group.iter().any(|c| c.strong) || unit(end) && !prose {
            for count in group.iter().filter(|c| !is_digits(c.start)) {
                for (gap, word) in &words[done..count.start] {
                    out.push_str(gap);
                    out.push_str(word);
                }
                let (gap, head) = words[count.start];
                let tail = words[count.end - 1].1;
                let edge = |c: char| !c.is_alphanumeric();
                out.push_str(gap);
                out.push_str(&head[..head.len() - head.trim_start_matches(edge).len()]);
                out.push_str(&count.text);
                out.push_str(&tail[tail.trim_end_matches(edge).len()..]);
                done = count.end;
            }
        }
        first = last + 1;
    }
    for (gap, word) in &words[done..] {
        out.push_str(gap);
        out.push_str(word);
    }
    out.push_str(rest);
    out
}

fn signs(text: &str) -> String {
    static RES: OnceLock<[regex::Regex; 6]> = OnceLock::new();
    let [percent, range, between, dollars, clock, meridiem] = RES.get_or_init(|| {
        let number = r"\d[\d,]*(?:\.\d+)?(?: (?:million|billion))?";
        [
            r"(\d)(?: ?%| per ?cent\b)".to_string(),
            format!(r"(?i)(^|[^\w$.])({number}) (to|or) ({number} dollars?\b)"),
            format!(r"(?i)(\bbetween )({number}) (and) ({number} dollars?\b)"),
            format!(r"(?i)(^|[^\w$.])({number}) dollars?\b((?: and)? (\d\d?) cents?\b)?"),
            r"(?i)\b(\d{1,2})\.(\d{2})(\s*[ap]\.?\s?m\b)".to_string(),
            r"(?i)(\d) ?([ap])(?:\.\s?| )?m\b\.?".to_string(),
        ]
        .map(|re| {
            regex::Regex::new(&re)
                .expect("BUG: number-sign regexes are compile-time constants and must be valid")
        })
    });
    let text = percent.replace_all(text, "$1%");
    let text = range.replace_all(&text, "$1$$$2 $3 $4");
    let text = between.replace_all(&text, "$1$$$2 $3 $4");
    let text = dollars.replace_all(&text, |found: &regex::Captures| {
        let cents = found.get(3).map_or(String::new(), |said| {
            if found[2].contains([' ', '.']) {
                said.as_str().to_owned()
            } else {
                format!(".{:0>2}", &found[4])
            }
        });
        format!("{}${}{cents}", &found[1], &found[2])
    });
    let text = clock.replace_all(&text, "$1:$2$3");
    meridiem
        .replace_all(&text, |found: &regex::Captures| {
            format!("{} {}.m.", &found[1], found[2].to_lowercase())
        })
        .into_owned()
}

fn sentences(text: &str) -> Vec<&str> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut out = Vec::new();
    let mut start = 0usize;

    for (idx, &(_, c)) in chars.iter().enumerate() {
        if !matches!(c, '.' | '!' | '?') {
            continue;
        }
        let prev = idx.checked_sub(1).map(|k| chars[k].1);
        let next = chars.get(idx + 1).map(|&(_, c)| c);

        if c == '.' {
            if prev.is_some_and(|p| p.is_ascii_digit()) && next.is_some_and(|n| n.is_ascii_digit())
            {
                continue;
            }
            let two_back = idx.checked_sub(2).map(|k| chars[k].1);
            if prev.is_some_and(|p| p.is_alphabetic())
                && two_back.is_none_or(|b| !b.is_alphanumeric())
            {
                continue;
            }
        }

        let mut j = idx + 1;
        while let Some(&(_, w)) = chars.get(j) {
            if w.is_whitespace() {
                j += 1;
            } else {
                break;
            }
        }
        match chars.get(j) {
            Some(&(_, w)) if !w.is_uppercase() => continue,
            _ => {}
        }

        let cut = chars.get(j).map(|&(k, _)| k).unwrap_or(text.len());
        out.push(&text[start..cut]);
        start = cut;
    }

    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

pub fn apply(text: &str) -> String {
    sentences(text)
        .into_iter()
        .map(|sentence| signs(&digits(sentence)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_engine_output_prose_is_untouched() {
        for s in [
            "22 open issues.",
            "One of the things we need.",
            "No one knows.",
            "The first thing we need.",
            "Send it to Pete at turn.travel.",
        ] {
            assert_eq!(apply(s), s, "must not rewrite: {s}");
        }
    }

    #[test]
    fn hyphenated_currency_converts() {
        assert_eq!(apply("Twenty-five dollars a month."), "$25 a month.");
    }

    #[test]
    fn spoken_form_currency_and_time_convert() {
        assert_eq!(
            apply("it will cost twenty five dollars a month"),
            "it will cost $25 a month"
        );
        assert_eq!(apply("meet me at three thirty p m"), "meet me at 3:30 p.m.");
    }

    #[test]
    fn a_lone_number_word_never_becomes_a_digit() {
        assert_eq!(
            apply("one of the things costs twenty five dollars"),
            "one of the things costs $25"
        );
    }

    #[test]
    fn bare_second_stays_a_second() {
        assert_eq!(apply("give me a second"), "give me a second");
        assert_eq!(
            apply("give me a second, it costs twenty five dollars"),
            "give me a second, it costs $25"
        );
    }

    #[test]
    fn sentences_without_a_quantity_are_skipped_entirely() {
        let s = "We shipped the cleanup pipeline and it works well.";
        assert_eq!(apply(s), s);
    }

    #[test]
    fn multi_sentence_text_keeps_its_shape() {
        let out = apply("No one knows. It costs twenty five dollars. The first thing we need.");
        assert_eq!(out, "No one knows. It costs $25. The first thing we need.");
    }

    #[test]
    fn hyphen_splitting_only_applies_to_number_pairs() {
        let s = "It is a well-known follow-up issue.";
        assert_eq!(apply(s), s);
    }

    #[test]
    fn sentence_final_quantities_convert_but_the_verb_am_does_not() {
        assert_eq!(apply("It costs five dollars."), "It costs $5.");
        assert_eq!(
            apply("I'll be there in ten minutes."),
            "I'll be there in 10 minutes."
        );
        assert_eq!(apply("Meet at five p m."), "Meet at 5 p.m.");
        assert_eq!(apply("Meet at five pm."), "Meet at 5 p.m.");
        for s in [
            "I am sending four files to nine people",
            "I am here at five.",
        ] {
            assert_eq!(apply(s), s);
        }
    }

    #[test]
    fn numbers_said_apart_are_not_merged() {
        for s in [
            "it was five ten minutes",
            "I have two three year olds",
            "It was twenty twenty dollars.",
            "it was fifteen twenty minutes",
            "a fifty fifty chance at ten thirty",
            "It takes two to three hundred milliseconds.",
            "between fifty and sixty thousand dollars",
            "between two and three hundred thousand people",
            "two, three or four hundred people",
            "from one hundred to two hundred thousand dollars",
            "It costs nineteen ninety nine a month.",
            "There were around twenty thirty people.",
            "lands at seven oh five p.m.",
            "It happened in nineteen oh five.",
            "more than four three four to five words",
            "Read chapters two three four and five tonight.",
            "I saw maybe fifteen twenty cars outside.",
            "She is eighteen nineteen now.",
            "We leave at eighteen thirty today.",
            "We use thirty third party libraries in this app.",
            "There were twenty first graders.",
        ] {
            assert_eq!(apply(s), s, "must not merge: {s}");
        }
        assert_eq!(
            apply("He is thirty five and she is forty years."),
            "He is 35 and she is 40 years."
        );
        for (s, expected) in [
            ("a hundred and twenty days", "120 days"),
            (
                "one thousand two hundred people waited",
                "1200 people waited",
            ),
            ("twenty five dollars and fifty cents", "$25.50"),
            ("five dollars fifty cents", "$5.50"),
            (
                "five million dollars and fifty cents",
                "$5 million and 50 cents",
            ),
            (
                "two point five dollars and fifty cents",
                "$2.5 and 50 cents",
            ),
            ("twenty five hundred dollars", "$2500"),
            (
                "born in March eighteen twelve in Kent",
                "born in March 1812 in Kent",
            ),
            ("the thirty first car", "the 31st car"),
            (
                "on december thirty first we left",
                "on december 31st we left",
            ),
            ("thirty-first in line", "31st in line"),
            (
                "I will take the blue one and ten red ones.",
                "I will take the blue one and 10 red ones.",
            ),
            ("between one and ten files", "between 1 and 10 files"),
            ("It took two to three hours.", "It took 2 to 3 hours."),
            (
                "It costs between five and ten dollars.",
                "It costs between $5 and $10.",
            ),
            ("It costs five or ten dollars.", "It costs $5 or $10."),
            ("Twenty-five to thirty dollars.", "$25 to $30."),
            (
                "It costs one thousand two hundred dollars.",
                "It costs $1200.",
            ),
            ("twenty twenty one was a year", "2021 was a year"),
            ("pi is three point one four", "pi is 3.14"),
            ("call five five five zero one two three", "call 5550123"),
            ("pages one two three to one two five", "pages 123 to 125"),
            ("eleven fifty nine p m", "11:59 p.m."),
            ("Of the twenty, five failed.", "Of the 20, 5 failed."),
            ("ten to two hundred files", "10 to 200 files"),
            ("zero to one hundred", "0 to 100"),
            ("one to two million users", "1 to 2 million users"),
            ("In twenty twenty five people left.", "In 2025 people left."),
            (
                "In March twenty twenty five, people left.",
                "In March 2025, people left.",
            ),
            (
                "Since twenty twenty people left.",
                "Since 2020 people left.",
            ),
            ("Oh, twenty minutes is fine.", "Oh, 20 minutes is fine."),
            ("a thousand dollar laptop", "a $1000 laptop"),
            ("a hundred day guarantee", "a 100 day guarantee"),
            ("It cost me a hundred dollar.", "It cost me $100."),
            ("It cost a hundred dollar", "It cost $100"),
            ("a hundred dollar for the shoes", "$100 for the shoes"),
            ("a hundred euro a month", "100 euro a month"),
        ] {
            assert_eq!(apply(s), expected);
        }
    }

    #[test]
    fn counts_are_written_one_way() {
        for (s, expected) in [
            (
                "a six hundred or seven hundred MB model",
                "a 600 or 700 MB model",
            ),
            ("It uses 400 to three hundred MB.", "It uses 400 to 300 MB."),
            ("three hundred, four hundred", "300, 400"),
            ("three hundred four hundred MB", "300 400 MB"),
            (
                "between one hundred and two hundred people",
                "between 100 and 200 people",
            ),
            ("seven MB and five megabytes", "7 MB and 5 megabytes"),
            ("a hundred MB", "100 MB"),
            ("five, ten, and twenty", "5, 10, and 20"),
            ("I have twenty people\nand 5", "I have 20 people\nand 5"),
            ("102 million and seven million", "102 million and 7 million"),
            ("half a million users", "half a million users"),
            ("a few hundred times", "a few hundred times"),
            ("a million dollars or 25 dollars", "$1 million or $25"),
            ("10 percent, five percent and 3 %", "10%, 5% and 3%"),
            ("a hundred per cent, not five per cent", "100%, not 5%"),
            (
                "the twenty first of March, not the twenty-third",
                "the 21st of March, not the 23rd",
            ),
            ("a thirty second timer", "a thirty second timer"),
            ("from nineteen ninety to 2005", "from 1990 to 2005"),
            ("version two point five", "version 2.5"),
            ("Version one point two point three", "Version 1.2.3"),
            ("ten thirty a.m.", "10:30 a.m."),
            ("three to four p m, then 5 PM.", "3 to 4 p.m., then 5 p.m."),
            (
                "at one point three people left",
                "at one point three people left",
            ),
            ("one point five million users", "1.5 million users"),
            ("pi is three point one four.", "pi is 3.14."),
            (
                "five five five doctors saw version two point five",
                "555 doctors saw version 2.5",
            ),
            (
                "one day no one had one or two days",
                "one day no one had 1 or 2 days",
            ),
            (
                "I have three cats, one of them old",
                "I have three cats, one of them old",
            ),
        ] {
            assert_eq!(apply(s), expected);
            assert_eq!(apply(expected), expected, "a second pass changes it");
        }
    }

    #[test]
    fn engine_clock_times_get_a_colon() {
        assert_eq!(apply("Meet me at 3.30 p.m."), "Meet me at 3:30 p.m.");
        assert_eq!(apply("Standup is 4.15 a.m."), "Standup is 4:15 a.m.");
    }

    #[test]
    fn decimals_and_prices_keep_their_full_stop() {
        assert_eq!(apply("it costs $3.30 a month"), "it costs $3.30 a month");
        assert_eq!(apply("version 1.20 shipped"), "version 1.20 shipped");
        assert_eq!(
            apply("I paid 3.30 amazingly fast in five days"),
            "I paid 3.30 amazingly fast in 5 days"
        );
    }
}
