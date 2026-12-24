use crate::cleanup::{PROTECTED, corrections, pattern};
use crate::config::Config;
use crate::vocabulary::terms;
use anyhow::Result;
use fancy_regex::Regex as FancyRegex;
use regex::{Regex, RegexSet};
use serde_json::Value;
use std::sync::LazyLock;

macro_rules! contexts {
    ($($name:ident: $($part:literal)+;)+) => {
        $(static $name: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(concat!($($part),+)).unwrap());)+
    };
}

contexts! {
    TAKES_A: r">\s+(?:[bcdgjkpqtuvwyz]|[fhlmnrs][aeiou]\w\w|new\b|"
        r"s[chklmnpqtw]\w*[aeiou]\w|f[lr][aeiou]\w)";
    TAKES_AN: r">\s+(?:[aeio][a-z]|u[np]|hour|hon|heir|[AFHILMNORSX][A-Z]|E[A-TV-Z])";
    BEFORE_PUNCTUATION: r">\s*(?:[^\s\w]|$)";
    TAKES_TO: r"(?i)\b(?:need|want|have|has|had|going|go|goes|went|like|try|trying|used|able|"
        r"come|came|get|got|back)\s+<";
    COMPARED: r"(?i)>\s+(?:usual|ever|expected)\b|>\s+(?:me|him|her|us|them|you|others|before|"
        r"nothing|mine|yours|hers|ours|theirs|last \w+|"
        r"(?:i|you|he|she|it|we|they)\s+(?:do|does|did|expected|thought|hoped|planned|wanted))"
        r"\s*(?:[^\s\w]|$)|(?:\b(?:am|is|are)|'(?:m|s|re))\s.*<then>\s+"
        r"(?:my|your|his|her|its|our|their|the|an?|this|that)\s+(?:(?:\w+\s+){0,2}ones?|\w+)"
        r"\s*(?:[^\s\w]|$)";
    TO_MUCH: r"(?i)\b(?:got|came|down|used)\s+<to>\s+(?:much|many)\b";
    NO_EFFECT: r"(?i)\b(?:no|the|an|actual)\s+<affect>\s+(?:on|of)\b";
    NOUN_PAIR: r"(?i)<write>\s+(?:access|permissions?)\b|"
        r"\b(?:have|has|had)\s+(?:\w+\s+)?<(?:build|change|click|commit|debug|deploy|edit|fetch|"
        r"import|install|launch|merge|print|pull|push|release|share|start)>\s+(?:access|buttons|"
        r"conflicts|errors|events|hooks|keys|logs|notes|options|requests|scripts|statements|tags|"
        r"times|tools)\b";
    PRONOUN_KNOW: r"(?i)\b(?:i|you|we|they)\s+<know>";
    QUANTITY: r"(?i)\b(?:two|three|four|five|six|seven|eight|nine|ten|\w+teen|\w+ty|hundred|"
        r"thousand|\d+|many|several|few|these|those|both|all|couple of|lots? of|one of \w+|"
        r"different|some)\s+(?:[\w-]+\s+){0,2}<";
    ONE: r"(?i)\b(?:each|every|this|that|a|an|one)\s+<";
    BOTH_AND: r"(?i)\bboth\s.*>\s+and\b";
    USE_TO: r"<use> to ";
    PERSON_BE: r"(?i)\b(?:(?:i|you|he|she|we|they|who)\s+(?:am|is|are|(?:has|have|had)\s+been|"
        r"(?:will|would|should)\s+be)|i'm|you're|he's|she's|we're|they're|(?:i|we|you|they)'ve been)"
        r"\s+(?:(?:not|just|still|also|really|now|currently|already)\s+)?<";
    BE: r"(?i)\b(?:am|is|are|was|were|be|been|'m|'re|'s)\s+(?:\w+\s+)?<";
    EVERYONE: r"(?i)\b(?:(?:every|some|any|no)(?:body|one)|no one)\s+<";
    BASE_VERB: r"(?i)\b(?:(?:every|some|any|no)(?:body|one)|no one|rather \w+|aircraft|species|"
        r"series)\s+<|\b(?:see|watch|hear|let|make|help)\b.* and (?:\w+ )?\w+\s+<";
    ASKED: r"(?i)\b(?:(?:important|essential|vital|crucial|necessary|demand\w*|request\w*|"
        r"propos\w*|require\w*|ask\w*) that|(?:suggest|recommend|insist)\w*(?: that)?)\s+"
        r"(?:[\w']+\s+){1,3}<";
    AND_NAME: r"\band (?:\w+ )?\p{Lu}\w*\s+<";
    NAME_LIKE_A_PLURAL: r"\b(?:\p{Lu}\w*s|(?i:pandas|rails|(?:google|apple) \w+s|microsoft teams|github actions))\s+<";
    PAST: r"(?i)\b(?:yesterday|ago|last (?:time|night|week|weekend|month|year|"
        r"spring|summer|fall|winter|\w+day))\b";
    THAT_IS: r"(?i)\bthat\s+<is>";
    CUT_OFF: r"(?i)^\s*<(?:are|is)>\s+what\b";
    AFTER_PREPOSITION: r"(?i)\b(?:before|after|on|upon|at|during|for|by)\s+<";
    YEAR: r"(?i)\b(?:\w+teen|twenty)\s+(?:ten|eleven|twelve|\w+teen|\w+ty)(?:[\s-]\w+)?\s+<";
    ROLE: r"(?i)<(?:lead|support|cover|point)>\s+(?:on|for|of|at|in|this)\b|<go>\s+for\b|"
        r"<(?:merge|deploy|launch|ship|release)>\s+ready\b";
    CLAUSE: r"(?i)(?:[,;]|\b(?:and|but|because|so|when|while|if|that|who|which)\b).*<";
}

type Contexts = &'static [&'static LazyLock<Regex>];

const SINGULAR: Contexts = &[&AND_NAME, &ASKED, &BASE_VERB, &PAST];
const PLURAL: Contexts = &[&ASKED, &NAME_LIKE_A_PLURAL];

const RULES: &[(&str, f32, Contexts, Contexts)] = &[
    ("^a an ", 0.95, &[&TAKES_AN], &[]),
    ("^an a ", 0.95, &[&TAKES_A], &[]),
    ("(?i)^[a-z]+n't [a-z]+n't ", 0.5, &[], &[]),
    ("^of have ", 0.9, &[], &[]),
    ("^(?:done did|did done) ", 0.9, &[], &[]),
    ("^(?:much many|many much) ", 0.97, &[], &[]),
    ("(?i)^too to ", 0.6, &[&TAKES_TO], &[&BEFORE_PUNCTUATION]),
    ("(?i)^then than ", 0.6, &[&COMPARED], &[]),
    ("(?i)^to too ", 0.6, &[], &[&TO_MUCH, &BEFORE_PUNCTUATION]),
    ("(?i)^affect effect ", 0.6, &[&NO_EFFECT], &[]),
    ("(?i)^it's its ", 0.99, &[], &[]),
    (
        concat!(
            "(?i)^(?:(?:their|there|they're) (?:their|there|they're)|your you're|you're your|",
            "its it's|than then|loose lose|lose loose|effect affect|",
            "were where|where were|know no|no know|now know|here hear|hear here|",
            "weather whether|whether weather|right write|through threw|",
            "threw through|accept except|except accept|peace piece|piece peace|",
            "who's whose|whose who's|though thought|thought though) ",
        ),
        0.6,
        &[],
        &[&BEFORE_PUNCTUATION, &PRONOUN_KNOW],
    ),
    (
        "(?i)^are is ",
        0.985,
        &[],
        &[&AND_NAME, &ASKED, &BASE_VERB, &PAST, &CUT_OFF],
    ),
    (
        "(?i)^is are ",
        0.985,
        &[],
        &[&ASKED, &NAME_LIKE_A_PLURAL, &THAT_IS, &CUT_OFF],
    ),
    ("(?i)^(?:am is|have has|do does) ", 0.97, &[], SINGULAR),
    (
        "(?i)^were was ",
        0.97,
        &[],
        &[&AND_NAME, &ASKED, &BASE_VERB],
    ),
    (
        "(?i)^(?:am are|was were|has have|does do) ",
        0.97,
        &[],
        PLURAL,
    ),
    ("(?i)^(?:is|are) am ", 0.97, &[], &[&ASKED]),
    (
        r"^[a-z].*\$TRANSFORM_(?:VERB_VB_VBZ|SUF__s|SUF__es|SUF_y_ies)$",
        0.8,
        &[&QUANTITY],
        &[&BOTH_AND, &USE_TO, &YEAR],
    ),
    (
        r"^[a-z].*\$PAST$",
        0.97,
        &[&PAST],
        &[&QUANTITY, &BOTH_AND, &USE_TO, &CLAUSE, &BASE_VERB],
    ),
    (
        r"^(?:know|want|need) .*\$TRANSFORM_VERB_VB_VBZ$",
        0.97,
        &[&EVERYONE],
        &[&BOTH_AND, &ASKED, &PAST],
    ),
    (
        r"^[a-z].*\$TRANSFORM_VERB_VB_VBZ$",
        0.97,
        &[],
        &[&BOTH_AND, &USE_TO, &AND_NAME, &ASKED, &BASE_VERB, &PAST],
    ),
    (
        r"^[a-z].*\$TRANSFORM_(?:VERB_VBZ_VB|SUF_s_|SUF_es_|SUF_ies_y)$",
        0.9,
        &[&ONE],
        &[],
    ),
    (
        concat!(
            "^(?:informations|equipments|furnitures|researches|advices|feedbacks|homeworks|",
            "softwares|knowledges|luggages|staffs|evidences|sceneries|jewelries) ",
            r".*\$TRANSFORM_(?:VERB_VBZ_VB|SUF_s_|SUF_es_|SUF_ies_y)$",
        ),
        0.9,
        &[],
        &[],
    ),
    (r"^[a-z].*\$TRANSFORM_VERB_VBZ_VB$", 0.99, &[], PLURAL),
    (r"^[a-z].*_VBG$", 0.9, &[&PERSON_BE], &[&ROLE]),
    (r"^[a-z].*_VBG$", 0.9, &[], &[&BE, &AFTER_PREPOSITION]),
    (r"^[a-z].*\$TRANSFORM_VERB_", 0.9, &[], &[&NOUN_PAIR]),
];
static EDITS: LazyLock<RegexSet> =
    LazyLock::new(|| RegexSet::new(RULES.iter().map(|rule| rule.0)).unwrap());

type Edit = (usize, usize, String, String, f32);

fn allowed(text: &str, (start, end, new, label, confidence): &Edit) -> bool {
    let stops = ['.', '!', '?', '\n'];
    let old = &text[*start..*end];
    let before = text[..*start].rsplit(stops).next().unwrap_or_default();
    let after = text[*end..].split(stops).next().unwrap_or_default();
    let context = format!("{before}<{old}>{after}");
    let found = |contexts: Contexts| {
        contexts
            .iter()
            .filter(|part| part.is_match(&context))
            .count()
    };
    let capital = |word: &str| word.starts_with(char::is_uppercase);

    capital(old) == capital(new)
        && (!capital(old) || before.trim().is_empty())
        && [old, new].iter().all(|word| {
            word.bytes()
                .skip(1)
                .all(|byte| byte.is_ascii_lowercase() || byte == b'\'')
        })
        && !matches!(old, "mine" | "second" | "agree" | "masters")
        && (old, new.as_str()) != ("live", "living")
        && EDITS
            .matches(&format!("{old} {new} {label}"))
            .iter()
            .map(|index| RULES[index])
            .find(|(_, _, only, _)| found(only) == only.len())
            .is_some_and(|(_, limit, _, never)| *confidence >= limit && found(never) == 0)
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
    let same_or_later = |(start, end, ..): &Edit, (next, last, ..): &Edit| {
        end <= next || (start, end) == (next, last)
    };
    if edits.is_empty() || !edits.is_sorted_by(same_or_later) {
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
    let mut applied = usize::MAX;
    for edit in edits.iter().rev() {
        let (start, end, new, ..) = edit;
        if *start != applied
            && text.get(*start..*end).is_some()
            && stands_alone(text, *start, *end)
            && allowed(text, edit)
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
            applied = *start;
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
                json!([end - word.len(), end, new, label, 1.0])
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
        let text = "He go home, and they was a hour late.";
        let mut changes = [
            ("go", "goes", verb),
            ("was", "were", "$REPLACE_were"),
            ("was a", "an", "$REPLACE_an"),
        ];
        assert_eq!(
            fixed(text, &changes, &values),
            "He goes home, and they were an hour late."
        );
        changes.reverse();
        assert_eq!(fixed(text, &changes, &values), text);
        let twice = [("was", "were", "$REPLACE_were"); 2];
        assert_eq!(fixed("They was late.", &twice, &values), "They were late.");
        for (text, old, new, label) in [
            ("I saw them there.", "them", "they", "$REPLACE_they"),
            ("She really really go.", "really", "", "$DELETE"),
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
    fn each_class_of_mistake_is_fixed_only_where_its_guards_allow() {
        let (add, drop) = ("$TRANSFORM_SUF__s", "$TRANSFORM_SUF_s_");
        let (verb, plain) = ("$TRANSFORM_VERB_VB_VBZ", "$TRANSFORM_VERB_VBZ_VB");
        let (done, going) = ("$TRANSFORM_VERB_VBD_VBN", "$TRANSFORM_VERB_VB_VBG");
        for (text, old, new, label, fixes) in [
            ("There house is big.", "There", "Their", "", true),
            ("Go to There house.", "There", "Their", "", false),
            ("ITS a bug.", "ITS", "It's", "", false),
            ("He don't like it.", "don't", "doesn't", "", true),
            ("I should of gone.", "of", "have", "", true),
            ("I need too go.", "too", "to", "", true),
            ("I will too go.", "too", "to", "", false),
            ("I want some too.", "too", "to", "", false),
            ("It is bigger then mine.", "then", "than", "", true),
            ("We did it then.", "then", "than", "", false),
            ("It took longer then I expected.", "then", "than", "", true),
            ("It is cheaper then the old one.", "then", "than", "", true),
            ("Run it once more then stop.", "then", "than", "", false),
            ("Do it once more then I will go.", "then", "than", "", false),
            (
                "It is warmer then the rain comes.",
                "then",
                "than",
                "",
                false,
            ),
            ("There were to many.", "to", "too", "", true),
            ("And then send it to.", "to", "too", "", false),
            ("I know your busy.", "your", "you're", "", true),
            ("Depending on whether your", "your", "you're", "", false),
            ("Let me check their.", "their", "there", "", false),
            ("We came to much later.", "to", "too", "", false),
            ("It had no affect on us.", "affect", "effect", "", true),
            ("His affect was calm.", "affect", "effect", "", false),
            ("The last write wins.", "write", "right", "", false),
            ("I have write a letter.", "write", "written", done, true),
            ("I have write access.", "write", "written", done, false),
            ("We have merge conflicts.", "merge", "merged", done, false),
            ("We had some build errors.", "build", "built", done, false),
            ("We have merge branches.", "merge", "merged", done, true),
            ("I have update docs.", "update", "updated", done, true),
            ("He has never went places.", "went", "gone", done, true),
            ("We are merge ready.", "merge", "merging", going, false),
            ("I am get ready.", "get", "getting", going, true),
            ("The sort of you know new part.", "know", "no", "", false),
            ("There is know reason to.", "know", "no", "", true),
            ("I no what you mean.", "no", "know", "", true),
            ("We are live now.", "live", "living", going, false),
            ("I think pandas is slow.", "is", "are", "", false),
            ("I now that.", "now", "know", "", true),
            ("I know that.", "know", "now", "", false),
            ("I saw two dog there.", "dog", "dogs", add, true),
            ("I saw the dog there.", "dog", "dogs", add, false),
            ("Both dog and cat ran.", "dog", "dogs", add, false),
            ("Each users has one.", "users", "user", drop, true),
            ("The users left.", "users", "user", drop, false),
            (
                "The equipments broke.",
                "equipments",
                "equipment",
                drop,
                true,
            ),
            ("They goes home.", "goes", "go", plain, true),
            ("Everyone know it.", "know", "knows", verb, true),
            ("They use to go.", "use", "uses", verb, false),
            ("I have went home.", "went", "gone", done, true),
            ("I am go home.", "go", "going", going, true),
            ("It was go home.", "go", "going", going, false),
            ("We are go for launch.", "go", "going", going, false),
            ("I am lead on it.", "lead", "leading", going, false),
            ("I am lead the team.", "lead", "leading", going, true),
            (
                "I am support this week.",
                "support",
                "supporting",
                going,
                false,
            ),
            (
                "It is capable of control it.",
                "control",
                "controlling",
                going,
                true,
            ),
            ("Squash it before merge.", "merge", "merging", going, false),
            (
                "Add a hook for commit.",
                "commit",
                "committing",
                going,
                false,
            ),
            ("The twenty twelve plan won.", "plan", "plans", verb, false),
            ("The twenty two plan won.", "plan", "plans", verb, true),
            (
                "Yesterday the server crash.",
                "crash",
                "crashed",
                "$PAST",
                true,
            ),
            ("Now the server crash.", "crash", "crashed", "$PAST", false),
            ("Yesterday I saw that he go.", "go", "went", "$PAST", false),
        ] {
            let want = if fixes {
                text.replacen(old, new, 1)
            } else {
                text.into()
            };
            assert_eq!(fixed(text, &[(old, new, label)], &Config::default()), want);
        }
    }

    #[test]
    fn a_verb_gets_one_form_and_only_above_its_limit() {
        let both = |text: &str, confidence: f32| {
            let start = text.find("crash").unwrap();
            let edits = json!([
                [
                    start,
                    start + 5,
                    "crashes",
                    "$TRANSFORM_VERB_VB_VBZ",
                    confidence
                ],
                [start, start + 5, "crashed", "$PAST", confidence]
            ]);
            apply(text, json!({ "edits": edits }), &Config::default(), vec![]).unwrap()
        };
        assert_eq!(
            both("The server crash now.", 0.98),
            "The server crashes now."
        );
        assert_eq!(both("The server crash now.", 0.96), "The server crash now.");
        assert_eq!(
            both("The server crash last week.", 0.98),
            "The server crashed last week."
        );
        assert_eq!(
            both("Two server crash last week.", 0.98),
            "Two server crashes last week."
        );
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
            ("Are what we need for it.", "Are", "Is", "$REPLACE_Is"),
            ("The aircraft were grounded.", "were", "was", "$REPLACE_was"),
            ("Teams is down again.", "is", "are", "$REPLACE_are"),
            (
                "We share it with stakeholders that is employees.",
                "is",
                "are",
                "$REPLACE_are",
            ),
            (
                "Yes, Teams crashes a lot.",
                "crashes",
                "crash",
                "$TRANSFORM_VERB_VBZ_VB",
            ),
            ("Tom and Sam Smith go home.", "go", "goes", verb),
            ("We suggest that he go home.", "go", "goes", verb),
            ("Yesterday both he and she go.", "go", "went", "$PAST"),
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
                "The dogs is loud.",
                "is",
                "are",
                "$REPLACE_are",
                "The dogs are loud.",
            ),
            (
                "Are the dog ready?",
                "Are",
                "Is",
                "$REPLACE_Is",
                "Is the dog ready?",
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
