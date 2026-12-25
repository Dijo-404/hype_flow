use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use anyhow::{Context, Result, ensure};
use fancy_regex::Regex as FancyRegex;
use regex::Regex;

use crate::config::Config;
use crate::vocabulary::{
    casefold, normalize_spaces, split_lines, terms, uppercase_first, whitespace,
};

static COMMON_WORDS: LazyLock<HashSet<&'static str>> =
    LazyLock::new(|| include_str!("../assets/common_words.txt").lines().collect());

pub const DEFAULT_FILTERS: &str = "um, uh, erm, umm, uhh";

const WORD: &str = r"[\p{L}\p{N}_]";
const EDGE: &str = r"[\p{L}\p{N}_'’\-]";
const SPACE: &str = r"[\p{White_Space}\x1c-\x1f]";
const BOUNDARY: &str =
    r"(?:(?<![\p{L}\p{N}_])(?=[\p{L}\p{N}_])|(?<=[\p{L}\p{N}_])(?![\p{L}\p{N}_]))";

static WORD_CHAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(WORD).unwrap());
static LETTER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{L}").unwrap());
static ALNUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}\p{N}]").unwrap());
static TITLECASE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{Lt}").unwrap());

pub(crate) static PROTECTED: LazyLock<FancyRegex> = LazyLock::new(|| {
    FancyRegex::new(&format!(
        r#"https?://[^{s}]+|www\.[^{s}]+|[\p{{L}}\p{{N}}_.+-]+@[\p{{L}}\p{{N}}_.-]+\.[A-Za-z]{{2,}}|`[^`\n]*`|"[^"\n]*"|(?<!{WORD})'[^'\n]*'(?!{WORD})"#,
        s = &SPACE[1..SPACE.len() - 1]
    ))
    .unwrap()
});

static REPEATED: LazyLock<FancyRegex> = LazyLock::new(|| {
    FancyRegex::new(&format!(r"{BOUNDARY}({EDGE}+)(?:{SPACE}+\1{BOUNDARY})+")).unwrap()
});
static REPEATED_PHRASE: LazyLock<FancyRegex> = LazyLock::new(|| {
    let who = "i|you|he|she|it|we|they";
    let verb = "am|will|can|can['’]t|cannot|won['’]t|(?:is|are|was|were|do|does|did|has|have|had|could|would|should|ai)(?:n['’]t)?";
    let short =
        "i['’]m|(?:he|she|it|that|there)['’]s|(?:you|we|they)['’]re|(?:i|you|we|they)['’]ve";
    let link = "if|when|because|that|but|while|until|whether";
    let near = "of|in|on|at|for|with|from|by|to|about|like|into|and|be|as|all|some|one|than";
    FancyRegex::new(&format!(
        "(?<!{EDGE})((?:{who}|{verb}|{short}|{link}|{near})(?: {EDGE}++){{0,2}}? (?:the|an?|my|your|our|their)\
        |(?:{link}) (?:{who})|(?:kind|sort|a lot) of\
        |((?:(?:and|but|so|{link}) )?(?:{who})(?: (?:{verb}))? (?:{verb}|just|not)\
        |(?:{short}) (?:just|not)|(?:{verb}) (?:{who})|i (?:think|guess)))(?: \\1)+(?= {WORD})"
    ))
    .unwrap()
});
static CUT_OFF: LazyLock<FancyRegex> = LazyLock::new(|| {
    let before = "the|a|my|your|our|their|this|to|and|but|so|i|you|we|they|he|she|it|not";
    FancyRegex::new(&format!(
        r"(?<!\S)(?:((?i:{before}) )([blmsw]) (?:\2 )*(?=\2[a-z])|(?:th )+(?=th[a-z]))"
    ))
    .unwrap()
});
const CLAUSE_OPENERS: &str = "what whatever who whoever which whichever that if as when whenever where wherever how however than all everything anything there here though although since once until unless while whether before after of in on at for with from by to about like into way";
const BEFORE_NAMES: &str = "on in to from with by at for about of over through into via using under without between like a an the my your our their";
const FUNCTION_WORDS: &str = "and or his her its this that these those it i you he she we they me us him them up out off down what who how why when where if so not no be been let is are was were do does did has have had can could will would should";
const BEFORE_NOUNS: &str = "a an any some no very so too more most less";
const DETERMINERS: &str = "the my your our their his her its this that these those";
const QUESTION_WORDS: &str = "what how which whose where who";
static HORIZONTAL_SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[ \t]+").unwrap());
static NOISE_TAGS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)<unk>|\[(?:blank_audio|silence|noise|music|inaudible|applause)\]").unwrap()
});
static PUNCTUATION_SPACES: LazyLock<FancyRegex> =
    LazyLock::new(|| FancyRegex::new(r" +([,;:!?]|\.(?![\p{L}\p{N}]))").unwrap());
static EMPTY_SENTENCE: LazyLock<FancyRegex> =
    LazyLock::new(|| FancyRegex::new(r"(?<!\.)([.!?])(?: ?\.| [!?])(?![.\p{L}\p{N}])").unwrap());

pub(crate) fn corrections(value: &str) -> Result<Vec<(String, String)>> {
    ensure!(
        value.chars().count() <= 33_000,
        "Correction list is too long"
    );
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for (line_number, line) in split_lines(value).enumerate() {
        if line.trim_matches(whitespace).is_empty() {
            continue;
        }
        let number = line_number + 1;
        let message = || {
            format!(
                "Line {number} of your corrections is not complete. Write it like: open ai => OpenAI"
            )
        };
        let (source, target) = line.split_once("=>").with_context(message)?;
        let source = normalize_spaces(source);
        let target = normalize_spaces(target);
        ensure!(
            !target.is_empty() && WORD_CHAR.is_match(&source),
            "{}",
            message()
        );
        ensure!(
            source.chars().count() <= 160
                && target.chars().count() <= 160
                && !line.bytes().any(|byte| byte < 32),
            "Correction line {number} is too long or contains control characters",
        );
        let key = casefold(&source);
        ensure!(
            seen.insert(key.clone()),
            "Duplicate correction on line {number}"
        );
        result.push((key, target));
    }
    ensure!(result.len() <= 100, "Use at most 100 correction rules");
    Ok(result)
}

pub(crate) fn pattern<'a>(values: impl Iterator<Item = &'a str>) -> Option<String> {
    let mut values: Vec<_> = values.collect();
    if values.is_empty() {
        return None;
    }
    values.sort_by_key(|value| std::cmp::Reverse(value.chars().count()));
    let choices: Vec<_> = values
        .iter()
        .map(|value| {
            let mut choice = String::new();
            for literal in value.chars() {
                match literal {
                    ' ' => {
                        choice.push_str(SPACE);
                        choice.push('+');
                    }
                    // Python's IGNORECASE puts all four forms of I in the same class.
                    'i' | 'I' | 'İ' | 'ı' => choice.push_str("[iIİı]"),
                    _ => choice.push_str(&regex::escape(literal.encode_utf8(&mut [0; 4]))),
                }
            }
            choice
        })
        .collect();
    Some(format!(r"(?<!{EDGE})(?i:{})(?!{EDGE})", choices.join("|")))
}

fn edit_matches(
    text: &str,
    pattern: &FancyRegex,
    mut replace: impl FnMut(&str, &mut String) -> Result<()>,
) -> Result<String> {
    let mut result = String::with_capacity(text.len());
    let mut end = 0;
    for matched in pattern.find_iter(text) {
        let matched = matched?;
        result.push_str(&text[end..matched.start()]);
        replace(matched.as_str(), &mut result)?;
        end = matched.end();
    }
    result.push_str(&text[end..]);
    Ok(result)
}

struct Replacements {
    pattern: FancyRegex,
    values: HashMap<String, String>,
    everyday: HashMap<String, bool>,
    learned: bool,
}

impl Replacements {
    fn new(pairs: &[(String, String)], learned: bool) -> Result<Option<Self>> {
        let Some(mut pattern) = pattern(pairs.iter().map(|(key, _)| key.as_str())) else {
            return Ok(None);
        };
        if learned {
            let words = pattern.replace(SPACE, r"[ \t]");
            pattern = format!(r"(?<![/@\\.]){words}(?![/@\\]|\.{WORD}|[^“”\n]*”)");
        }
        let everyday = if learned {
            let known = crate::learned::known_words();
            let phrases = pairs
                .iter()
                .filter(|(heard, word)| !word.contains(' ') && all_known(heard.split(' '), &known));
            phrases
                .map(|(heard, _)| (heard.clone(), heard.split(' ').any(is_function_word)))
                .collect()
        } else {
            HashMap::new()
        };
        Ok(Some(Self {
            pattern: FancyRegex::new(&pattern)?,
            values: pairs.iter().cloned().collect(),
            everyday,
            learned,
        }))
    }

    fn apply(&self, text: &str) -> Result<String> {
        edit_matches(text, &self.pattern, |matched, output| {
            let key = casefold(&normalize_spaces(matched));
            let value = self
                .values
                .get(key.as_str())
                .map_or(matched, String::as_str);
            let before = output.trim_end_matches(' ');
            let beside = before.rsplit(whitespace).next().map(str::to_lowercase);
            let after = |list: &str| {
                let beside = beside.as_deref();
                list.split(' ').any(|word| beside == Some(word))
            };
            if self.everyday.get(&key).is_some_and(|loose| {
                if *loose {
                    !after(BEFORE_NAMES)
                } else {
                    after(BEFORE_NOUNS)
                        || after(DETERMINERS) && key.split([' ', '-']).all(is_common_word)
                }
            }) {
                output.push_str(matched);
                return Ok(());
            }
            let same_start = value
                .split_once(' ')
                .is_some_and(|(first, _)| key.starts_with(&format!("{first} ")));
            if (self.learned || same_start)
                && (before.is_empty() || before.ends_with(['.', '!', '?', '\n']))
                && matched.starts_with(char::is_uppercase)
                && !value.contains(char::is_uppercase)
            {
                output.push_str(&uppercase_first(value));
            } else {
                output.push_str(value);
            }
            Ok(())
        })
    }
}

fn matches_char(pattern: &Regex, character: char) -> bool {
    pattern.is_match(character.encode_utf8(&mut [0; 4]))
}

fn alnum(character: char) -> bool {
    character.is_ascii_alphanumeric() || !character.is_ascii() && matches_char(&ALNUM, character)
}

pub(crate) fn key(word: &str) -> String {
    casefold(word)
        .chars()
        .filter(|&character| alnum(character))
        .collect()
}

fn sound_code(letter: u8) -> u8 {
    match letter.to_ascii_lowercase() {
        b'b' | b'f' | b'p' | b'v' => b'1',
        b'c' | b'g' | b'j' | b'k' | b'q' | b's' | b'x' | b'z' => b'2',
        b'd' | b't' => b'3',
        b'l' => b'4',
        b'm' | b'n' => b'5',
        b'r' => b'6',
        _ => 0,
    }
}

pub(crate) fn sound_codes(word: &str) -> Vec<u8> {
    let mut previous = 0;
    let mut result = Vec::new();
    for letter in word.bytes() {
        let current = sound_code(letter);
        if current != 0 && current != previous {
            result.push(current);
        }
        if !matches!(letter, b'h' | b'w') {
            previous = current;
        }
    }
    result
}

fn soundex(word: &str) -> [u8; 4] {
    let first = word.as_bytes()[0];
    let mut result = [first.to_ascii_uppercase(), b'0', b'0', b'0'];
    let codes = sound_codes(word);
    let rest = codes.iter().skip(usize::from(sound_code(first) != 0));
    for (slot, code) in result[1..].iter_mut().zip(rest) {
        *slot = *code;
    }
    result
}

pub(crate) fn distance(first: &str, second: &str) -> usize {
    let mut row: Vec<_> = (0..=second.len()).collect();
    for (index, left) in first.bytes().enumerate() {
        let mut diagonal = row[0];
        row[0] = index + 1;
        for (column, right) in second.bytes().enumerate() {
            let above = row[column + 1];
            row[column + 1] = (above + 1)
                .min(row[column] + 1)
                .min(diagonal + usize::from(left != right));
            diagonal = above;
        }
    }
    row[second.len()]
}

struct FuzzyKey<'a> {
    key: String,
    word: &'a str,
    sound: Option<[u8; 4]>,
}

pub(crate) fn is_common_word(word: &str) -> bool {
    COMMON_WORDS.contains(word.to_lowercase().as_str())
}

pub(crate) fn is_small_word(word: &str) -> bool {
    let words = include_str!("../assets/common_words.txt").lines();
    words.take(300).any(|small| small == word)
}

pub(crate) fn is_function_word(word: &str) -> bool {
    let word = word.split(['\'', '’']).next();
    let mut words = BEFORE_NAMES.split(' ').chain(FUNCTION_WORDS.split(' '));
    words.any(|small| Some(small) == word)
}

fn all_known<'a>(mut words: impl Iterator<Item = &'a str>, known: &str) -> bool {
    words.all(|word| {
        word.split('-').all(|part| {
            let stem = part.split(['\'', '’']).find(|stem| stem.contains(alnum));
            stem.is_none_or(|stem| known.contains(&format!("\n{}\n", key(stem))))
        })
    })
}

fn fuzzy_keys<'a>(vocabulary: impl Iterator<Item = &'a (String, String)>) -> Vec<FuzzyKey<'a>> {
    let mut keys = Vec::new();
    for (heard, word) in vocabulary {
        if edges(word) != ("", "") {
            continue;
        }
        let first = key(word);
        let expanded = key(&word.replace('&', " and "));
        let alternate = (expanded != first).then_some(expanded);
        let heard = Some(key(heard)).filter(|heard| *heard != first);
        for value in [Some(first), alternate, heard].into_iter().flatten() {
            if value.len() >= 3 && value.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
                keys.push(FuzzyKey {
                    sound: value
                        .bytes()
                        .all(|byte| byte.is_ascii_alphabetic())
                        .then(|| soundex(&value)),
                    key: value,
                    word,
                });
            }
        }
    }
    keys
}

fn consonants(value: &str) -> String {
    let mut result = String::new();
    let mut letters = value.chars().peekable();
    while let Some(letter) = letters.next() {
        let soft = letter == 'c' && letters.peek().is_some_and(|next| "eiy".contains(*next));
        let letter = if soft { 's' } else { letter };
        if !"aeiouhw".contains(letter) && !result.ends_with(letter) {
            result.push(letter);
        }
    }
    result
}

fn closest<'a>(
    candidate: &str,
    keys: &'a [FuzzyKey<'a>],
    tolerance: f64,
) -> Option<(&'a str, f64)> {
    if candidate.is_empty() || candidate.len() > 50 || !candidate.is_ascii() {
        return None;
    }
    let exact: HashSet<_> = keys
        .iter()
        .filter(|key| key.key == candidate)
        .map(|key| key.word)
        .collect();
    if !exact.is_empty() {
        return (exact.len() == 1).then(|| (*exact.iter().next().unwrap(), 0.0));
    }
    if candidate.len() <= 5
        || COMMON_WORDS.contains(candidate)
        || candidate
            .strip_suffix('s')
            .is_some_and(|stem| keys.iter().any(|key| key.key == stem))
    {
        return None;
    }
    let sound = candidate
        .bytes()
        .all(|byte| byte.is_ascii_alphabetic())
        .then(|| soundex(candidate));
    let mut matches = HashMap::new();
    for key in keys {
        let longest = candidate.len().max(key.key.len());
        if key.key.len() <= 5
            || candidate.len().abs_diff(key.key.len()) as f64 > (longest as f64 * 0.25).max(2.0)
        {
            continue;
        }
        let score = distance(candidate, &key.key) as f64 / longest as f64;
        let same_sound = sound.is_some() && sound == key.sound;
        let name_match =
            same_sound && consonants(candidate) == consonants(&key.key) && score <= 0.6;
        if score <= tolerance || same_sound && score <= 0.25 || name_match {
            matches
                .entry(key.word)
                .and_modify(|value: &mut f64| *value = value.min(score))
                .or_insert(score);
        }
    }
    (matches.len() == 1).then(|| matches.into_iter().next().unwrap())
}

pub(crate) fn edges(word: &str) -> (&str, &str) {
    let first = word.trim_start_matches(|character| !alnum(character));
    let last = first.trim_end_matches(|character| !alnum(character));
    (&word[..word.len() - first.len()], &first[last.len()..])
}

fn cased(original: &str, replacement: &str) -> String {
    let mut letters = original
        .chars()
        .filter(|&character| matches_char(&LETTER, character));
    if letters.next().is_some_and(char::is_uppercase) {
        if letters.clone().next().is_some() && letters.all(|character| character.is_uppercase()) {
            return replacement.to_uppercase();
        }
        return uppercase_first(replacement);
    }
    replacement.to_owned()
}

fn near_misses(
    text: &str,
    keys: &[FuzzyKey<'_>],
    tolerance: f64,
    allowed: Option<&HashSet<String>>,
    reserved: Option<&HashSet<String>>,
) -> String {
    if keys.is_empty() {
        return text.to_owned();
    }
    let words: Vec<_> = text
        .split(whitespace)
        .filter(|word| !word.is_empty())
        .collect();
    let word_keys: Vec<_> = words.iter().map(|word| key(word)).collect();
    let word_edges: Vec<_> = words.iter().map(|word| edges(word)).collect();
    let known = std::cell::OnceCell::new();
    let mut result = String::with_capacity(text.len());
    let mut index = 0;
    while index < words.len() {
        let mut best = None;
        let mut best_score = f64::INFINITY;
        for size in (1..=3.min(words.len() - index)).rev() {
            let end = index + size;
            if word_edges[index..end - 1]
                .iter()
                .any(|(_, trailing)| !trailing.is_empty())
            {
                continue;
            }
            if (index..end).any(|at| {
                let tail = words[at].len() - word_edges[at].1.len();
                words[at].contains(['@', '/', '\\'])
                    || reserved.is_some()
                        && !words[at][word_edges[at].0.len()..tail].chars().all(alnum)
                    || word_keys[at].is_empty()
                        && (at == index || at == end - 1 || words[at] != "&")
            }) {
                continue;
            }
            if allowed.is_some_and(|allowed| {
                word_keys[index..end]
                    .iter()
                    .any(|word| !allowed.contains(word))
            }) || reserved.is_some_and(|reserved| {
                word_keys[index..end]
                    .iter()
                    .any(|word| reserved.contains(word))
            }) {
                continue;
            }
            let candidate = word_keys[index..end].concat();
            let exact = keys.iter().any(|key| key.key == candidate);
            let ordinary_phrase = size > 1
                && word_keys[index..end]
                    .iter()
                    .all(|word| word.len() > 1 || matches!(word.as_str(), "a" | "i"))
                && word_keys[index..end]
                    .iter()
                    .any(|word| COMMON_WORDS.contains(word.as_str()));
            if ordinary_phrase && !exact {
                continue;
            }
            if let Some((word, score)) = closest(&candidate, keys, tolerance)
                && score < best_score
                && (score == 0.0 && reserved.is_none() || {
                    let known = known.get_or_init(crate::learned::known_words);
                    !known.contains(&format!("\n{candidate}\n"))
                        && (reserved.is_none()
                            || !all_known(words[index..end].iter().copied(), known))
                })
            {
                best = Some((end, word));
                best_score = score;
            }
        }
        if index != 0 {
            result.push(' ');
        }
        if let Some((end, replacement)) = best {
            result.push_str(word_edges[index].0);
            let inside = index > 0 && !word_edges[index - 1].1.contains(['.', '!', '?']);
            if reserved.is_some() && inside {
                result.push_str(replacement);
            } else {
                result.push_str(&cased(words[index], replacement));
            }
            result.push_str(word_edges[end - 1].1);
            index = end;
        } else {
            result.push_str(words[index]);
            index += 1;
        }
    }
    result
}

fn remove_repetitions(
    text: &str,
    repeated: &FancyRegex,
    vocabulary: &[(String, String)],
) -> Result<String> {
    let mut lowered = String::with_capacity(text.len());
    let mut offsets = Vec::with_capacity(text.len() + 1);
    for (offset, character) in text.char_indices() {
        let lower = character.to_lowercase().next().unwrap();
        lowered.push(lower);
        offsets.extend(std::iter::repeat_n(offset, lower.len_utf8()));
    }
    offsets.push(text.len());
    let mut output = String::with_capacity(text.len());
    let mut end = 0;
    for captures in repeated.captures_iter(&lowered) {
        let captures = captures?;
        let repetition = captures.get(0).unwrap();
        let first_word = captures.get(1).unwrap();
        let original = &text[offsets[first_word.start()]..offsets[first_word.end()]];
        let before = text[..offsets[first_word.start()]].trim_end();
        let again = text[offsets[first_word.end()]..].trim_start_matches(whitespace);
        let name = original.starts_with(char::is_uppercase)
            && again.starts_with(char::is_uppercase)
            && original
                .chars()
                .nth(1)
                .is_some_and(|second| !"'’ ".contains(second))
            && !before.is_empty()
            && !before.ends_with(['.', '!', '?']);
        let listed = |list: &str, reach| {
            let mut words = before.split_whitespace().rev().take(reach);
            words.any(|word| list.split(' ').any(|item| word.eq_ignore_ascii_case(item)))
        };
        let clause = captures.get(2).is_some()
            && (again.starts_with(char::is_uppercase)
                && !["I ", "I'", "I’"]
                    .iter()
                    .any(|start| again.starts_with(start))
                || listed(CLAUSE_OPENERS, 1)
                || listed(QUESTION_WORDS, 4));
        let saved = vocabulary
            .iter()
            .any(|(term, _)| term == first_word.as_str());
        if name && !saved || clause || crate::restarts::legitimate_double(first_word.as_str()) {
            continue;
        }
        output.push_str(&text[end..offsets[repetition.start()]]);
        output.push_str(original);
        end = offsets[repetition.end()];
    }
    output.push_str(&text[end..]);
    Ok(output)
}

fn said_once<'a>(text: &'a str, vocabulary: &[(String, String)]) -> Cow<'a, str> {
    let bare = |word: &str| casefold(word.trim_matches(['.', ',', '!', '?']));
    let words: Vec<_> = text
        .split(whitespace)
        .filter(|word| !bare(word).is_empty())
        .collect();
    let repeated = vocabulary.iter().find_map(|(term, _)| {
        let (size, term) = (term.split(' ').count(), bare(term));
        let mut said = words.chunks(size).map(|part| bare(&part.join(" ")));
        (words.len() > size
            && !crate::restarts::legitimate_double(&term)
            && said.all(|part| part == term))
        .then(|| words[words.len() - size..].join(" "))
    });
    repeated.map_or(Cow::Borrowed(text), Cow::Owned)
}

struct Compiled {
    blocked: Vec<String>,
    vocabulary_rules: Option<Replacements>,
    replacements: Option<Replacements>,
    learned_rules: Option<Replacements>,
    spelled: Option<FancyRegex>,
    reserved: HashSet<String>,
    filters: Option<FancyRegex>,
}

type CompiledKey = (String, String, String, bool, bool, Vec<(String, String)>);

fn compiled(
    values: &Config,
    vocabulary: &[(String, String)],
    learned: &[(String, String)],
) -> Result<Arc<Compiled>> {
    static CACHE: Mutex<Option<(CompiledKey, Arc<Compiled>)>> = Mutex::new(None);
    let key = (
        values.prompt.clone(),
        values.corrections.clone(),
        values.blocked_words.clone(),
        values.auto_correct,
        values.filter_words,
        learned.to_vec(),
    );
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((cached, compiled)) = &*cache
        && *cached == key
    {
        return Ok(compiled.clone());
    }
    let rules = corrections(&values.corrections)?;
    let blocked = terms(&values.blocked_words)?;
    let vocabulary_rules = values
        .auto_correct
        .then(|| Replacements::new(vocabulary, false))
        .transpose()?
        .flatten();
    let replacements = values
        .auto_correct
        .then(|| Replacements::new(&rules, false))
        .transpose()?
        .flatten();
    let learned_rules = values
        .auto_correct
        .then(|| {
            let rules = learned.iter().filter(|(heard, word)| heard != word);
            Replacements::new(&rules.cloned().collect::<Vec<_>>(), true)
        })
        .transpose()?
        .flatten();
    let spelled = rules.iter().chain(vocabulary).map(|(key, _)| key.as_str());
    let spelled = spelled.filter(|key| {
        let mut words = key.split(|character: char| !character.is_alphanumeric());
        values.auto_correct && words.any(|word| crate::itn::number_words().contains(word))
    });
    let spelled = match pattern(spelled) {
        Some(pattern) => Some(FancyRegex::new(&pattern)?),
        None => None,
    };
    let filters = if values.filter_words
        && let Some(pattern) = pattern(blocked.iter().map(String::as_str))
    {
        Some(FancyRegex::new(&format!(
            r"(?:,{SPACE}*)?{pattern}(?:{SPACE}*[,;:])?"
        ))?)
    } else {
        None
    };
    let written = rules.iter().chain(vocabulary).chain(learned);
    let reserved = written.flat_map(|(_, text)| text.split(whitespace).map(crate::cleanup::key));
    let compiled = Arc::new(Compiled {
        reserved: reserved.collect(),
        blocked,
        vocabulary_rules,
        replacements,
        learned_rules,
        spelled,
        filters,
    });
    *cache = Some((key, compiled.clone()));
    Ok(compiled)
}

pub fn process(text: &str, values: &Config) -> Result<String> {
    process_with_confidence(text, values, &[], &[])
}

pub fn process_with_confidence(
    text: &str,
    values: &Config,
    words: &[crate::backend::WordConfidence],
    learned: &[(String, String)],
) -> Result<String> {
    if values.spoken_commands
        && let Some(command) = crate::text_processing::whole_command(text)
    {
        return Ok(command.into());
    }
    let mut confidence = HashMap::<String, bool>::new();
    if values.confidence_filtering
        && text
            .split(whitespace)
            .map(key)
            .filter(|word| !word.is_empty())
            .eq(words
                .iter()
                .map(|word| key(&word.text))
                .filter(|word| !word.is_empty()))
    {
        for word in words {
            let low = word.min_log_probability.is_finite()
                && word.min_log_probability < values.confidence_threshold;
            confidence
                .entry(key(&word.text))
                .and_modify(|allowed| *allowed &= low)
                .or_insert(low);
        }
    }
    let allowed: HashSet<String> = confidence
        .into_iter()
        .filter_map(|(word, low)| low.then_some(word))
        .collect();
    let allowed = values.confidence_filtering.then_some(&allowed);
    let vocabulary: Vec<_> = terms(&values.prompt)?
        .into_iter()
        .map(|term| (casefold(&term), term))
        .collect();
    if !text.chars().any(alnum) {
        return Ok(String::new());
    }
    let boosted = if values.vocabulary_boosting {
        &vocabulary[..]
    } else {
        &[]
    };
    let once = values.remove_repetitions.then(|| said_once(text, boosted));
    let text = once.as_deref().unwrap_or(text);
    let compiled = compiled(values, &vocabulary, learned)?;
    let Compiled {
        blocked,
        vocabulary_rules,
        replacements,
        learned_rules,
        spelled,
        reserved,
        filters,
    } = &*compiled;
    let fuzzy = values
        .fuzzy_vocabulary
        .then(|| fuzzy_keys(vocabulary.iter()));
    let names = learned
        .iter()
        .filter(|(heard, word)| heard != word && !word.contains(' '));
    let fuzzy_learned = values.auto_correct.then(|| fuzzy_keys(names));
    let preserve = |matched: &str| {
        let word = matched.trim_matches([' ', ',', ';', ':']);
        let mut uppercase = false;
        word.chars().all(|character| {
            uppercase |= character.is_uppercase();
            !character.is_lowercase() && !matches_char(&TITLECASE, character)
        }) && uppercase
            && word.chars().count() > 1
            && !blocked.iter().any(|item| item == word)
    };
    let mut removed = false;
    let mut plain = |segment: &str| -> Result<String> {
        let body = segment.trim_matches(whitespace);
        let start = segment.len() - segment.trim_start_matches(whitespace).len();
        let mut text = NOISE_TAGS.replace_all(body, " ").into_owned();
        if values.remove_restarts {
            text = crate::restarts::collapse_restarts(&text);
        }
        if values.spoken_commands {
            text = crate::text_processing::spoken_punctuation(&text);
        }
        let number = |word: Option<&str>| {
            word.is_some_and(|word| {
                crate::itn::number_words().contains(
                    word.trim_matches(|character: char| !character.is_alphanumeric())
                        .to_lowercase()
                        .as_str(),
                )
            })
        };
        if values.format_numbers
            && let Some(filters) = &filters
        {
            let mut kept = String::with_capacity(text.len());
            let mut end = 0;
            for matched in filters.find_iter(&text) {
                let matched = matched?;
                if number(text[..matched.start()].split_whitespace().next_back())
                    && number(text[matched.end()..].split_whitespace().next())
                    && !preserve(matched.as_str())
                {
                    kept.push_str(&text[end..matched.start()]);
                    kept.push(' ');
                    end = matched.end();
                    removed = true;
                }
            }
            kept.push_str(&text[end..]);
            text = kept;
        }
        if values.format_numbers {
            let mut written = String::with_capacity(text.len());
            let mut end = 0;
            for matched in spelled.iter().flat_map(|spelled| spelled.find_iter(&text)) {
                let matched = matched?;
                let mut before = text[..matched.start()].split_whitespace().rev();
                let mut after = text[matched.end()..].split_whitespace();
                let mut inside = matched.as_str().split_whitespace();
                if number(inside.clone().next())
                    && number(before.find(|word| !matches!(*word, "and" | "point")))
                    || number(inside.next_back()) && number(after.find(|word| *word != "point"))
                {
                    continue;
                }
                written.push_str(&crate::itn::apply(&text[end..matched.start()]));
                written.push_str(matched.as_str());
                end = matched.end();
            }
            written.push_str(&crate::itn::apply(&text[end..]));
            text = written;
        }
        if let Some(replacements) = &vocabulary_rules {
            text = replacements.apply(&text)?;
        }
        if let Some(replacements) = &replacements {
            text = replacements.apply(&text)?;
        }
        if let Some(replacements) = &learned_rules {
            text = replacements.apply(&text)?;
        }
        for (keys, reserved) in [(&fuzzy, None), (&fuzzy_learned, Some(reserved))] {
            let Some(keys) = keys else { continue };
            let quoted = reserved.is_some() && text.contains(['“', '”']);
            if keys.is_empty() || quoted || text.trim_matches(whitespace).is_empty() {
                continue;
            }
            let trimmed_start = text.trim_start_matches(whitespace);
            let trimmed = trimmed_start.trim_end_matches(whitespace);
            let start = text.len() - trimmed_start.len();
            let matched = near_misses(trimmed, keys, values.fuzzy_tolerance, allowed, reserved);
            text.replace_range(start..start + trimmed.len(), &matched);
        }
        if values.spoken_commands {
            text = crate::text_processing::spoken_punctuation(&text);
        }
        if let Some(filters) = &filters {
            text = edit_matches(&text, filters, |matched, output| {
                if preserve(matched) {
                    output.push_str(matched);
                } else {
                    removed = true;
                    output.push(' ');
                }
                Ok(())
            })?;
        }
        if values.remove_repetitions {
            let spaced = HORIZONTAL_SPACES.replace_all(&text, " ");
            text =
                remove_repetitions(&CUT_OFF.try_replacen(&spaced, 0, "$1")?, &REPEATED, boosted)?;
            text = remove_repetitions(&text, &REPEATED_PHRASE, &[])?;
        }
        let text = format!(
            "{}{text}{}",
            &segment[..start],
            &segment[start + body.len()..]
        );
        let text = HORIZONTAL_SPACES.replace_all(&text, " ");
        let text = if removed {
            EMPTY_SENTENCE.try_replacen(&text, 0, "$1")?
        } else {
            text
        };
        Ok(PUNCTUATION_SPACES
            .try_replacen(&text, 0, "$1")?
            .into_owned())
    };

    let mut result = String::with_capacity(text.len());
    let mut end = 0;
    for protected in PROTECTED.find_iter(text) {
        let protected = protected?;
        result.push_str(&plain(&text[end..protected.start()])?);
        result.push_str(protected.as_str());
        end = protected.end();
    }
    result.push_str(&plain(&text[end..])?);
    let result = result.trim_matches(whitespace);
    let result = match result
        .strip_prefix([',', ';', ':'])
        .or_else(|| result.strip_prefix(". ").filter(|_| removed))
    {
        Some(rest) => rest.trim_start_matches(whitespace),
        None => result,
    };
    if !result.chars().any(alnum) || removed && !WORD_CHAR.is_match(result) {
        return Ok(String::new());
    }
    let result = result.to_owned();
    Ok(
        if values.capitalize_after_filler && removed || values.spoken_commands {
            crate::text_processing::capitalize_sentences(
                &result,
                &PROTECTED
                    .find_iter(&result)
                    .filter_map(|matched| {
                        matched.ok().map(|matched| (matched.start(), matched.end()))
                    })
                    .collect::<Vec<_>>(),
            )
        } else {
            result
        },
    )
}

#[cfg(test)]
mod product_tests {
    use super::*;
    #[test]
    fn optional_text_features_keep_protected_content_and_prose() {
        let values = Config {
            spoken_commands: true,
            format_numbers: true,
            remove_restarts: true,
            capitalize_after_filler: true,
            ..Config::default()
        };
        assert_eq!(process("new line.", &values).unwrap(), "\n");
        assert_eq!(process("comma.", &values).unwrap(), ",");
        assert_eq!(process("question mark.", &values).unwrap(), "?");
        for literal in [
            "`lower.case`",
            "\"don't change me.\"",
            "https://example.com",
        ] {
            assert_eq!(
                process(&format!("um, {literal}"), &values).unwrap(),
                literal
            );
        }
        assert_eq!(
            process("um, twenty five dollars comma, please", &values).unwrap(),
            "$25, please"
        );
        assert_eq!(
            process(
                "um, send it to `twenty five dollars` via https://example.com/comma",
                &values
            )
            .unwrap(),
            "Send it to `twenty five dollars` via https://example.com/comma"
        );
        assert_eq!(
            process("One of the things. No one knows.", &values).unwrap(),
            "One of the things. No one knows."
        );
    }
    #[test]
    fn compiled_patterns_follow_settings_changes() {
        let mut values = Config {
            corrections: "foo => bar".into(),
            ..Config::default()
        };
        assert_eq!(process("foo um", &values).unwrap(), "bar");
        values.corrections = "foo => baz".into();
        assert_eq!(process("foo um", &values).unwrap(), "baz");
        values.blocked_words = "baz".into();
        assert_eq!(process("foo um", &values).unwrap(), "um");
        values.filter_words = false;
        assert_eq!(process("foo um", &values).unwrap(), "baz um");
        values.prompt = "Kubernetes".into();
        assert_eq!(process("kubernetes", &values).unwrap(), "Kubernetes");
        values.auto_correct = false;
        assert_eq!(process("kubernetes", &values).unwrap(), "kubernetes");
    }
    #[test]
    fn a_corrected_phrase_keeps_its_sentence_capital() {
        let values = Config {
            corrections:
                "grammar collection => grammar correction\nopen ai => OpenAI\nnear e => niri".into(),
            ..Config::default()
        };
        for (text, wanted) in [
            ("Grammar collection works.", "Grammar correction works."),
            (
                "It works. Grammar collection too.",
                "It works. Grammar correction too.",
            ),
            (
                "The grammar collection works.",
                "The grammar correction works.",
            ),
            ("Near E works.", "niri works."),
            ("Open AI works.", "OpenAI works."),
            ("My stamp collection grew.", "My stamp collection grew."),
        ] {
            assert_eq!(process(text, &values).unwrap(), wanted);
        }
    }

    #[test]
    fn a_doubled_vocabulary_word_is_written_once() {
        let mut values = Config {
            prompt: "Niri, Hype Flow, Very, C, C++, C#".into(),
            vocabulary_boosting: true,
            ..Config::default()
        };
        for (text, wanted) in [
            ("Open Niri Niri Niri now.", "Open Niri now."),
            ("Open Niri Niri Niri.", "Open Niri."),
            ("Niri niri niri niri.", "Niri."),
            ("Niri. Niri.", "Niri."),
            ("Hype flow. Hype Flow.", "Hype Flow."),
            ("Very very very.", "Very Very Very."),
            ("C, C++, C#.", "C, C++, C#."),
            ("C++. C++.", "C++."),
            ("Ask Duran Duran now.", "Ask Duran Duran now."),
        ] {
            assert_eq!(process(text, &values).unwrap(), wanted);
        }
        values.remove_repetitions = false;
        assert_eq!(process("Niri. Niri.", &values).unwrap(), "Niri. Niri.");
        values.remove_repetitions = true;
        values.prompt = "Duran".into();
        values.vocabulary_boosting = false;
        let text = "Ask Duran Duran now.";
        assert_eq!(process(text, &values).unwrap(), text);
    }

    #[test]
    fn learned_rules_follow_user_rules_and_keep_protected_text() {
        let values = Config {
            corrections: "one => neerie".into(),
            ..Config::default()
        };
        let learned = [("neer e".into(), "niri".into())];
        let text = "Neer e, `neer e`, \"neer e\", https://neer.e/neer and one.";
        assert_eq!(
            process_with_confidence(text, &values, &[], &learned).unwrap(),
            "Niri, `neer e`, \"neer e\", https://neer.e/neer and neerie."
        );
        let learned = [("web hook".into(), "webhook".into())];
        for (text, wanted) in [
            (
                "It failed. Web hook is down.",
                "It failed. Webhook is down.",
            ),
            ("The Web hook is down.", "The webhook is down."),
        ] {
            assert_eq!(
                process_with_confidence(text, &values, &[], &learned).unwrap(),
                wanted
            );
        }
        let learned = [("neerie".into(), "niri".into())];
        for text in [
            "Open neerie.toml",
            "Ask @neerie",
            "See /home/neerie/notes",
            "Say “the neerie quote” aloud",
        ] {
            assert_eq!(
                process_with_confidence(text, &values, &[], &learned).unwrap(),
                text
            );
        }
    }
    #[test]
    fn confidence_only_permits_low_confidence_unambiguous_words() {
        let values = Config {
            prompt: "Sinead".into(),
            fuzzy_vocabulary: true,
            confidence_filtering: true,
            remove_repetitions: false,
            ..Config::default()
        };
        let mut word = crate::backend::WordConfidence {
            text: "Shunade".into(),
            min_log_probability: -0.1,
        };
        assert_eq!(
            process_with_confidence("Shunade", &values, &[word.clone()], &[]).unwrap(),
            "Shunade"
        );
        word.min_log_probability = -2.0;
        assert_eq!(
            process_with_confidence("Shunade Shunade", &values, std::slice::from_ref(&word), &[])
                .unwrap(),
            "Shunade Shunade"
        );
        assert_eq!(
            process_with_confidence("Shunade", &values, &[word], &[]).unwrap(),
            "Sinead"
        );
        assert_eq!(process("Shunade", &values).unwrap(), "Shunade");
    }
}
