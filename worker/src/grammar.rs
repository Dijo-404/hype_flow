use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::fs;
use std::ops::Range;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use libloading::Library;

const API_VERSION: u32 = 28;
const THREADS: i32 = 2;
const MAX_TOKENS: usize = 128;
const CONFIDENCE: f32 = 0.5;
const TIME_LIMIT: Duration = Duration::from_millis(150);
const FLOAT: i32 = 1;
const INT64: i32 = 7;

type Edit = (usize, usize, String, String, f32);
pub type Known = HashMap<String, Vec<Edit>>;

type Handle = *mut c_void;
type Release = unsafe extern "C" fn(Handle);

#[repr(C)]
struct ApiBase {
    get_api: unsafe extern "C" fn(u32) -> *const Api,
}

#[repr(C)]
struct Api {
    before_error: [usize; 2],
    error_message: unsafe extern "C" fn(Handle) -> *const c_char,
    create_env: unsafe extern "C" fn(i32, *const c_char, *mut Handle) -> Handle,
    before_session: [usize; 3],
    create_session: unsafe extern "C" fn(Handle, *const c_char, Handle, *mut Handle) -> Handle,
    before_run: usize,
    run: unsafe extern "C" fn(
        Handle,
        Handle,
        *const *const c_char,
        *const Handle,
        usize,
        *const *const c_char,
        usize,
        *mut Handle,
    ) -> Handle,
    create_options: unsafe extern "C" fn(*mut Handle) -> Handle,
    before_threads: [usize; 13],
    set_threads: unsafe extern "C" fn(Handle, i32) -> Handle,
    before_tensor: [usize; 24],
    create_tensor:
        unsafe extern "C" fn(Handle, Handle, usize, *const i64, usize, i32, *mut Handle) -> Handle,
    before_memory: [usize; 19],
    cpu_memory: unsafe extern "C" fn(i32, i32, *mut Handle) -> Handle,
    before_release: [usize; 22],
    release_env: Release,
    release_status: Release,
    release_memory: Release,
    release_session: Release,
    release_value: Release,
    before_options: [usize; 3],
    release_options: Release,
    before_entry: [usize; 29],
    add_config: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> Handle,
}

struct Owned(Handle, Release);

// SAFETY: ONNX Runtime objects are not tied to the thread that made them.
unsafe impl Send for Owned {}
// SAFETY: running a session and allocating from the CPU memory info are thread-safe.
unsafe impl Sync for Owned {}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the handle came from the API that supplied this release function.
        unsafe { (self.1)(self.0) };
    }
}

impl Api {
    fn create(&self, release: Release, make: impl FnOnce(&mut Handle) -> Handle) -> Result<Owned> {
        let mut handle = ptr::null_mut();
        let status = make(&mut handle);
        self.check(status)?;
        Ok(Owned(handle, release))
    }

    fn check(&self, status: Handle) -> Result<()> {
        if status.is_null() {
            return Ok(());
        }
        let status = Owned(status, self.release_status);
        // SAFETY: a non-null status owns its NUL-terminated message until released.
        bail!("{}", unsafe {
            CStr::from_ptr((self.error_message)(status.0)).to_string_lossy()
        })
    }

    fn tensor<T>(&self, memory: &Owned, data: &mut [T], shape: &[i64], kind: i32) -> Result<Owned> {
        self.create(self.release_value, |value| {
            // SAFETY: the caller keeps `data` alive and sized for `shape` while the tensor exists.
            unsafe {
                (self.create_tensor)(
                    memory.0,
                    data.as_mut_ptr().cast(),
                    size_of_val(data),
                    shape.as_ptr(),
                    shape.len(),
                    kind,
                    value,
                )
            }
        })
    }
}

pub struct Grammar {
    session: Owned,
    memory: Owned,
    _env: Owned,
    api: &'static Api,
    _library: Library,
    tables: Tables,
}

struct Tables {
    vocabulary: HashMap<&'static str, i64>,
    labels: Vec<String>,
    verbs: PathBuf,
}

impl Grammar {
    pub fn load(library: &Path, directory: &Path) -> Result<Self> {
        let config: serde_json::Value =
            serde_json::from_slice(&fs::read(directory.join("config.json"))?)?;
        let labels: Vec<_> = (0..)
            .map_while(|index: usize| config["id2label"][index.to_string()].as_str())
            .map(str::to_owned)
            .collect();
        ensure!(!labels.is_empty(), "missing grammar labels");
        let vocabulary = fs::read_to_string(directory.join("vocab.txt"))?.leak();
        let vocabulary = vocabulary.lines().zip(0..).collect::<HashMap<_, _>>();
        ensure!(
            ["[UNK]", "[CLS]", "[SEP]"].map(|token| vocabulary.contains_key(token)) == [true; 3],
            "incomplete grammar vocabulary"
        );
        let model = CString::new(directory.join("model.int8.onnx").as_os_str().as_bytes())?;

        // SAFETY: this is the bundled ONNX Runtime; its API table lives as long as the library,
        // which this struct keeps loaded. Every pointer passed below outlives its call.
        unsafe {
            let library = Library::new(library)?;
            let base = library.get::<unsafe extern "C" fn() -> *const ApiBase>(b"OrtGetApiBase")?();
            let api = ((*base).get_api)(API_VERSION)
                .as_ref()
                .context("unsupported ONNX Runtime")?;
            let env = api.create(api.release_env, |env| {
                (api.create_env)(3, c"grammar".as_ptr(), env)
            })?;
            let options =
                api.create(api.release_options, |options| (api.create_options)(options))?;
            api.check((api.set_threads)(options.0, THREADS))?;
            api.check((api.add_config)(
                options.0,
                c"session.intra_op.allow_spinning".as_ptr(),
                c"0".as_ptr(),
            ))?;
            let session = api.create(api.release_session, |session| {
                (api.create_session)(env.0, model.as_ptr(), options.0, session)
            })?;
            let memory = api.create(api.release_memory, |memory| (api.cpu_memory)(0, 0, memory))?;
            let grammar = Self {
                session,
                memory,
                _env: env,
                api,
                _library: library,
                tables: Tables {
                    vocabulary,
                    labels,
                    verbs: directory.join("verb-form-vocab.txt"),
                },
            };
            grammar.propose("This is ready.", &mut Known::new())?;
            Ok(grammar)
        }
    }

    pub fn propose(&self, text: &str, known: &mut Known) -> Result<Vec<Edit>> {
        let started = Instant::now();
        let mut verbs = None;
        let mut checked = 0;
        check_new(text, known, |sentence, words| {
            let (tokens, starts) = self.tables.tokens(sentence, words);
            if tokens.len() > MAX_TOKENS || out_of_time(started.elapsed(), checked, tokens.len()) {
                return Ok(None);
            }
            checked += tokens.len();
            let tags = self.tags(tokens, &starts)?;
            self.tables
                .edits(sentence, words, tags, &mut verbs)
                .map(Some)
        })
    }

    fn tags(&self, mut tokens: Vec<i64>, starts: &[usize]) -> Result<Vec<(&str, f32)>> {
        let size = self.tables.labels.len();
        let shape = [1, tokens.len() as i64];
        let mut mask = vec![1_i64; tokens.len()];
        let mut scores = vec![0_f32; tokens.len() * size];
        let output_shape = [1, tokens.len() as i64, size as i64];
        let inputs = [
            self.api.tensor(&self.memory, &mut tokens, &shape, INT64)?,
            self.api.tensor(&self.memory, &mut mask, &shape, INT64)?,
        ];
        let output = self
            .api
            .tensor(&self.memory, &mut scores, &output_shape, FLOAT)?;
        // SAFETY: names, tensors and their buffers all live until the call returns.
        self.api.check(unsafe {
            (self.api.run)(
                self.session.0,
                ptr::null_mut(),
                [c"input_ids".as_ptr(), c"attention_mask".as_ptr()].as_ptr(),
                [inputs[0].0, inputs[1].0].as_ptr(),
                2,
                [c"logits_labels".as_ptr()].as_ptr(),
                1,
                &mut { output.0 },
            )
        })?;
        drop((inputs, output));

        Ok(starts
            .iter()
            .map(|start| self.tables.label(&scores[start * size..][..size]))
            .collect())
    }
}

impl Tables {
    fn tokens(&self, text: &str, words: &[Range<usize>]) -> (Vec<i64>, Vec<usize>) {
        let mut tokens = vec![self.vocabulary["[CLS]"]];
        let mut starts = Vec::new();
        for word in words {
            starts.push(tokens.len());
            let word = text[word.clone()].replace('’', "'");
            let mut rest = word.as_str();
            while let Some(first) = rest.chars().next() {
                let end = rest.find(|character: char| !character.is_alphanumeric());
                let end = end.unwrap_or(rest.len()).max(first.len_utf8());
                self.pieces(&rest[..end], &mut tokens);
                rest = &rest[end..];
            }
        }
        tokens.push(self.vocabulary["[SEP]"]);
        (tokens, starts)
    }

    fn label(&self, scores: &[f32]) -> (&str, f32) {
        let best = (0..scores.len())
            .max_by(|a, b| scores[*a].total_cmp(&scores[*b]))
            .unwrap_or_default();
        let total: f32 = scores
            .iter()
            .map(|score| (score - scores[best]).exp())
            .sum();
        (&self.labels[best], 1.0 / total)
    }

    fn edits(
        &self,
        text: &str,
        words: &[Range<usize>],
        tags: Vec<(&str, f32)>,
        verbs: &mut Option<String>,
    ) -> Result<Vec<Edit>> {
        let mut edits = Vec::new();
        let mut before = "";
        for (word, (label, confidence)) in words.iter().zip(tags) {
            let old = &text[word.clone()];
            let fits = confidence >= CONFIDENCE && before != "$DELETE";
            before = label;
            if fits
                && let Some(new) = self.replacement(old, label, verbs)?
                && new != old
            {
                let mut edit = |new, label: &str| {
                    edits.push((word.start, word.end, new, label.to_owned(), confidence));
                };
                edit(new, label);
                if label == "$TRANSFORM_VERB_VB_VBZ"
                    && let Some(past) = self.verb(old, "VB_VBD", verbs)?
                    && past != old
                {
                    edit(past, "$PAST");
                }
            }
        }
        Ok(edits)
    }

    fn pieces(&self, word: &str, tokens: &mut Vec<i64>) {
        let first = tokens.len();
        let mut start = 0;
        while start < word.len() {
            let prefix = if start == 0 { "" } else { "##" };
            let piece = (start + 1..=word.len()).rev().find_map(|end| {
                let part = word.get(start..end)?;
                let id = self.vocabulary.get(format!("{prefix}{part}").as_str())?;
                Some((end, *id))
            });
            let Some((end, id)) = piece else {
                tokens.truncate(first);
                tokens.push(self.vocabulary["[UNK]"]);
                return;
            };
            tokens.push(id);
            start = end;
        }
    }

    fn replacement(
        &self,
        word: &str,
        label: &str,
        verbs: &mut Option<String>,
    ) -> Result<Option<String>> {
        if let Some(new) = label.strip_prefix("$REPLACE_") {
            return Ok(Some(new.to_owned()));
        }
        if let Some((from, to)) = label
            .strip_prefix("$TRANSFORM_SUF_")
            .and_then(|change| change.split_once('_'))
        {
            return Ok(word.strip_suffix(from).map(|stem| format!("{stem}{to}")));
        }
        match label.strip_prefix("$TRANSFORM_VERB_") {
            Some(change) => self.verb(word, change, verbs),
            None => Ok(None),
        }
    }

    fn verb(&self, word: &str, change: &str, verbs: &mut Option<String>) -> Result<Option<String>> {
        if verbs.is_none() {
            *verbs = Some(fs::read_to_string(&self.verbs)?);
        }
        Ok(verbs
            .iter()
            .flat_map(|verbs| verbs.lines())
            .find_map(|line| {
                let line = line.strip_prefix(word)?.strip_prefix('_')?;
                Some(line.strip_suffix(change)?.strip_suffix(':')?.to_owned())
            }))
    }
}

fn check_new(
    text: &str,
    known: &mut Known,
    mut check: impl FnMut(&str, &[Range<usize>]) -> Result<Option<Vec<Edit>>>,
) -> Result<Vec<Edit>> {
    let mut edits = Vec::new();
    let mut kept = Known::new();
    for mut words in sentences(text) {
        let spoken = words
            .iter()
            .filter(|word| starts_word(&text[word.start..]))
            .count();
        if spoken < 3 {
            continue;
        }
        let start = words[0].start;
        let sentence = &text[start..words[words.len() - 1].end];
        for word in &mut words {
            *word = word.start - start..word.end - start;
        }
        let found = match known.get(sentence) {
            Some(found) => found.clone(),
            None => match check(sentence, &words)? {
                Some(found) => found,
                None => continue,
            },
        };
        for (from, to, new, label, confidence) in found.clone() {
            edits.push((from + start, to + start, new, label, confidence));
        }
        kept.insert(sentence.to_owned(), found);
    }
    *known = kept;
    Ok(edits)
}

fn out_of_time(spent: Duration, checked: usize, next: usize) -> bool {
    checked > 0 && spent + spent * next as u32 / checked as u32 > TIME_LIMIT * 2 / 3
}

fn starts_word(text: &str) -> bool {
    text.starts_with(|character: char| character.is_alphanumeric() || character == '_')
}

fn sentences(text: &str) -> Vec<Vec<Range<usize>>> {
    let mut sentences = vec![Vec::<Range<usize>>::new()];
    let mut end = 0;
    for (start, character) in text.char_indices() {
        if start < end || character.is_whitespace() {
            continue;
        }
        if start > end && text[..end].ends_with(['.', '!', '?']) {
            sentences.push(Vec::new());
        }
        end = start + character.len_utf8();
        if starts_word(&text[start..]) {
            while let Some(next) = text[end..].chars().next()
                && (starts_word(&text[end..])
                    || matches!(next, '\'' | '’') && starts_word(&text[end + next.len_utf8()..]))
            {
                end += next.len_utf8();
            }
        }
        if let Some(sentence) = sentences.last_mut() {
            sentence.push(start..end);
        }
    }
    sentences
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    #[test]
    fn api_fields_match_the_onnxruntime_header() {
        for (offset, index) in [
            (offset_of!(Api, error_message), 2),
            (offset_of!(Api, create_env), 3),
            (offset_of!(Api, create_session), 7),
            (offset_of!(Api, run), 9),
            (offset_of!(Api, create_options), 10),
            (offset_of!(Api, set_threads), 24),
            (offset_of!(Api, create_tensor), 49),
            (offset_of!(Api, cpu_memory), 69),
            (offset_of!(Api, release_env), 92),
            (offset_of!(Api, release_value), 96),
            (offset_of!(Api, release_options), 100),
            (offset_of!(Api, add_config), 130),
        ] {
            assert_eq!(offset, index * size_of::<usize>());
        }
    }

    #[test]
    fn text_splits_into_sentences_and_words_with_source_offsets() {
        let text = "He don’t go.  It's 3.5, ok?\nYes snake_case";
        let words = sentences(text)
            .into_iter()
            .map(|sentence| sentence.into_iter().map(|word| &text[word]).collect())
            .collect::<Vec<Vec<_>>>();
        assert_eq!(
            words,
            [
                vec!["He", "don’t", "go", "."],
                vec!["It's", "3", ".", "5", ",", "ok", "?"],
                vec!["Yes", "snake_case"],
            ]
        );
    }

    #[test]
    fn words_become_tokens_and_only_confident_labels_become_edits() {
        let verbs = tempfile::NamedTempFile::new().unwrap();
        fs::write(verbs.path(), "go_went:VB_VBD\ngo_goes:VB_VBZ\n").unwrap();
        let tables = Tables {
            vocabulary: "[UNK] [CLS] [SEP] go ##ing don ' t in"
                .split(' ')
                .zip(0..)
                .collect(),
            labels: ["$KEEP", "$DELETE"].map(String::from).into(),
            verbs: verbs.path().into(),
        };
        let words = |text| sentences(text).remove(0);

        let text = "going don’t gox in";
        assert_eq!(
            tables.tokens(text, &words(text)),
            (vec![1, 3, 4, 5, 6, 7, 0, 8, 2], vec![1, 3, 6, 7])
        );

        assert_eq!(tables.label(&[0.0, 9_f32.ln()]).0, "$DELETE");
        assert!((tables.label(&[0.0, 9_f32.ln()]).1 - 0.9).abs() < 1e-6);

        let text = "he go have";
        let verb = "$TRANSFORM_VERB_VB_VBZ";
        let edits = |tags: [(&str, f32); 3]| {
            let edits = tables
                .edits(text, &words(text), tags.into(), &mut None)
                .unwrap();
            serde_json::json!(edits).to_string()
        };
        assert_eq!(
            edits([("$KEEP", 1.0), (verb, 0.5), ("$TRANSFORM_SUF_ve_s", 0.75)]),
            format!(
                r#"[[3,5,"goes","{verb}",0.5],[3,5,"went","$PAST",0.5],[6,10,"has","$TRANSFORM_SUF_ve_s",0.75]]"#
            )
        );
        assert_eq!(
            edits([("$KEEP", 1.0), (verb, 0.49), ("$REPLACE_had", 0.75)]),
            r#"[[6,10,"had","$REPLACE_had",0.75]]"#
        );
        assert_eq!(edits([("$DELETE", 0.5), (verb, 0.99), (verb, 0.99)]), "[]");

        let mut read = None;
        tables.verb("go", "VB_VBZ", &mut read).unwrap();
        drop(verbs);
        let past = tables.verb("go", "VB_VBD", &mut read).unwrap();
        assert_eq!(past.as_deref(), Some("went"));
    }

    #[test]
    fn known_sentences_give_the_edits_of_a_full_check_without_running_again() {
        let mut runs = Vec::new();
        let mut check = |text: &str, known: &mut Known| {
            runs.clear();
            let edits = check_new(text, known, |sentence, words| {
                runs.push(sentence.to_owned());
                let goes = words
                    .iter()
                    .filter(|word| sentence[(*word).clone()] == *"go");
                let goes =
                    goes.map(|word| (word.start, word.end, "goes".into(), String::new(), 1.0));
                Ok((!sentence.contains("late")).then(|| goes.collect()))
            });
            (edits.unwrap(), runs.len())
        };
        let text = "He go home. No.  She go there and it go. He go home.";
        let mut known = Known::new();
        let (full, _) = check(text, &mut Known::new());
        let places: Vec<_> = full.iter().map(|edit| (edit.0, edit.1)).collect();
        assert_eq!(places, [(3, 5), (21, 23), (37, 39), (44, 46)]);
        assert_eq!(check("He go home. No.  She go", &mut known).1, 1);
        assert_eq!(check(text, &mut known), (full.clone(), 1));
        assert_eq!(check(text, &mut known), (full, 0));
        assert_eq!(check("It is late. He go home.", &mut known).0.len(), 1);
        assert_eq!(known.keys().collect::<Vec<_>>(), ["He go home."]);
    }

    #[test]
    fn a_check_stops_before_a_sentence_expected_to_pass_two_thirds_of_the_limit() {
        let spent = Duration::from_millis;
        assert!(!out_of_time(spent(101), 0, MAX_TOKENS));
        assert!(!out_of_time(spent(50), 40, 40));
        assert!(out_of_time(spent(51), 40, 40));
        assert!(out_of_time(spent(50), 45, 80));
        assert!(!out_of_time(spent(100), 40, 0));
        assert!(out_of_time(spent(101), 40, 0));
    }
}
