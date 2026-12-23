use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashSet, VecDeque},
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io::{ErrorKind, Read},
    ops::Range,
    path::PathBuf,
    sync::{Mutex, MutexGuard, PoisonError},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::{
    cleanup::{corrections, distance, edges, is_common_word, is_small_word, key, sound_codes},
    config::{Config, stage_settings},
    itn::number_words,
    vocabulary::{casefold, split_lines, terms, whitespace},
};

const ENGLISH_WORDS: &[u8] = include_bytes!("../assets/english_words.txt.bz2");
const KNOWN_NAMES: &str = include_str!("../assets/known_names.txt");
const ENDINGS: [&str; 10] = ["", "s", "es", "d", "ed", "r", "er", "rs", "ers", "ing"];
const RECENT_DICTATIONS: usize = 5;
const WORD_VOTES: u32 = 2;
const RULE_VOTES: u32 = 3;
const VOTE_DAYS: u64 = 60;
const HEARD_FORMS: usize = 5;
const ALIGNMENT_LIMIT: usize = 2_000_000;
const BOOSTED_WORDS: usize = 10;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Term {
    pub word: String,
    votes: u32,
    last_day: u64,
    blocked: bool,
    heard: BTreeMap<String, u32>,
}

impl Term {
    fn active(&self) -> bool {
        !self.blocked
            && self.votes >= WORD_VOTES
            && (!self.phrase() || self.heard.values().any(|votes| *votes >= WORD_VOTES))
    }

    fn phrase(&self) -> bool {
        self.word.contains(' ')
    }

    fn rule_votes(&self) -> u32 {
        if self.phrase() {
            WORD_VOTES
        } else {
            RULE_VOTES
        }
    }

    pub fn heard_as(&self) -> Vec<&str> {
        self.heard
            .iter()
            .filter(|(_, votes)| self.active() && **votes >= self.rule_votes())
            .map(|(heard, _)| heard.as_str())
            .collect()
    }

    fn block(&mut self) {
        self.blocked = true;
        self.votes = 0;
        self.heard.clear();
    }
}

struct Dictation {
    raw: String,
    pasted: String,
    taught: bool,
}

#[derive(Default)]
struct Session {
    learning: bool,
    recent: VecDeque<Dictation>,
    seen: HashSet<u64>,
}

pub struct Learned {
    path: PathBuf,
    session: Mutex<Session>,
    terms: Mutex<Option<Vec<Term>>>,
}

type Span = (Range<usize>, Range<usize>);

struct Token<'a> {
    text: &'a str,
    key: String,
    starts: bool,
}

struct Fix {
    heard: Vec<String>,
    wanted: String,
    before: Option<String>,
    after: Option<String>,
    starts: bool,
    recased: bool,
}

struct Edit {
    score: usize,
    within: Range<usize>,
    kept: String,
    fixes: Vec<Fix>,
}

struct Lesson {
    heard: String,
    word: String,
    alike: bool,
    trusted: bool,
    teaches: bool,
    rule: bool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn digest(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

fn tokens(text: &str) -> Vec<Token<'_>> {
    let mut result = Vec::new();
    for line in split_lines(text) {
        let mut starts = true;
        for word in line.split(whitespace) {
            let (before, after) = edges(word);
            let text = &word[before.len()..word.len() - after.len()];
            if !text.is_empty() {
                result.push(Token {
                    text,
                    key: casefold(text),
                    starts,
                });
            }
            starts = text.is_empty() || after.contains(['.', '!', '?', ':']);
        }
    }
    result
}

fn phrase(tokens: &[Token<'_>]) -> String {
    tokens.iter().fold(" ".into(), |mut text, token| {
        text.push_str(&token.key);
        text.push(' ');
        text
    })
}

fn changed_spans(old: &[Token<'_>], new: &[Token<'_>]) -> (Range<usize>, Vec<Span>) {
    #[derive(Clone, Copy, PartialEq)]
    enum Step {
        Keep,
        Swap,
        Drop,
        Add,
    }
    let width = new.len() + 1;
    let mut cost = vec![0; width];
    let mut steps = vec![Step::Drop; old.len() * width];
    for (row, word) in old.iter().enumerate() {
        let mut diagonal = cost[0];
        cost[0] = row + 1;
        for column in 1..width {
            let same = word.key == new[column - 1].key;
            let swapped = diagonal + usize::from(!same);
            diagonal = cost[column];
            let best = swapped.min(diagonal + 1).min(cost[column - 1] + 1);
            steps[row * width + column] = if best == swapped {
                if same { Step::Keep } else { Step::Swap }
            } else if best == diagonal + 1 {
                Step::Drop
            } else {
                Step::Add
            };
            cost[column] = best;
        }
    }
    let last = (0..width).rev().min_by_key(|column| cost[*column]).unwrap();
    let (mut row, mut column) = (old.len(), last);
    let mut end = (row, column);
    let mut spans = Vec::new();
    while row > 0 {
        let step = steps[(row - 1) * width + column];
        if step == Step::Keep {
            if (row, column) != end {
                spans.push((row..end.0, column..end.1));
            }
            end = (row - 1, column - 1);
        }
        row -= usize::from(step != Step::Add);
        column -= usize::from(step != Step::Drop);
    }
    if (row, column) != end {
        spans.push((row..end.0, column..end.1));
    }
    (column..last, spans)
}

fn compare(pasted: &str, copied: &[Token<'_>]) -> Option<Edit> {
    let old = tokens(pasted);
    if old.len() * copied.len() > ALIGNMENT_LIMIT {
        return None;
    }
    let (within, spans) = changed_spans(&old, copied);
    let changed: usize = spans.iter().map(|(heard, _)| heard.len()).sum();
    let kept = old.len() - changed;
    let replaced = spans
        .iter()
        .filter(|(heard, wanted)| !heard.is_empty() && !wanted.is_empty())
        .count();
    if kept < 3 || kept * 4 < (kept + spans.len()) * 3 || replaced > 2 {
        return None;
    }
    let mut text = String::new();
    let mut fixes = Vec::new();
    let mut end = old.len();
    for (heard, wanted) in spans {
        text = format!("{}|{text}", phrase(&old[heard.end..end]));
        end = heard.start;
        let whole = (heard.start > 0 || wanted.start == 0)
            && (heard.end < old.len() || wanted.end == copied.len());
        if whole && (1..=3).contains(&heard.len()) && (1..=3).contains(&wanted.len()) {
            let starts = copied[wanted.start].starts;
            let recased = heard.start > 0
                && old[heard.start - 1].text != copied[wanted.start - 1].text
                || heard.end < old.len() && old[heard.end].text != copied[wanted.end].text;
            let wanted: Vec<_> = copied[wanted].iter().map(|token| token.text).collect();
            let beside = |index: usize, joins: bool| {
                old.get(index)
                    .filter(|token| joins && token.text.len() > 2 && plain(token.text))
                    .filter(|token| !is_small_word(&token.key))
                    .map(|token| token.key.clone())
            };
            let after = heard.end < old.len() && !old[heard.end].starts;
            fixes.push(Fix {
                before: beside(heard.start.wrapping_sub(1), !old[heard.start].starts),
                after: beside(heard.end, after),
                heard: old[heard].iter().map(|token| token.key.clone()).collect(),
                wanted: wanted.join(" "),
                starts,
                recased,
            });
        }
    }
    Some(Edit {
        score: kept * 1000 / (kept + replaced),
        within,
        kept: format!("{}|{text}", phrase(&old[..end])),
        fixes,
    })
}

fn sounds_like(heard: &str, wanted: &str) -> bool {
    let score = distance(heard, wanted) as f64 / heard.len().max(wanted.len()) as f64;
    score <= 0.25 || score <= 0.6 && sound_codes(heard) == sound_codes(wanted)
}

fn inflected(heard: &str, wanted: &str) -> bool {
    let pairs = heard.bytes().zip(wanted.bytes());
    let stem = pairs.take_while(|(left, right)| left == right).count();
    stem >= 3
        && heard.as_bytes().last() != wanted.as_bytes().last()
        && [heard, wanted].iter().all(|word| {
            word.get(stem..)
                .is_some_and(|ending| ENDINGS.contains(&ending))
        })
}

fn is_form(heard: &str, wanted: &str) -> bool {
    heard.starts_with(wanted)
        || heard.ends_with(wanted)
        || wanted.starts_with(heard)
        || wanted.ends_with(heard)
        || inflected(heard, wanted)
}

fn joined(words: &[String]) -> String {
    words.iter().map(|word| key(word)).collect()
}

fn without_neighbours<'a>(mut heard: &'a [String], target: &str) -> &'a [String] {
    while let [first, .., last] = heard {
        let score = distance(&joined(heard), target);
        let shorter = [(first, &heard[1..]), (last, &heard[..heard.len() - 1])];
        let Some((_, rest)) = shorter
            .into_iter()
            .find(|(edge, rest)| is_common_word(edge) && distance(&joined(rest), target) < score)
        else {
            break;
        };
        heard = rest;
    }
    heard
}

fn plain(word: &str) -> bool {
    word.bytes().all(|byte| byte.is_ascii_lowercase())
}

fn phrase_lessons(raw: &str, fix: &Fix) -> Result<Vec<Lesson>> {
    let ([heard], wanted) = (&fix.heard[..], &fix.wanted) else {
        return Ok(Vec::new());
    };
    let everyday = [heard, wanted].iter().all(|word| {
        word.len() > 2 && plain(word) && !is_small_word(word) && !number_words().contains(&***word)
    });
    let same_start = heard.as_bytes()[0] == wanted.as_bytes().first().copied().unwrap_or_default()
        || sound_codes(heard) == sound_codes(wanted);
    if !everyday || !same_start || !sounds_like(heard, wanted) || is_form(heard, wanted) {
        return Ok(Vec::new());
    }
    let english = english_words()?;
    let listed = |word: &str| is_common_word(word) || english.contains(&format!("\n{word}\n"));
    if !listed(heard) || !listed(wanted) {
        return Ok(Vec::new());
    }
    let before = fix
        .before
        .iter()
        .map(|word| (format!("{word} {heard}"), format!("{word} {wanted}")));
    let after = fix
        .after
        .iter()
        .map(|word| (format!("{heard} {word}"), format!("{wanted} {word}")));
    Ok(before
        .chain(after)
        .filter(|(_, word)| word.len() <= 40)
        .map(|(heard, word)| {
            let said = raw.contains(&format!(" {heard} "));
            Lesson {
                heard,
                word,
                alike: true,
                trusted: true,
                teaches: said,
                rule: said,
            }
        })
        .collect())
}

fn english_words() -> Result<String> {
    let mut words = String::from("\n");
    bzip2::read::BzDecoder::new(ENGLISH_WORDS)
        .read_to_string(&mut words)
        .context("Read English word list")?;
    Ok(words)
}

pub(crate) fn known_words() -> String {
    english_words()
        .map(|english| format!("{english}{KNOWN_NAMES}").to_ascii_lowercase())
        .unwrap_or_default()
}

fn lesson(raw: &str, fix: &Fix) -> Result<Lesson> {
    let wanted = &fix.wanted;
    let target = key(wanted);
    let words = without_neighbours(&fix.heard, &target);
    let heard = joined(words);
    let spoken = words.join(" ");
    let plain_capital = fix.starts && !wanted.chars().skip(1).any(char::is_uppercase);
    let trusted = !fix.recased && !plain_capital;
    let word = if trusted {
        wanted.clone()
    } else {
        wanted.to_lowercase()
    };
    let alike = sounds_like(&heard, &target);
    let form = words.len() == 1 && is_form(&heard, &target);
    let mut teaches = alike
        && !form
        && (3..=40).contains(&wanted.len())
        && wanted
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        && target.contains(['a', 'e', 'i', 'o', 'u', 'y'])
        && heard.is_ascii()
        && raw.contains(&format!(" {spoken} "))
        && !is_common_word(&word);
    let mut rule = false;
    if teaches {
        let english = english_words()?;
        let known = format!("{english}{KNOWN_NAMES}").to_ascii_lowercase();
        let listed = |list: &str, word: &str| list.contains(&format!("\n{word}\n"));
        let unknown = words.iter().any(|word| {
            word.bytes().all(|byte| byte.is_ascii_alphabetic()) && !listed(&known, word)
        });
        let misheard = unknown || words.len() > 1 && heard == target;
        let lower = word.to_ascii_lowercase();
        teaches = !listed(&english, &lower) || misheard && word != lower;
        rule = misheard && heard.len() > 2 && !words.iter().all(|word| is_common_word(word));
    }
    Ok(Lesson {
        heard: spoken,
        word,
        alike,
        trusted,
        teaches,
        rule,
    })
}

impl Session {
    fn edit(&mut self, copied: &str) -> Result<Option<(String, Vec<Lesson>)>> {
        if !self.seen.insert(digest(copied.trim())) {
            return Ok(None);
        }
        let words = tokens(copied);
        let mut best: Option<(usize, Edit)> = None;
        let mut settled = Vec::new();
        for (index, dictation) in self.recent.iter().enumerate() {
            let Some(edit) = compare(&dictation.pasted, &words) else {
                continue;
            };
            if dictation.taught || edit.score == 1000 {
                settled.push(edit.within);
            } else if best
                .as_ref()
                .is_none_or(|(_, best)| edit.score >= best.score)
            {
                best = Some((index, edit));
            }
        }
        let Some((index, edit)) = best.filter(|(_, edit)| {
            !settled
                .iter()
                .any(|other| other.start < edit.within.end && edit.within.start < other.end)
        }) else {
            return Ok(None);
        };
        if !self.seen.insert(digest(&phrase(&words[edit.within]))) {
            return Ok(None);
        }
        let dictation = &mut self.recent[index];
        dictation.taught = true;
        let raw = phrase(&tokens(&dictation.raw));
        let mut lessons = Vec::new();
        for fix in &edit.fixes {
            lessons.push(lesson(&raw, fix)?);
            lessons.extend(phrase_lessons(&raw, fix)?);
        }
        Ok(Some((edit.kept, lessons)))
    }

    fn remember(&mut self, raw: &str, pasted: &str) {
        if self.recent.len() == RECENT_DICTATIONS {
            self.recent.pop_front();
        }
        self.recent.push_back(Dictation {
            raw: raw.into(),
            pasted: pasted.into(),
            taught: false,
        });
    }
}

fn learn(terms: &mut Vec<Term>, kept: &str, lessons: Vec<Lesson>, day: u64) {
    let mut voted = Vec::new();
    for lesson in lessons {
        let word = casefold(&lesson.word);
        if let Some(term) = terms
            .iter_mut()
            .find(|term| term.active() && casefold(&term.word) == lesson.heard)
        {
            let restored = term.heard.get_mut(&word);
            term.votes -= u32::from(lesson.alike || restored.is_some());
            if let Some(votes) = restored {
                *votes = 0;
            }
        }
        if !lesson.teaches || voted.contains(&word) {
            continue;
        }
        let mut term = match terms.iter().position(|term| casefold(&term.word) == word) {
            Some(index) if terms[index].blocked => continue,
            Some(index) => terms.remove(index),
            None => Term {
                word: lesson.word.clone(),
                votes: 0,
                last_day: day,
                blocked: false,
                heard: BTreeMap::new(),
            },
        };
        if day.saturating_sub(term.last_day) > VOTE_DAYS {
            let active = term.active();
            let needed = term.rule_votes();
            term.votes *= u32::from(active);
            term.heard
                .retain(|_, votes| *votes == 0 || active && *votes >= needed);
        }
        if lesson.trusted {
            term.word = lesson.word;
        }
        term.votes += 1;
        term.last_day = day;
        if lesson.rule {
            if term.heard.len() == HEARD_FORMS && !term.heard.contains_key(&lesson.heard) {
                let weakest = term
                    .heard
                    .iter()
                    .min_by_key(|(_, votes)| (**votes == 0, **votes));
                let weakest = weakest.map(|(heard, _)| heard.clone());
                term.heard.remove(&weakest.unwrap());
            }
            term.heard
                .entry(lesson.heard)
                .and_modify(|votes| *votes += u32::from(*votes > 0))
                .or_insert(1);
        }
        voted.push(word);
        terms.push(term);
    }
    for term in terms {
        term.heard.retain(|heard, votes| {
            let rejected = *votes == 0;
            *votes = votes.saturating_sub(u32::from(kept.contains(&format!(" {heard} "))));
            rejected || *votes > 0
        });
    }
}

fn trim(terms: &mut Vec<Term>) {
    let class = |term: &Term| (term.blocked, term.active());
    for (kind, limit) in [
        ((false, true), 30),
        ((false, false), 200),
        ((true, false), 200),
    ] {
        while terms.iter().filter(|term| class(term) == kind).count() > limit {
            let oldest = (0..terms.len())
                .filter(|&index| class(&terms[index]) == kind)
                .min_by_key(|&index| terms[index].last_day);
            terms.remove(oldest.unwrap());
        }
    }
}

fn read(path: &std::path::Path) -> Result<Vec<Term>> {
    let contents = match fs::read_to_string(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        contents => contents?,
    };
    let terms: Vec<Term> = serde_json::from_str(&contents)?;
    ensure!(
        terms.iter().all(|term| !key(&term.word).is_empty()
            && term.word.len() <= 40
            && term.heard.keys().all(|heard| !key(heard).is_empty())),
        "Invalid learned word"
    );
    Ok(terms)
}

impl Learned {
    pub fn load(path: PathBuf) -> Self {
        let terms = read(&path)
            .inspect_err(|error| eprintln!("Word learning is off. {}: {error:#}", path.display()))
            .ok();
        Self {
            path,
            session: Mutex::default(),
            terms: Mutex::new(terms),
        }
    }

    pub fn damaged(&self) -> bool {
        lock(&self.terms).is_none()
    }

    pub fn is_empty(&self) -> bool {
        self.terms
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(Vec::is_empty)
    }

    pub fn active(&self) -> Vec<Term> {
        let terms = lock(&self.terms);
        let mut active: Vec<_> = terms
            .iter()
            .flatten()
            .filter(|term| term.active())
            .cloned()
            .collect();
        active.sort_by_key(|term| Reverse(term.last_day));
        active
    }

    pub fn boosted(&self) -> Vec<String> {
        let mut active = self.active();
        active.retain(|term| !term.phrase());
        active.truncate(BOOSTED_WORDS);
        active.into_iter().map(|term| term.word).collect()
    }

    pub fn rules(&self, values: &Config) -> Result<Vec<(String, String)>> {
        let mut wins: BTreeMap<_, _> = terms(&values.prompt)?
            .into_iter()
            .map(|term| (casefold(&term), term))
            .collect();
        wins.extend(corrections(&values.corrections)?);
        let parts = |text: &str| -> Vec<String> {
            text.split(|letter: char| !letter.is_alphanumeric())
                .filter(|part| !part.is_empty())
                .map(casefold)
                .collect()
        };
        let reserved: HashSet<_> = wins.values().flat_map(|text| parts(text)).collect();
        let terms = lock(&self.terms);
        let known: Vec<_> = terms
            .iter()
            .flatten()
            .filter(|term| !term.blocked)
            .collect();
        let mut rules = Vec::new();
        for term in &known {
            for heard in term.heard_as() {
                let disputed = known.iter().any(|other| {
                    casefold(&other.word) == heard
                        || other.word != term.word
                            && other.heard.get(heard).is_some_and(|votes| *votes > 0)
                });
                if !disputed && !parts(heard).iter().any(|part| reserved.contains(part)) {
                    let word = wins.get(&casefold(&term.word)).unwrap_or(&term.word);
                    rules.push((heard.to_owned(), word.clone()));
                }
            }
        }
        Ok(rules)
    }

    pub fn observe(&self, raw: &str, pasted: &str, copied: Option<&str>) -> Result<Vec<String>> {
        let day = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() / 86_400;
        self.observe_on(day, raw, pasted, copied)
    }

    fn observe_on(
        &self,
        day: u64,
        raw: &str,
        pasted: &str,
        copied: Option<&str>,
    ) -> Result<Vec<String>> {
        let mut session = lock(&self.session);
        if !session.learning || self.damaged() {
            return Ok(Vec::new());
        }
        let edit = copied.map_or(Ok(None), |copied| session.edit(copied));
        session.remember(raw, pasted);
        let edit = edit?;
        let delivered = phrase(&tokens(pasted));
        let mut learned = Vec::new();
        self.change(|terms| {
            let ruled = |terms: &[Term]| -> Vec<String> {
                terms
                    .iter()
                    .filter(|term| !term.heard_as().is_empty())
                    .map(|term| term.word.clone())
                    .collect()
            };
            let before = ruled(terms);
            if let Some((kept, lessons)) = edit {
                learn(terms, &kept, lessons, day);
            }
            for term in terms.iter_mut().filter(|term| term.active()) {
                if delivered.contains(&format!(" {} ", casefold(&term.word))) {
                    term.last_day = day;
                }
            }
            trim(terms);
            learned = ruled(terms);
            learned.retain(|word| !before.contains(word));
        })?;
        Ok(learned)
    }

    pub fn remove(&self, word: &str) -> Result<()> {
        let _session = lock(&self.session);
        self.change(|terms| {
            terms
                .iter_mut()
                .filter(|term| term.word == word)
                .for_each(Term::block);
            trim(terms);
        })
    }

    pub fn set_learning(&self, learning: bool) {
        let mut session = lock(&self.session);
        if session.learning != learning {
            *session = Session {
                learning,
                ..Session::default()
            };
        }
    }

    pub fn ignore(&self, copied: &str) {
        lock(&self.session).seen.insert(digest(copied.trim()));
    }

    pub fn forget_all(&self) -> Result<()> {
        let mut session = lock(&self.session);
        *session = Session {
            learning: session.learning,
            ..Session::default()
        };
        *lock(&self.terms) = Some(Vec::new());
        match fs::remove_file(&self.path) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    fn change(&self, edit: impl FnOnce(&mut Vec<Term>)) -> Result<()> {
        let contents = {
            let mut terms = lock(&self.terms);
            let Some(terms) = terms.as_mut() else {
                return Ok(());
            };
            let before = terms.clone();
            edit(terms);
            if *terms == before {
                return Ok(());
            }
            serde_json::to_string(terms)?
        };
        let directory = self.path.parent().context("Learned words directory")?;
        fs::create_dir_all(directory)?;
        stage_settings(directory, &contents)?.persist(&self.path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup;
    use tempfile::{TempDir, tempdir};

    const SENTENCES: [&str; 3] = [
        "we should open {} before the meeting today",
        "please check that {} still works for everyone",
        "the new version of {} looks much better now",
    ];

    #[derive(Deserialize)]
    struct Cases {
        changes: Vec<(String, String)>,
        forms: Vec<(String, String)>,
        edits: Vec<(String, String)>,
        fixes: Vec<(String, String)>,
        names: Vec<String>,
    }

    fn cases() -> Cases {
        serde_json::from_str(include_str!("../tests/fixtures/learning.json")).unwrap()
    }

    fn open(path: PathBuf) -> Learned {
        let learned = Learned::load(path);
        learned.set_learning(true);
        learned
    }

    fn fresh() -> (TempDir, Learned) {
        let directory = tempdir().unwrap();
        let learned = open(directory.path().join("learned.json"));
        (directory, learned)
    }

    fn correct(learned: &Learned, raw: &str, pasted: &str, copied: &str) -> Vec<String> {
        learned.observe_on(1, raw, pasted, None).unwrap();
        learned
            .observe_on(1, "something else entirely", "", Some(copied))
            .unwrap()
    }

    fn teach(learned: &Learned, heard: &str, wanted: &str, times: usize) {
        for sentence in &SENTENCES[..times] {
            let said = sentence.replace("{}", heard);
            correct(learned, &said, &said, &sentence.replace("{}", wanted));
        }
    }

    fn rules(learned: &Learned) -> Vec<(String, String)> {
        learned.rules(&Config::default()).unwrap()
    }

    fn clean(text: &str, values: &Config, learned: &Learned) -> String {
        let rules = learned.rules(values).unwrap();
        cleanup::process_with_confidence(text, values, &[], &rules).unwrap()
    }

    fn saved(learned: &Learned) -> Vec<Term> {
        lock(&learned.terms).clone().unwrap()
    }

    #[test]
    fn repeated_corrections_become_words_then_rules() {
        let (_directory, learned) = fresh();
        teach(&learned, "neerie", "niri", 1);
        assert!(learned.active().is_empty());
        teach(&learned, "neerie", "niri", 1);
        assert!(learned.active().is_empty());
        let (_directory, learned) = fresh();
        teach(&learned, "neerie", "niri", 2);
        assert_eq!(learned.boosted(), ["niri"]);
        assert!(rules(&learned).is_empty());
        let said = SENTENCES[2].replace("{}", "neerie");
        let wanted = SENTENCES[2].replace("{}", "niri");
        assert_eq!(correct(&learned, &said, &said, &wanted), ["niri"]);
        assert_eq!(rules(&learned), [("neerie".into(), "niri".into())]);
        let (_directory, learned) = fresh();
        teach(&learned, "git hub", "GitHub", 2);
        assert!(rules(&learned).is_empty());
        let said = SENTENCES[2].replace("{}", "git hub");
        correct(
            &learned,
            &said,
            &said,
            &SENTENCES[2].replace("{}", "GitHub"),
        );
        assert_eq!(
            clean("Open git hub, `git hub`.", &Config::default(), &learned),
            "Open GitHub, `git hub`."
        );
    }

    #[test]
    fn few_changes_of_mind_between_valid_names_make_a_rule() {
        let changes = cases().changes;
        let mut wrong = Vec::new();
        for (from, to) in &changes {
            assert!(sounds_like(&key(from), &key(to)), "{from} => {to}");
            let (_directory, learned) = fresh();
            teach(&learned, from, to, 3);
            wrong.extend(rules(&learned));
        }
        println!("{} rules from {}: {wrong:?}", wrong.len(), changes.len());
        assert!(wrong.len() <= 2);
    }

    #[test]
    fn a_new_ending_teaches_nothing() {
        for (from, to) in cases().forms {
            let (_directory, learned) = fresh();
            teach(&learned, &from, &to, 3);
            assert!(rules(&learned).is_empty(), "{from} => {to}");
        }
    }

    #[test]
    fn ordinary_edits_make_no_rule() {
        let mut words = Vec::new();
        for (from, to) in cases().edits {
            let (_directory, learned) = fresh();
            teach(&learned, &from, &to, 3);
            assert!(rules(&learned).is_empty(), "{from} => {to}");
            words.extend(learned.boosted());
        }
        println!("words from ordinary edits: {words:?}");
        assert!(words.len() <= 10);
    }

    #[test]
    fn most_misheard_names_are_learned() {
        let fixes = cases().fixes;
        let (mut words, mut ruled, mut missed) = (0, 0, Vec::new());
        for (heard, wanted) in &fixes {
            let (_directory, learned) = fresh();
            teach(&learned, heard, wanted, 3);
            if learned.boosted() == [wanted.clone()] {
                words += 1;
            } else {
                missed.push((heard, wanted));
            }
            ruled += rules(&learned).len();
        }
        println!(
            "{words} words, {ruled} rules from {}; missed {missed:?}",
            fixes.len()
        );
        assert!(words >= 75 && ruled >= 60);
    }

    #[test]
    fn learned_rules_leave_other_names_alone() {
        let (_directory, learned) = fresh();
        for (heard, wanted) in cases().fixes {
            let (_trial, trial) = fresh();
            teach(&trial, &heard, &wanted, 3);
            if !rules(&trial).is_empty() && rules(&learned).len() < 30 {
                teach(&learned, &heard, &wanted, 3);
            }
        }
        assert_eq!(rules(&learned).len(), 30);
        for name in cases().names {
            for text in [
                name.clone(),
                name.to_lowercase(),
                format!("Ask {name} again."),
            ] {
                assert_eq!(clean(&text, &Config::default(), &learned), text);
            }
        }
    }

    #[test]
    fn misleading_copies_give_no_votes() {
        let (_directory, learned) = fresh();
        let raw = "we should open neerie before the meeting today";
        let good = "we should open niri before the meeting today";
        teach(&learned, "neerie", "niri", 3);
        let before = saved(&learned);

        learned.ignore(raw);
        correct(&learned, raw, good, raw);
        assert_eq!(saved(&learned), before);

        learned.set_learning(false);
        learned.set_learning(true);
        let old = "we should open Neary before the meeting today";
        learned.observe_on(1, "", "", Some(old)).unwrap();
        correct(&learned, good, good, old);
        assert_eq!(saved(&learned), before);
        correct(
            &learned,
            "we should open it before the meeting today",
            raw,
            good,
        );
        assert_eq!(saved(&learned), before);

        let (_directory, learned) = fresh();
        learned.observe_on(1, raw, raw, None).unwrap();
        learned.observe_on(1, raw, raw, Some(good)).unwrap();
        for _ in 0..3 {
            learned.observe_on(1, raw, raw, Some(good)).unwrap();
        }
        assert_eq!(saved(&learned)[0].votes, 1);

        let (_directory, learned) = fresh();
        for day in 1..=4 {
            let notes = format!("{good}\nnote {day}");
            learned.observe_on(day, raw, raw, None).unwrap();
            learned.observe_on(day, "", "", Some(&notes)).unwrap();
            for _ in 0..RECENT_DICTATIONS {
                learned.observe_on(day, "", "", None).unwrap();
            }
        }
        assert_eq!(saved(&learned)[0].votes, 1);

        let (_directory, learned) = fresh();
        correct(
            &learned,
            raw,
            raw,
            &format!("Notes from before.\n\nHello, {good}. More text follows here."),
        );
        assert_eq!(saved(&learned)[0].heard["neerie"], 1);
        correct(
            &learned,
            "neerie runs well and neerie is quick to start",
            "neerie runs well and neerie is quick to start",
            "neerie runs very well and neerie is quick to begin",
        );
        assert!(saved(&learned)[0].heard.is_empty());
    }

    #[test]
    fn half_typed_words_and_endings_give_no_votes() {
        for (heard, wanted) in [
            ("neerie", "nee"),
            ("neerie", "ni"),
            ("neerie", "nir"),
            ("cooper netties", "Kub"),
            ("kubernetes", "kuber"),
            ("async", "asyncio"),
            ("repo", "repos"),
            ("niri", "niris"),
            ("venv", "env"),
            ("eslint", "eslinted"),
        ] {
            let (_directory, learned) = fresh();
            teach(&learned, heard, wanted, 3);
            assert!(saved(&learned).is_empty(), "{heard} => {wanted}");
        }
    }

    #[test]
    fn sentence_capitals_are_not_learned() {
        let (_directory, learned) = fresh();
        for (raw, copied) in [
            ("Neerie is my window manager", "Niri is my window manager"),
            (
                "It works. Neerie is really fast",
                "It works. Niri is really fast",
            ),
        ] {
            correct(&learned, raw, raw, copied);
        }
        assert_eq!(learned.boosted(), ["niri"]);

        for (sentence, copied) in SENTENCES.iter().zip([
            "WE SHOULD OPEN NIRI BEFORE THE MEETING TODAY",
            "Please Check That Niri Still Works For Everyone",
        ]) {
            let said = sentence.replace("{}", "neerie");
            correct(&learned, &said, &said, copied);
        }
        assert_eq!(saved(&learned)[0].votes, 4);
        assert_eq!(learned.boosted(), ["niri"]);
    }

    #[test]
    fn a_small_word_deleted_beside_the_fix_stays_out_of_the_rule() {
        for (heard, wanted, rule) in [
            ("in neerie", "niri", "neerie"),
            ("neerie is", "niri", "neerie"),
            ("the web hook", "webhook", "web hook"),
        ] {
            let (_directory, learned) = fresh();
            teach(&learned, heard, wanted, 3);
            assert_eq!(rules(&learned), [(rule.into(), wanted.into())]);
        }
    }

    #[test]
    fn everyday_words_written_as_names_are_not_saved() {
        for (from, to) in [("stationary", "Stationery"), ("complement", "Compliment")] {
            let (_directory, learned) = fresh();
            teach(&learned, from, to, 3);
            assert!(saved(&learned).is_empty(), "{from} => {to}");
        }
        let (_directory, learned) = fresh();
        teach(&learned, "clawed", "Claude", 3);
        assert_eq!(learned.boosted(), ["Claude"]);
    }

    #[test]
    fn user_rules_and_words_win_over_learned_rules() {
        let (_directory, learned) = fresh();
        teach(&learned, "neer e", "niri", 3);
        assert_eq!(
            clean("open neer e", &Config::default(), &learned),
            "open niri"
        );
        let mut values = Config {
            corrections: "neer => far".into(),
            ..Config::default()
        };
        assert_eq!(clean("open neer e", &values, &learned), "open far e");
        for (corrections, said, wanted) in [
            ("neer e => Nearie", "open neer e", "open Nearie"),
            ("nearly => neer e", "open nearly", "open neer e"),
            ("near => neer", "open near e", "open neer e"),
            ("niri => Niri WM", "open neer e", "open Niri WM"),
        ] {
            values.corrections = corrections.into();
            assert_eq!(clean(said, &values, &learned), wanted);
        }
        values.corrections.clear();
        for word in ["Neer", "neer.dev", "@neer"] {
            values.prompt = word.into();
            assert!(learned.rules(&values).unwrap().is_empty());
        }
        values.prompt = "Niri".into();
        assert_eq!(clean("open neer e", &values, &learned), "open Niri");
        values.prompt = "Neer E".into();
        assert!(learned.rules(&values).unwrap().is_empty());
        values.prompt.clear();
        values.auto_correct = false;
        assert_eq!(clean("open neer e", &values, &learned), "open neer e");

        let (_directory, learned) = fresh();
        teach(&learned, "neerie", "niri", 3);
        for (rule, said, wanted) in [
            ("sign off => Thanks, Neerie.", "sign off", "Thanks, Neerie."),
            (
                "boss mail => neerie@corp.com",
                "boss mail",
                "neerie@corp.com",
            ),
            ("site link => neerie.dev", "site link", "neerie.dev"),
            ("q name => (Neerie)", "q name", "(Neerie)"),
        ] {
            let values = Config {
                corrections: rule.into(),
                ..Config::default()
            };
            assert_eq!(clean(said, &values, &learned), wanted);
        }
    }

    #[test]
    fn everyday_words_are_learned_only_beside_the_same_word() {
        let (_directory, learned) = fresh();
        let said = [
            "please improve the grammar collection before friday",
            "we tested grammar collection on the new laptop",
        ];
        for text in said {
            assert!(rules(&learned).is_empty());
            correct(
                &learned,
                text,
                text,
                &text.replace("collection", "correction"),
            );
        }
        let rule = ("grammar collection".into(), "grammar correction".into());
        assert_eq!(rules(&learned), [rule]);
        assert!(learned.boosted().is_empty());
        for (text, wanted) in [
            (
                "The Grammar collection works.",
                "The grammar correction works.",
            ),
            ("Grammar collection works.", "Grammar correction works."),
            ("Our stamp collection grew.", "Our stamp collection grew."),
            (
                "Check the grammar. Collection is at five.",
                "Check the grammar. Collection is at five.",
            ),
            (
                "See `grammar collection` here.",
                "See `grammar collection` here.",
            ),
            ("Grammar\ncollection works.", "Grammar\ncollection works."),
        ] {
            assert_eq!(clean(text, &Config::default(), &learned), wanted);
        }
        let third = "the new grammar connection looks much better now";
        correct(
            &learned,
            third,
            third,
            &third.replace("connection", "correction"),
        );
        let raw = "they sell a grammar collection for new teachers";
        let pasted = clean(raw, &Config::default(), &learned);
        assert!(pasted.contains("grammar correction"));
        correct(&learned, raw, &pasted, raw);
        assert!(rules(&learned).is_empty());
        assert!(learned.active().is_empty());
        let (_directory, learned) = fresh();
        for text in said {
            correct(
                &learned,
                text,
                text,
                &text.replace("collection", "correction"),
            );
        }
        learned.remove("grammar correction").unwrap();
        for text in ["his grammar collection helped", "a grammar collection test"] {
            let text = format!("we think that {text} the whole team");
            correct(
                &learned,
                &text,
                &text,
                &text.replace("collection", "correction"),
            );
        }
        assert!(rules(&learned).is_empty());
    }

    #[test]
    fn a_neighbour_that_is_small_a_name_changed_or_far_teaches_no_phrase() {
        for (said, wanted) in [
            (
                "we keep the GitHub collection here",
                "we keep the GitHub correction here",
            ),
            (
                "open the collection for me now",
                "open the correction for me now",
            ),
            (
                "we check grammar. Collection is done now",
                "we check grammar. Correction is done now",
            ),
            (
                "we use counterrevolutionary misinterpretations collection for tests",
                "we use counterrevolutionary misinterpretations correction for tests",
            ),
        ] {
            let (_directory, learned) = fresh();
            for start in ["yes", "well", "so"] {
                let (said, wanted) = (format!("{start} {said}"), format!("{start} {wanted}"));
                correct(&learned, &said, &said, &wanted);
            }
            assert!(rules(&learned).is_empty(), "{said}");
        }
    }

    #[test]
    fn everyday_edits_that_are_not_mishearings_teach_no_phrase() {
        for (from, to) in [
            ("fifteen", "fifty"),
            ("increase", "decrease"),
            ("internal", "external"),
            ("these", "those"),
            ("report", "reports"),
            ("tuesday", "Thursday"),
            ("large", "huge"),
        ] {
            let (_directory, learned) = fresh();
            for text in [
                "we saw {} budget changes",
                "please check {} budget changes",
                "they want {} budget changes",
            ] {
                let said = text.replace("{}", from);
                correct(&learned, &said, &said, &text.replace("{}", to));
            }
            assert!(rules(&learned).is_empty(), "{from} => {to}");
        }
    }

    #[test]
    fn a_form_heard_for_two_words_has_no_rule() {
        let (_directory, learned) = fresh();
        teach(&learned, "neerie", "niri", 3);
        teach(&learned, "neerie", "Neary", 1);
        assert!(rules(&learned).is_empty());

        let (_directory, learned) = fresh();
        teach(&learned, "neery", "neerie", 1);
        teach(&learned, "neerie", "niri", 3);
        assert!(rules(&learned).is_empty());
    }

    #[test]
    fn typing_the_heard_words_back_ends_the_rule() {
        for (heard, wanted) in [("neerie", "niri"), ("tail wind", "Tailwind")] {
            let (_directory, learned) = fresh();
            teach(&learned, heard, wanted, 3);
            let raw = format!("today we looked at {heard} for an hour");
            let pasted = clean(&raw, &Config::default(), &learned);
            assert!(pasted.contains(wanted));
            correct(&learned, &raw, &pasted, &raw);
            assert!(rules(&learned).is_empty(), "{heard} => {wanted}");
            teach(&learned, heard, wanted, 3);
            assert!(rules(&learned).is_empty(), "{heard} => {wanted}");
        }
    }

    #[test]
    fn one_change_of_mind_keeps_a_learned_word_and_two_end_it() {
        let (_directory, learned) = fresh();
        teach(&learned, "num pie", "NumPy", 3);
        teach(&learned, "NumPy", "Numba", 1);
        assert_eq!(rules(&learned).len(), 1);
        let said = SENTENCES[1].replace("{}", "NumPy");
        correct(&learned, &said, &said, &said.replace("NumPy", "Nimpy"));
        assert!(rules(&learned).is_empty());
        let said = "today we looked at num pie for an hour";
        correct(&learned, said, said, &said.replace("num pie", "NumPy"));
        assert_eq!(rules(&learned).len(), 1);
    }

    #[test]
    fn learning_that_is_off_remembers_nothing() {
        let (_directory, learned) = fresh();
        let said = SENTENCES[0].replace("{}", "neerie");
        let copied = SENTENCES[0].replace("{}", "niri");
        learned.observe_on(1, &said, &said, None).unwrap();
        learned.set_learning(false);
        correct(&learned, &said, &said, &copied);
        learned.set_learning(true);
        learned.observe_on(1, "", "", Some(&copied)).unwrap();
        assert!(saved(&learned).is_empty() && !learned.path.exists());
    }

    #[test]
    fn a_removed_word_is_not_learned_again() {
        let (directory, learned) = fresh();

        teach(&learned, "graffana", "Grafana", 3);
        learned.remove("Grafana").unwrap();
        teach(&learned, "graffana", "Grafana", 3);
        let reloaded = Learned::load(directory.path().join("learned.json"));
        assert_eq!(saved(&reloaded), saved(&learned));
        assert!(reloaded.active().is_empty());

        learned.forget_all().unwrap();
        assert!(!learned.path.exists());
        teach(&learned, "graffana", "Grafana", 3);
        assert_eq!(rules(&learned).len(), 1);
    }

    #[test]
    fn a_damaged_file_stops_learning_and_is_kept() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("learned.json");
        for contents in [
            "{",
            r#"[{"word":"","votes":2,"last_day":1,"blocked":false,"heard":{}}]"#,
        ] {
            fs::write(&path, contents).unwrap();
            let learned = open(path.clone());
            teach(&learned, "neerie", "niri", 3);
            assert!(learned.damaged() && rules(&learned).is_empty());
            assert_eq!(fs::read_to_string(&path).unwrap(), contents);
            learned.forget_all().unwrap();
            teach(&learned, "neerie", "niri", 3);
            assert_eq!(rules(&learned).len(), 1);
        }
    }

    #[test]
    fn limits_drop_the_least_recently_used_word_and_stale_votes() {
        let term = |index: usize, votes| Term {
            word: format!("word{index}"),
            votes,
            last_day: index as u64,
            blocked: false,
            heard: BTreeMap::new(),
        };
        let mut terms: Vec<_> = (0..31).map(|index| term(index, 2)).collect();
        terms.extend((0..201).map(|index| term(index + 100, 1)));
        trim(&mut terms);
        assert_eq!(terms.len(), 230);
        assert!(
            !terms
                .iter()
                .any(|term| ["word0", "word100"].contains(&&*term.word))
        );

        let (directory, learned) = fresh();
        *lock(&learned.terms) = Some((0..12).map(|index| term(index, 2)).collect());
        assert_eq!(learned.boosted().len(), BOOSTED_WORDS);
        learned
            .observe_on(90, "use word0 now", "Use word0 now.", None)
            .unwrap();
        assert_eq!(learned.boosted()[0], "word0");
        let saved_file = directory.path().join("learned.json");
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(
                &fs::metadata(saved_file).unwrap().permissions()
            ) & 0o777,
            0o600
        );

        let (_directory, learned) = fresh();
        teach(&learned, "neerie", "niri", 1);
        let said = SENTENCES[1].replace("{}", "neerie");
        learned.observe_on(62, &said, &said, None).unwrap();
        learned
            .observe_on(62, "", "", Some(&SENTENCES[1].replace("{}", "niri")))
            .unwrap();
        assert!(learned.active().is_empty());

        let (_directory, learned) = fresh();
        teach(&learned, "neerie", "niri", 2);
        let said = SENTENCES[2].replace("{}", "neerie");
        learned.observe_on(90, &said, &said, None).unwrap();
        learned
            .observe_on(90, "", "", Some(&SENTENCES[2].replace("{}", "niri")))
            .unwrap();
        assert_eq!(saved(&learned)[0].heard["neerie"], 1);
    }
}
