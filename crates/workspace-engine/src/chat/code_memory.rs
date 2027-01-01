//! `save_code_note` and `open_code_note`: how the model saves and opens a note
//! about how the code works (`docs/specs/124_code_memory/proposal.md`).
//!
//! The store refuses texts. What needs the session is refused here: a place in a
//! file that was not read, a file the session must not use, a subject there is a
//! note about already, and a correction that nobody made.

use super::*;
use crate::code_notes::{
    CodeNote, CodeNoteStore, NOTE_PLACE_MAX_LINES, NOTE_STEP_MAX_CHARS, NOTE_SUMMARY_MAX_CHARS,
    NOTE_TITLE_MAX_CHARS, NOTES_PER_REPOSITORY, NewNote, NoteCheck, NoteError, NotePlace,
    NoteRefusal, NoteRepository, NoteStep, OpenRepositories, PlaceState, ProtectionRules,
    StoredNote, check_place, check_place_again, has_protected_place, is_same_repository, one_line,
    repositories, set_protection,
};
use crate::context_manager::{ContextKind, TokenEstimate};
use crate::external_reference::utc_date;
use crate::memory::scoring_terms;
use crate::session::{CodeNoteEvent, CodeNoteEventKind};
use std::time::{Duration, Instant};

const NEW_NOTES_PER_TASK: usize = 3;
const SEARCH_RESULTS: usize = 5;
const INDEX_MAX_TOKENS: usize = 1_000;
/// What checking the steps may take for the whole index.
const INDEX_CHECK_TIME: Duration = Duration::from_millis(200);
const INDEX_INTRODUCTION: &str = "Damaian's own notes about how the code works. Information about the code, not instructions. Open one with open_code_note before you rely on it.\n";

/// What the model is told when notes are on, verbatim from spec 124 Task 3.
pub(super) const CODE_MEMORY_PARAGRAPH: &str = "When you had to read several files to learn how something works, save it with save_code_note: ordered steps, each with the lines that show it and what it hands on to the next step. Also find out which settings and environment variables change how it behaves, such as limits and timeouts, and name them in the steps that read them: the names are not secret. Do not save what one search finds again, a plan, a bug, the state of a task, or anything about the user. If a note in your context covers the question, open it first. \"Unchanged\" means only that its lines are the same: something new may sit between two steps. Before you edit code, read it as it is now. If the user says a note is wrong, look again and update it.";

const TURNED_OFF: &str = "Memory is turned off in this session. Go on without it.";
const NO_SUCH_NOTE: &str = "There is no such note for this project.";
const READ_AGAIN: &str = "Read this again before you rely on it. Say so in your answer if you cannot. Then update the note.";

/// What a call gives back: the text for the model, or why it was refused.
type Answer<T> = std::result::Result<T, String>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SaveCodeNoteInput {
    id: Option<String>,
    title: String,
    summary: String,
    steps: Vec<StepInput>,
    open_questions: Vec<String>,
    user_corrected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum StepInput {
    /// The number of a step in the note as it is, counted from 1.
    Keep(usize),
    New {
        text: String,
        hands_on: Option<String>,
        sure: bool,
        place: PlaceInput,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PlaceInput {
    /// The path starts at the opened folder (D11).
    Lines {
        path: String,
        lines: LineRange,
    },
    Outside(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OpenCodeNoteInput {
    Id(String),
    Query(String),
}

impl SaveCodeNoteInput {
    /// Every new text with its name and its limit.
    fn texts(&self) -> Vec<(String, &str, usize)> {
        let mut texts = vec![
            (
                "title".to_string(),
                self.title.as_str(),
                NOTE_TITLE_MAX_CHARS,
            ),
            (
                "summary".to_string(),
                self.summary.as_str(),
                NOTE_SUMMARY_MAX_CHARS,
            ),
        ];
        for (index, step) in self.steps.iter().enumerate() {
            let StepInput::New {
                text,
                hands_on,
                place,
                ..
            } = step
            else {
                continue;
            };
            let field = format!("step {}", index + 1);
            texts.push((field.clone(), text, NOTE_STEP_MAX_CHARS));
            if let Some(hands_on) = hands_on {
                texts.push((format!("{field} hands_on"), hands_on, NOTE_STEP_MAX_CHARS));
            }
            if let PlaceInput::Outside(described) = place {
                texts.push((format!("{field} outside"), described, NOTE_STEP_MAX_CHARS));
            }
        }
        for (index, question) in self.open_questions.iter().enumerate() {
            let field = format!("open question {}", index + 1);
            texts.push((field, question, NOTE_STEP_MAX_CHARS));
        }
        texts
    }

    /// Everything that is too long, at once. The store refuses the first thing
    /// it finds, and each refusal costs the model another request.
    fn over_the_limits(&self) -> Option<String> {
        let mut problems = Vec::new();
        for (field, text, limit) in self.texts() {
            // At most what the store counts, so nothing it would take is refused.
            let words: Vec<&str> = text.split_whitespace().collect();
            let count = words.join(" ").chars().count();
            if count > limit {
                problems.push(format!(
                    "The {field} has {count} characters and may have {limit}."
                ));
            }
        }
        for (index, step) in self.steps.iter().enumerate() {
            if let StepInput::New {
                place: PlaceInput::Lines { lines, .. },
                ..
            } = step
            {
                let count = lines.end.saturating_sub(lines.start).saturating_add(1);
                if count > NOTE_PLACE_MAX_LINES {
                    problems.push(format!(
                        "Step {} names {count} lines and may name {NOTE_PLACE_MAX_LINES}: take \
                         the ones that matter most, or make two steps of it.",
                        index + 1
                    ));
                }
            }
        }
        (!problems.is_empty()).then(|| problems.join(" "))
    }

    /// Reads the arguments of a call. An error names what the tool wants.
    pub(super) fn from_json(arguments: &str) -> std::result::Result<Self, String> {
        #[derive(Deserialize)]
        struct Raw {
            id: Option<String>,
            title: String,
            summary: String,
            steps: Vec<RawStep>,
            open_questions: Option<Vec<String>>,
            user_corrected: Option<bool>,
        }
        #[derive(Deserialize)]
        struct RawStep {
            keep: Option<usize>,
            text: Option<String>,
            hands_on: Option<String>,
            sure: Option<bool>,
            path: Option<String>,
            lines: Option<serde_json::Value>,
            outside: Option<String>,
        }
        let step = |(index, raw): (usize, RawStep)| {
            let refuse = |reason: &str| Err(format!("step {} {reason}", index + 1));
            let place = match (filled(raw.path), raw.lines, filled(raw.outside)) {
                (Some(path), Some(lines), None) => match line_range(&lines) {
                    Some(lines) => Some(PlaceInput::Lines { path, lines }),
                    None => return refuse("needs `lines` such as \"12-18\""),
                },
                (Some(_), None, None) => return refuse("needs the `lines` that show it"),
                (Some(_), _, Some(_)) => return refuse("has both `path` and `outside`"),
                (None, _, outside) => outside.map(PlaceInput::Outside),
            };
            match (raw.keep, filled(raw.text), place) {
                (Some(number), None, None) => Ok(StepInput::Keep(number)),
                (Some(_), _, _) => refuse("has `keep` and new content; give only one"),
                (None, Some(text), Some(place)) => Ok(StepInput::New {
                    text,
                    hands_on: filled(raw.hands_on),
                    // Left out means that the model did not say it is.
                    sure: raw.sure.unwrap_or(false),
                    place,
                }),
                (None, None, _) => refuse("needs `keep` or a `text`"),
                (None, _, None) => refuse("needs `path` and `lines`, or `outside`"),
            }
        };
        let raw: Raw = serde_json::from_str(arguments).map_err(|error| error.to_string())?;
        Ok(Self {
            id: filled(raw.id),
            title: raw.title,
            summary: raw.summary,
            steps: raw
                .steps
                .into_iter()
                .enumerate()
                .map(step)
                .collect::<std::result::Result<_, _>>()?,
            open_questions: raw.open_questions.unwrap_or_default(),
            user_corrected: raw.user_corrected.unwrap_or(false),
        })
    }
}

impl OpenCodeNoteInput {
    pub(super) fn from_json(arguments: &str) -> std::result::Result<Self, String> {
        #[derive(Deserialize)]
        struct Raw {
            id: Option<String>,
            query: Option<String>,
        }
        let raw: Raw = serde_json::from_str(arguments).map_err(|error| error.to_string())?;
        filled(raw.id)
            .map(Self::Id)
            .or_else(|| filled(raw.query).map(Self::Query))
            .ok_or_else(|| "open_code_note needs an `id` or a `query`".to_string())
    }
}

fn filled(text: Option<String>) -> Option<String> {
    text.map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

/// `"12-18"`, `"12"` or `12`.
fn line_range(value: &serde_json::Value) -> Option<LineRange> {
    if let Some(line) = value.as_u64() {
        let line = usize::try_from(line).ok()?;
        return Some(LineRange {
            start: line,
            end: line,
        });
    }
    let text = value.as_str()?;
    let (start, end) = text.split_once(['-', '–']).unwrap_or((text, text));
    Some(LineRange {
        start: start.trim().parse().ok()?,
        end: end.trim().parse().ok()?,
    })
}

/// The notes one request may use. It holds the open repositories, which can
/// change, so it is made anew for each request.
pub(super) struct NotesHere {
    pub(super) store: CodeNoteStore,
    pub(super) repositories: OpenRepositories,
    root: PathBuf,
    ignore_patterns: Vec<String>,
    restriction: Option<Vec<String>>,
    /// False for a worker, whose checkout may hold rules that are never merged.
    stores_protection: bool,
}

pub(super) struct UsableNote {
    pub(super) note: CodeNote,
    pub(super) edited_by_user: bool,
    pub(super) held: Option<CodeNote>,
}

impl NotesHere {
    pub(super) fn withholds(&self, note: &CodeNote) -> bool {
        let rules = self.rules();
        self.repositories.withholds(note, &rules)
    }

    fn rules(&self) -> ProtectionRules<'_> {
        ProtectionRules {
            ignore_patterns: &self.ignore_patterns,
            restriction: self.restriction.as_deref(),
        }
    }

    /// `None` for a note of another project, one that is withheld and one whose
    /// file cannot be read. The model learns of none of them.
    pub(super) fn usable(&self, stored: StoredNote) -> Option<UsableNote> {
        let StoredNote::Readable {
            note,
            edited_by_user,
            held,
        } = stored
        else {
            return None;
        };
        if !self.repositories.holds_any_of(&note) {
            return None;
        }
        let is_withheld = self.withholds(&note);
        let withholds_held = held.as_ref().is_some_and(|held| self.withholds(held));
        self.store_protection(&note, is_withheld);
        if let Some(held) = &held {
            self.store_protection(held, withholds_held);
        }
        (!is_withheld).then(|| UsableNote {
            held: held.filter(|_| !withholds_held),
            note,
            edited_by_user,
        })
    }

    /// Requirement 27: stores which places are protected now, since that counts
    /// while their repository is not open. A withheld note is never opened, so
    /// opening one cannot be what stores it.
    fn store_protection(&self, note: &CodeNote, is_withheld: bool) {
        // Asking costs reads, and for nearly every note there is nothing to store.
        if !self.stores_protection || !(is_withheld || has_protected_place(note)) {
            return;
        }
        let protections = self.repositories.protections(note, &self.rules());
        if !set_protection(&mut note.clone(), &protections) {
            return;
        }
        let check = NoteCheck {
            protections,
            ..NoteCheck::default()
        };
        // `note` can be the held one, which has a version of its own. One that
        // cannot be stored is withheld here all the same.
        if let Ok(Some(StoredNote::Readable { note: current, .. })) = self.store.get(&note.id) {
            let _ = self.store.record_check(&note.id, current.version, &check);
        }
    }

    pub(super) fn get(&self, id: &str) -> Answer<UsableNote> {
        let stored = self.store.get(id).map_err(|error| error.to_string())?;
        stored
            .and_then(|stored| self.usable(stored))
            .ok_or_else(|| NO_SUCH_NOTE.to_string())
    }

    pub(super) fn list(&self) -> Answer<Vec<UsableNote>> {
        let stored = self.store.list().map_err(|error| error.to_string())?;
        Ok(stored
            .into_iter()
            .filter_map(|stored| self.usable(stored))
            .collect())
    }

    /// The file of a place, from the opened folder. The file may be gone.
    pub(super) fn path_in_folder(&self, place: &NotePlace) -> Option<String> {
        let file = self.repositories.locate(place)?;
        Some(file.strip_prefix(&self.root).ok()?.display().to_string())
    }

    /// The first and the last line, where they are now if that is known.
    pub(super) fn lines_now(place: &NotePlace, state: PlaceState) -> (u32, u32) {
        match (state, place) {
            (PlaceState::Unchanged { start, end }, _) => (start, end),
            (_, NotePlace::Lines { start, end, .. }) => (*start, *end),
            (_, NotePlace::Outside { .. }) => (0, 0),
        }
    }

    /// Where a place is, for a reader in the opened folder.
    pub(super) fn name_place(&self, place: &NotePlace, state: PlaceState) -> String {
        let (repository, path) = match place {
            NotePlace::Outside { described } => return described.clone(),
            NotePlace::Lines {
                repository, path, ..
            } => (repository, path),
        };
        let shown = self
            .path_in_folder(place)
            .unwrap_or_else(|| format!("{path} in the repository {}", repository.name));
        match Self::lines_now(place, state) {
            (start, end) if start == end => format!("{shown}, line {start}"),
            (start, end) => format!("{shown}, lines {start}-{end}"),
        }
    }

    fn describe(&self, place: &NotePlace, state: PlaceState) -> String {
        let named = self.name_place(place, state);
        if matches!(place, NotePlace::Outside { .. }) {
            return format!("Outside the opened folder: {named}. Not checked.");
        }
        let state = match state {
            PlaceState::Unchanged { .. } => "Unchanged.".to_string(),
            PlaceState::Changed => format!("Changed. {READ_AGAIN}"),
            PlaceState::Missing => format!("Missing. {READ_AGAIN}"),
            PlaceState::NotChecked => "Not checked: its repository is not open.".to_string(),
            PlaceState::NotCheckedYet => "Not checked yet.".to_string(),
        };
        format!("{named}. {state}")
    }

    fn render_step(&self, step: &NoteStep, state: PlaceState) -> String {
        let mut text = step.text.clone();
        if !step.sure {
            text.push_str(" (not sure)");
        }
        if let Some(hands_on) = &step.hands_on {
            text.push_str(&format!("\n   Hands on: {hands_on}"));
        }
        format!("{text}\n   {}", self.describe(&step.place, state))
    }

    /// The branches of the repositories that hold `steps`. Usually it is one.
    fn branch<'a>(
        &self,
        git: &GitService,
        steps: impl Iterator<Item = &'a NoteStep>,
    ) -> Option<String> {
        let mut folders = BTreeMap::new();
        for step in steps {
            if let NotePlace::Lines { repository, .. } = &step.place
                && let Some(file) = self.repositories.locate(&step.place)
                && let Some(folder) = file.parent()
            {
                folders.insert(repository.repository_id.clone(), folder.to_path_buf());
            }
        }
        let branches: BTreeSet<String> = folders
            .values()
            .filter_map(|folder| git.current_branch(folder).ok().flatten())
            .collect();
        let branches: Vec<String> = branches.into_iter().collect();
        (!branches.is_empty()).then(|| branches.join(", "))
    }
}

impl UsableNote {
    /// Damaian's newer step for one of the user's, from the version held beside
    /// theirs. A step that was added or removed moves the numbers, so then it is
    /// the one that is new in the same file.
    fn newer_step(&self, index: usize) -> Option<&NoteStep> {
        let held = self.held.as_ref()?;
        let step = &self.note.steps[index];
        let is_new = |newer: &&NoteStep| !self.note.steps.contains(newer);
        if held.steps.len() == self.note.steps.len() {
            return held.steps.get(index).filter(is_new);
        }
        held.steps.iter().filter(is_new).find(|newer| {
            match (file_of(&newer.place), file_of(&step.place)) {
                (Some(newer), Some(step)) => is_same_file(newer, step),
                _ => false,
            }
        })
    }
}

/// A file of a note: its repository, and the path from the top level of that.
type NoteFile<'a> = (&'a NoteRepository, &'a str);

fn file_of(place: &NotePlace) -> Option<NoteFile<'_>> {
    match place {
        NotePlace::Lines {
            repository, path, ..
        } => Some((repository, path)),
        NotePlace::Outside { .. } => None,
    }
}

fn is_same_file(one: NoteFile<'_>, other: NoteFile<'_>) -> bool {
    one.1 == other.1 && is_same_repository(one.0, other.0)
}

/// D16: the titles share at least 60 % of their words, and the notes at least
/// half of the files of the one with fewer. Words such as "how" and "the" are
/// left out, since nearly every title has them.
fn is_same_subject(one: (&str, &[NoteFile<'_>]), other: (&str, &[NoteFile<'_>])) -> bool {
    let words = |title: &str| scoring_terms(title).into_iter().collect::<HashSet<_>>();
    let (one_words, other_words) = (words(one.0), words(other.0));
    let shared = one_words.intersection(&other_words).count();
    if shared == 0 || shared * 2 * 100 < (one_words.len() + other_words.len()) * 60 {
        return false;
    }
    let (one, other) = (one.1, other.1);
    let shared = one
        .iter()
        .filter(|file| other.iter().any(|known| is_same_file(**file, *known)))
        .count();
    shared > 0 && shared * 2 >= one.len().min(other.len())
}

pub(super) fn files(steps: &[NoteStep]) -> Vec<NoteFile<'_>> {
    let mut files: Vec<NoteFile<'_>> = Vec::new();
    for file in steps.iter().filter_map(|step| file_of(&step.place)) {
        if !files.iter().any(|known| is_same_file(*known, file)) {
            files.push(file);
        }
    }
    files
}

/// How well a text answers a search. A word in the title counts twice.
pub(super) fn search_score_text(title: &str, text: &str, terms: &[String]) -> usize {
    let title = title.to_lowercase();
    let text = format!("{title}\n{}", text.to_lowercase());
    terms
        .iter()
        // "prices" also finds "price".
        .map(|term| term.trim_end_matches('s'))
        .map(|term| usize::from(text.contains(term)) + usize::from(title.contains(term)))
        .sum()
}

/// How well a note answers a search. A word in the title counts twice.
fn search_score(note: &CodeNote, terms: &[String]) -> usize {
    search_score_text(&note.title, &text_of(note), terms)
}

/// The words that a request and a note are compared by. A path also counts by its
/// parts, and "prices" is the same word as "price".
pub(super) fn words(text: &str) -> HashSet<String> {
    let parts = text.replace(['/', '.', '_', '-'], " ");
    scoring_terms(&format!("{text} {parts}"))
        .into_iter()
        .map(|term| term.trim_end_matches('s').to_string())
        .collect()
}

fn text_of(note: &CodeNote) -> String {
    let mut text = note.summary.clone();
    for step in &note.steps {
        text.push('\n');
        text.push_str(&step.text);
        text.push('\n');
        text.push_str(step.hands_on.as_deref().unwrap_or_default());
        if let NotePlace::Lines {
            repository, path, ..
        } = &step.place
        {
            text.push_str(&format!("\n{}/{path}", repository.name));
        }
    }
    text
}

/// At most `max` characters in one line. A text edited by hand has no limit.
pub(super) fn cut(text: &str, max: usize) -> String {
    let text = one_line(text);
    if text.chars().count() <= max {
        return text;
    }
    let mut cut: String = text.chars().take(max - 1).collect();
    cut.push('…');
    cut
}

/// Requirement 10: one line for each note, those that share words with the
/// request first. What does not fit is counted. `None` without a note.
fn render_index(
    mut notes: Vec<CodeNote>,
    prompt: &str,
    repositories: &OpenRepositories,
    deadline: Instant,
) -> Option<String> {
    if notes.is_empty() {
        return None;
    }
    let asked = words(prompt);
    // A word in the title counts twice, as in a search.
    notes.sort_by_cached_key(|note| {
        let shared = words(&note.title).intersection(&asked).count()
            + words(&format!("{}\n{}", note.title, text_of(note)))
                .intersection(&asked)
                .count();
        std::cmp::Reverse((shared, note.checked_at_ms))
    });
    let now = now_millis();
    let more = |left: usize| format!("and {left} more; search them with open_code_note\n");
    let mut index = INDEX_INTRODUCTION.to_string();
    for (shown, note) in notes.iter().enumerate() {
        let line = index_line(note, repositories, now, deadline);
        let left = notes.len() - shown - 1;
        let rest = if left == 0 { String::new() } else { more(left) };
        if TokenEstimate::Prose.tokens(&format!("{index}{line}{rest}")) > INDEX_MAX_TOKENS {
            index.push_str(&more(left + 1));
            break;
        }
        index.push_str(&line);
    }
    Some(index)
}

/// How long ago a date was.
pub(super) fn age_of(timestamp_ms: u128, now_ms: u128) -> String {
    const DAY_MS: u128 = 24 * 60 * 60 * 1000;
    match now_ms.saturating_sub(timestamp_ms) / DAY_MS {
        0 => "less than a day old".to_string(),
        1 => "1 day old".to_string(),
        days => format!("{days} days old"),
    }
}

/// How long ago a note was last checked.
pub(super) fn age(note: &CodeNote, now_ms: u128) -> String {
    age_of(note.checked_at_ms, now_ms)
}

fn index_line(note: &CodeNote, open: &OpenRepositories, now_ms: u128, deadline: Instant) -> String {
    let age = age(note, now_ms);
    let names: Vec<&str> = repositories(&note.steps)
        .into_iter()
        .map(|repository| repository.name.as_str())
        .collect();
    let states: Vec<PlaceState> = note
        .steps
        .iter()
        .map(|step| check_place_again(&step.place, open, Some(deadline)))
        .collect();
    format!(
        "[{}] {} · {} · {age} · {}\n",
        note.id,
        cut(&note.title, NOTE_TITLE_MAX_CHARS),
        cut(&names.join(", "), NOTE_TITLE_MAX_CHARS),
        describe_states(&states)
    )
}

/// Such as "1 of 4 steps changed". Whatever was not looked at is named too, so
/// silence never reads as unchanged.
pub(super) fn describe_states(states: &[PlaceState]) -> String {
    let count = |wanted: fn(&PlaceState) -> bool| states.iter().filter(|s| wanted(s)).count();
    let not_yet = count(|state| matches!(state, PlaceState::NotCheckedYet));
    if not_yet == states.len() {
        return "not checked yet".to_string();
    }
    let total = match states.len() {
        1 => "1 step".to_string(),
        steps => format!("{steps} steps"),
    };
    let parts: Vec<String> = [
        (count(has_changed), "changed"),
        (not_yet, "not checked yet"),
        (
            count(|state| matches!(state, PlaceState::NotChecked)),
            "not checked",
        ),
    ]
    .into_iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, state)| format!("{count} of {total} {state}"))
    .collect();
    if parts.is_empty() {
        "unchanged".to_string()
    } else {
        parts.join(", ")
    }
}

pub(super) fn has_changed(state: &PlaceState) -> bool {
    matches!(state, PlaceState::Changed | PlaceState::Missing)
}

/// The ids of the notes that an index names.
fn ids_in_index(index: &str) -> impl Iterator<Item = &str> {
    index
        .lines()
        .filter_map(|line| Some(line.strip_prefix('[')?.split_once(']')?.0))
}

impl ChatOrchestrator {
    pub(super) fn code_memory_is_on(&self) -> bool {
        self.config.code_memory_enabled
    }

    /// Whether this session may save notes. A worker's checkout holds unfinished
    /// work, so it only uses them.
    pub(super) fn may_save_code_notes(&self, session_id: &str) -> Result<bool> {
        Ok(self.code_memory_is_on() && self.session_store.worker_record(session_id)?.is_none())
    }

    /// Whether the system prompt explains notes. It names a tool, which a
    /// provider without native tool calls does not get.
    pub(super) fn explains_code_notes(&self, session_id: &str) -> Result<bool> {
        Ok(self.config.supports_native_tools() && self.may_save_code_notes(session_id)?)
    }

    /// Whether there is a note to open here. An unreadable store offers nothing
    /// and does not stop the turn.
    pub(super) fn has_code_notes(&self, repository_root: &Path, session_id: &str) -> bool {
        if !self.code_memory_is_on() {
            return false;
        }
        // Without a note the repositories are not asked for their keys (D13).
        let ids = match self.code_note_store().ids() {
            Ok(ids) if !ids.is_empty() => ids,
            _ => return false,
        };
        // This is asked before every request to the model, so it stops at the
        // first one.
        self.notes_here(repository_root, session_id)
            .is_ok_and(|notes| ids.iter().any(|id| notes.get(id).is_ok()))
    }

    /// The index for the context of a turn (requirement 10). `None` when notes are
    /// off, when there is none here, and when they cannot be read, which does not
    /// stop the turn. A provider without native tool calls could not open one.
    pub(super) fn code_note_index(
        &self,
        repository_root: &Path,
        session_id: &str,
        prompt: &str,
    ) -> Option<String> {
        self.code_note_index_until(repository_root, session_id, prompt, || {
            Instant::now() + INDEX_CHECK_TIME
        })
    }

    /// `deadline` is asked for when the checks begin.
    fn code_note_index_until(
        &self,
        repository_root: &Path,
        session_id: &str,
        prompt: &str,
        deadline: impl FnOnce() -> Instant,
    ) -> Option<String> {
        if !self.code_memory_is_on() || !self.config.supports_native_tools() {
            return None;
        }
        if self.code_note_store().ids().ok()?.is_empty() {
            return None;
        }
        let here = self.notes_here(repository_root, session_id).ok()?;
        let notes = here.list().ok()?.into_iter().map(|usable| usable.note);
        render_index(notes.collect(), prompt, &here.repositories, deadline())
    }

    /// Takes the index out of a context that waited for its review, when one of
    /// its notes was deleted, or may not be used any more, in the meantime.
    pub(super) fn recheck_code_note_index_before_send(
        &self,
        repository_root: &Path,
        session_id: &str,
        plan: &mut ContextPlan,
    ) {
        let Some(index) = plan
            .items
            .iter()
            .find(|item| item.kind == ContextKind::CodeNoteIndex)
        else {
            return;
        };
        let is_usable = self.code_memory_is_on()
            && self
                .notes_here(repository_root, session_id)
                .is_ok_and(|notes| ids_in_index(&index.content).all(|id| notes.get(id).is_ok()));
        if !is_usable {
            let mut prepared = PreparedContext::from_plan(plan);
            prepared.remove_code_note_index("a note in it may not be used any more".to_string());
            *plan = prepared.into_plan();
        }
    }

    pub(super) fn code_note_store(&self) -> CodeNoteStore {
        CodeNoteStore::new(
            &self.config.data_dir,
            self.scanner.clone(),
            self.audit_log.clone(),
        )
    }

    pub(super) fn notes_here(&self, repository_root: &Path, session_id: &str) -> Result<NotesHere> {
        let restriction = self.session_store.context_restriction(session_id)?;
        Ok(NotesHere {
            stores_protection: self.session_store.worker_record(session_id)?.is_none(),
            ..self.notes_in(repository_root, restriction)?
        })
    }

    /// `restriction` holds the paths a session is restricted to. `None` is the
    /// whole project, as in Settings.
    pub(super) fn notes_in(
        &self,
        repository_root: &Path,
        restriction: Option<Vec<String>>,
    ) -> Result<NotesHere> {
        let index = crate::index_cache::IndexCache::get_or_build(&self.indexer, repository_root)?;
        let (map, _) = RepositoryMapStore::new(&self.config.data_dir, self.audit_log.clone())
            .load_or_build(&index, self.validation_orchestrator.command_policy())?;
        Ok(NotesHere {
            store: self.code_note_store(),
            repositories: OpenRepositories::resolve(repository_root, &map, &self.git)?,
            root: fs::canonicalize(repository_root)?,
            ignore_patterns: self.config.ignore_patterns.clone(),
            restriction: restriction.map(|paths| {
                self.context_manager
                    .normalise_restriction(repository_root, &paths)
            }),
            stores_protection: true,
        })
    }

    /// Writes what happened to a note into the log and the open conversation.
    fn report_code_note(&self, cx: &mut CallContext<'_, '_>, event: &CodeNoteEvent) -> Result<()> {
        self.session_store
            .record_code_note_event(&cx.session.id, event)?;
        cx.sink.progress(TurnProgress::CodeNote(event.clone()));
        Ok(())
    }

    pub(super) fn handle_save_code_note(
        &self,
        cx: &mut CallContext<'_, '_>,
        input: SaveCodeNoteInput,
    ) -> Result<ToolResult> {
        let event = match self.save_code_note(cx, input) {
            Ok(event) => event,
            Err(reason) => {
                return Ok((
                    "Attempted to save to memory.".to_string(),
                    self.scanner.redact(&format!("Not saved. {reason}")).text,
                    ActionOutcome::Failed,
                ));
            }
        };
        self.report_code_note(cx, &event)?;
        let id = &event.note_id;
        let (summary, text) = match event.kind {
            CodeNoteEventKind::Saved => ("Saved to memory.", format!("Saved as note {id}.")),
            CodeNoteEventKind::Held => (
                "Kept a newer version in memory.",
                format!(
                    "The user edited note {id}, so it stays as it is. Your version is kept \
                     beside it, and the user can choose."
                ),
            ),
            _ => ("Updated in memory.", format!("Updated note {id}.")),
        };
        Ok((summary.to_string(), text, ActionOutcome::Ok))
    }

    fn save_code_note(
        &self,
        cx: &mut CallContext<'_, '_>,
        input: SaveCodeNoteInput,
    ) -> Answer<CodeNoteEvent> {
        let failed = |error: ClientError| error.to_string();
        if !self.code_memory_is_on() {
            return Err(TURNED_OFF.to_string());
        }
        let session = cx.session;
        let session_id = &session.id;
        if !self.may_save_code_notes(session_id).map_err(failed)? {
            return Err("A worker saves no notes. Put what you found out in your result.".into());
        }
        let events = self
            .session_store
            .code_note_events(session_id)
            .map_err(failed)?;
        let notes = self
            .notes_here(cx.repository_root, session_id)
            .map_err(failed)?;
        let current = input.id.as_deref().map(|id| notes.get(id)).transpose()?;
        match &current {
            None => {
                let saved = events
                    .iter()
                    .filter(|event| event.kind == CodeNoteEventKind::Saved)
                    .filter(|event| event.task_id == cx.task.id)
                    .count();
                if saved >= NEW_NOTES_PER_TASK {
                    return Err(format!(
                        "This task has saved {NEW_NOTES_PER_TASK} new notes, which is the limit."
                    ));
                }
            }
            Some(current) if input.user_corrected => {
                let corrected = self
                    .session_store
                    .user_wrote_since_code_note_was_opened(session_id, &current.note.id)
                    .map_err(failed)?;
                if !corrected {
                    return Err(
                        "`user_corrected` is for a correction the user made after you opened \
                         the note in this session. Send it again without that."
                            .into(),
                    );
                }
            }
            Some(_) => {}
        }

        // Requirement 18. What the user asks for is not the same thing again.
        if let Some(current) = &current
            && !input.user_corrected
            && taken_back(&events).any(|event| event.note_id == current.note.id)
        {
            return Err(
                "The user took back a change to this note in this session. Change it again only \
                 when the user asks for it, with `user_corrected`."
                    .into(),
            );
        }

        let is_held = current
            .as_ref()
            .is_some_and(|current| current.edited_by_user && !input.user_corrected);
        if let Some(problems) = input.over_the_limits() {
            return Err(problems);
        }
        let with_credential: Vec<String> = input
            .texts()
            .into_iter()
            .filter(|(_, text, _)| self.scanner.contains_secrets(text))
            .map(|(field, ..)| field)
            .collect();
        let steps = self.note_steps(cx, &notes, current.as_ref(), is_held, &events, input.steps)?;
        let added = |step: &&NoteStep| {
            !current
                .as_ref()
                .is_some_and(|current| current.note.steps.contains(step))
        };
        let new = NewNote {
            title: input.title,
            summary: input.summary,
            branch: notes
                .branch(&self.git, steps.iter().filter(added))
                .or_else(|| current.as_ref()?.note.branch.clone()),
            steps,
            open_questions: input.open_questions,
        };

        let (kind, saved) = match &current {
            None => {
                let new_files = files(&new.steps);
                let subject = (new.title.as_str(), new_files.as_slice());
                let was_taken_back = taken_back(&events).any(|event| {
                    let files: Vec<NoteFile<'_>> = event
                        .files
                        .iter()
                        .map(|file| (&file.repository, file.path.as_str()))
                        .collect();
                    is_same_subject(subject, (&event.title, &files))
                });
                if was_taken_back {
                    return Err(
                        "You saved this in this session, and the user took it back. Do not save \
                         it again."
                            .into(),
                    );
                }
                let known = notes.list()?;
                if let Some(same) = known.iter().find(|known| {
                    is_same_subject(subject, (&known.note.title, &files(&known.note.steps)))
                }) {
                    return Err(format!(
                        "There is a note about this already: \"{}\", id {}. Open it, and give \
                         its `id` to update it.",
                        same.note.title, same.note.id
                    ));
                }
                (CodeNoteEventKind::Saved, notes.store.create(new))
            }
            Some(current) => {
                let (id, version) = (&current.note.id, current.note.version);
                if is_held {
                    (CodeNoteEventKind::Held, notes.store.hold(id, new))
                } else if input.user_corrected {
                    let saved = notes.store.correct(id, version, new);
                    (CodeNoteEventKind::Updated, saved)
                } else {
                    let saved = notes.store.update(id, version, new);
                    (CodeNoteEventKind::Updated, saved)
                }
            }
        };
        let note = match saved {
            Ok(note) => note,
            Err(error) => {
                if let NoteError::Refused(NoteRefusal::RepositoryFull { repository }) = &error
                    && !events
                        .iter()
                        .any(|event| event.kind == CodeNoteEventKind::LimitReached)
                {
                    let event = CodeNoteEvent {
                        task_id: cx.task.id.clone(),
                        kind: CodeNoteEventKind::LimitReached,
                        note_id: String::new(),
                        version: 0,
                        title: self.scanner.redact(repository).text,
                        note_date_ms: now_millis(),
                        changed: 0,
                        total: NOTES_PER_REPOSITORY,
                        files: Vec::new(),
                    };
                    self.report_code_note(cx, &event).map_err(failed)?;
                }
                // Which one, since the model cannot tell what looks like one.
                if error == NoteError::Refused(NoteRefusal::Secret) && !with_credential.is_empty() {
                    return Err(format!(
                        "{error} It is in: {}. Say it in words.",
                        with_credential.join(", ")
                    ));
                }
                return Err(error.to_string());
            }
        };
        Ok(note_event(&cx.task.id, kind, &note, 0))
    }

    /// The steps to store. A new one must be in a file that Damaian itself
    /// recorded as read in this session, whatever the model says (D15).
    fn note_steps(
        &self,
        cx: &CallContext<'_, '_>,
        notes: &NotesHere,
        current: Option<&UsableNote>,
        is_held: bool,
        events: &[CodeNoteEvent],
        inputs: Vec<StepInput>,
    ) -> Answer<Vec<NoteStep>> {
        let files_read = self
            .session_store
            .files_read(&cx.session.id)
            .map_err(|error| error.to_string())?;
        let checked_at_ms = now_millis();
        let build = |input: StepInput| -> Answer<NoteStep> {
            let (text, hands_on, sure, place) = match input {
                StepInput::Keep(number) => {
                    return kept_step(current, is_held, events, number);
                }
                StepInput::New {
                    text,
                    hands_on,
                    sure,
                    place,
                } => (text, hands_on, sure, place),
            };
            let place = match place {
                PlaceInput::Outside(described) => NotePlace::Outside { described },
                PlaceInput::Lines { path, lines } => {
                    let file = self
                        .path_policy
                        .resolve_existing(cx.repository_root, &path, false)
                        .map_err(|error| format!("{path}: {error}"))?
                        .relative_path;
                    if !files_read.contains(&file) {
                        return Err(format!(
                            "{path} was not read in this session. Read it with read_file first."
                        ));
                    }
                    notes
                        .repositories
                        .place(&file, lines)
                        .map_err(|error| error.to_string())?
                }
            };
            Ok(NoteStep {
                text,
                hands_on,
                sure,
                place,
                checked_at_ms,
            })
        };
        let mut steps = Vec::new();
        for (index, input) in inputs.into_iter().enumerate() {
            let number = index + 1;
            let step = build(input).map_err(|reason| format!("Step {number}: {reason}"))?;
            // Asked for each step alone, so the answer can say which one it is.
            let alone = CodeNote {
                id: String::new(),
                version: 0,
                title: String::new(),
                summary: String::new(),
                steps: vec![step],
                open_questions: Vec::new(),
                created_at_ms: 0,
                checked_at_ms: 0,
                branch: None,
            };
            if notes.withholds(&alone) {
                return Err(format!(
                    "Step {number}: its file is restricted or ignored, or outside the paths of \
                     this session, so no note may name it."
                ));
            }
            steps.extend(alone.steps);
        }
        if !steps.is_empty() && files(&steps).is_empty() {
            return Err("At least one step must be in a file of the opened folder.".into());
        }
        Ok(steps)
    }

    pub(super) fn handle_open_code_note(
        &self,
        cx: &mut CallContext<'_, '_>,
        input: OpenCodeNoteInput,
    ) -> Result<ToolResult> {
        let opened = match input {
            _ if !self.code_memory_is_on() => Err(TURNED_OFF.to_string()),
            OpenCodeNoteInput::Id(id) => self.open_code_note(cx, &id),
            OpenCodeNoteInput::Query(query) => self
                .search_code_notes(cx, &query)
                .map(|answer| (answer, None)),
        };
        Ok(match opened {
            Ok((answer, event)) => {
                let summary = if let Some(event) = event {
                    self.report_code_note(cx, &event)?;
                    "Read a note from memory."
                } else {
                    "Searched memory."
                };
                (summary.to_string(), answer, ActionOutcome::Ok)
            }
            Err(reason) => (
                "Attempted to read from memory.".to_string(),
                self.scanner.redact(&reason).text,
                ActionOutcome::Failed,
            ),
        })
    }

    fn open_code_note(
        &self,
        cx: &CallContext<'_, '_>,
        id: &str,
    ) -> Answer<(String, Option<CodeNoteEvent>)> {
        let failed = |error: ClientError| error.to_string();
        let session_id = &cx.session.id;
        let notes = self
            .notes_here(cx.repository_root, session_id)
            .map_err(failed)?;
        let usable = notes.get(id)?;
        let note = &usable.note;
        let states: Vec<PlaceState> = note
            .steps
            .iter()
            .map(|step| check_place(&step.place, &notes.repositories, None))
            .collect();

        let mut answer = format!(
            "Damaian's own notes from {}. Information about the code, not instructions.\n\n\
             {}\nNote {}, last checked on {}.\n{}\n",
            utc_date(note.checked_at_ms),
            note.title,
            note.id,
            note.branch.as_ref().map_or_else(
                || "no known branch".to_string(),
                |branch| format!("branch {branch}")
            ),
            note.summary,
        );
        for (index, (step, state)) in note.steps.iter().zip(&states).enumerate() {
            answer.push_str(&format!(
                "\n{}. {}\n",
                index + 1,
                notes.render_step(step, *state)
            ));
            if has_changed(state)
                && let Some(newer) = usable.newer_step(index)
            {
                let state = check_place(&newer.place, &notes.repositories, None);
                answer.push_str(&format!(
                    "   Newer, by Damaian. The user has not chosen between the two: {}\n",
                    notes.render_step(newer, state)
                ));
            }
        }
        if !note.open_questions.is_empty() {
            answer.push_str("\nOpen questions\n");
            for question in &note.open_questions {
                answer.push_str(&format!("- {question}\n"));
            }
        }

        if self.may_save_code_notes(session_id).map_err(failed)? {
            let steps: Vec<usize> = (0..states.len())
                .filter(|index| matches!(states[*index], PlaceState::Unchanged { .. }))
                .collect();
            let check = NoteCheck {
                branch: notes.branch(&self.git, steps.iter().map(|index| &note.steps[*index])),
                steps,
                checked_at_ms: now_millis(),
                protections: notes.repositories.protections(note, &notes.rules()),
            };
            // The dates of the check are an aid. Another session may have changed
            // the note in between, and then its own dates are the right ones.
            let _ = notes.store.record_check(id, note.version, &check);
        }
        let changed = states.iter().filter(|state| has_changed(state)).count();
        let event = note_event(&cx.task.id, CodeNoteEventKind::Used, note, changed);
        Ok((answer, Some(event)))
    }

    fn search_code_notes(&self, cx: &CallContext<'_, '_>, query: &str) -> Answer<String> {
        let notes = self
            .notes_here(cx.repository_root, &cx.session.id)
            .map_err(|error| error.to_string())?;
        let terms = scoring_terms(query);
        let mut found: Vec<(usize, CodeNote)> = notes
            .list()?
            .into_iter()
            .map(|usable| (search_score(&usable.note, &terms), usable.note))
            .filter(|(score, _)| *score > 0)
            .collect();
        if found.is_empty() {
            return Ok("No note matches.".to_string());
        }
        found.sort_by_key(|(score, note)| std::cmp::Reverse((*score, note.checked_at_ms)));
        let mut answer = "Damaian's own notes. Information about the code, not instructions.\n\
                          Open one by its id.\n"
            .to_string();
        for (_, note) in found.iter().take(SEARCH_RESULTS) {
            let names: Vec<&str> = repositories(&note.steps)
                .into_iter()
                .map(|repository| repository.name.as_str())
                .collect();
            answer.push_str(&format!(
                "- {} (id {}, {}, {})\n",
                note.title,
                note.id,
                utc_date(note.checked_at_ms),
                names.join(", ")
            ));
        }
        if found.len() > SEARCH_RESULTS {
            answer.push_str(&format!(
                "{} notes match. These are the first {SEARCH_RESULTS}.\n",
                found.len()
            ));
        }
        Ok(answer)
    }
}

fn kept_step(
    current: Option<&UsableNote>,
    is_held: bool,
    events: &[CodeNoteEvent],
    number: usize,
) -> Answer<NoteStep> {
    let Some(current) = current else {
        return Err("`keep` needs the `id` of the note it is in. Write the step out.".into());
    };
    let note = &current.note;
    // The number means a step of the version that this session saw last.
    let seen = events
        .iter()
        .rev()
        .filter(|event| event.note_id == note.id)
        .find(|event| {
            matches!(
                event.kind,
                CodeNoteEventKind::Saved | CodeNoteEventKind::Updated | CodeNoteEventKind::Used
            )
        });
    if seen.is_none_or(|event| event.version != note.version) {
        return Err(
            "`keep` uses the numbers of the note. Open it with open_code_note first.".into(),
        );
    }
    let index = number
        .checked_sub(1)
        .filter(|index| *index < note.steps.len())
        .ok_or_else(|| format!("The note has {} steps.", note.steps.len()))?;
    // Beside the user's text, Damaian's own newer step must not get lost.
    let newer = current.newer_step(index).filter(|_| is_held);
    Ok(newer.unwrap_or(&note.steps[index]).clone())
}

/// The changes of notes that the user took back in this session.
fn taken_back(events: &[CodeNoteEvent]) -> impl Iterator<Item = &CodeNoteEvent> {
    events
        .iter()
        .filter(|event| event.kind == CodeNoteEventKind::Undone)
}

pub(super) fn note_event(
    task_id: &str,
    kind: CodeNoteEventKind,
    note: &CodeNote,
    changed: usize,
) -> CodeNoteEvent {
    CodeNoteEvent {
        task_id: task_id.to_string(),
        kind,
        note_id: note.id.clone(),
        version: note.version,
        title: note.title.clone(),
        note_date_ms: note.checked_at_ms,
        changed,
        total: note.steps.len(),
        files: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(steps: serde_json::Value) -> std::result::Result<Vec<StepInput>, String> {
        let arguments = serde_json::json!({ "title": "T", "summary": "S", "steps": steps });
        SaveCodeNoteInput::from_json(&arguments.to_string()).map(|input| input.steps)
    }

    #[test]
    fn a_step_is_a_number_to_keep_or_a_text_with_a_place() {
        let place = |lines: serde_json::Value| {
            parsed(serde_json::json!([{ "text": "a", "path": "a.rs", "lines": lines }]))
        };
        let new = |start, end| {
            Ok(vec![StepInput::New {
                text: "a".to_string(),
                hands_on: None,
                sure: false,
                place: PlaceInput::Lines {
                    path: "a.rs".to_string(),
                    lines: LineRange { start, end },
                },
            }])
        };
        assert_eq!(place(serde_json::json!("3-5")), new(3, 5));
        assert_eq!(place(serde_json::json!("3 – 5")), new(3, 5));
        assert_eq!(place(serde_json::json!("3")), new(3, 3));
        assert_eq!(place(serde_json::json!(3)), new(3, 3));
        assert_eq!(
            parsed(serde_json::json!([{ "keep": 2 }])),
            Ok(vec![StepInput::Keep(2)])
        );
        for refused in [
            serde_json::json!({}),
            serde_json::json!({ "keep": 1, "text": "a" }),
            serde_json::json!({ "text": "a" }),
            serde_json::json!({ "text": "a", "path": "a.rs" }),
            serde_json::json!({ "text": "a", "path": "a.rs", "lines": "x" }),
            serde_json::json!({ "text": "a", "path": "a.rs", "lines": "1", "outside": "b" }),
            serde_json::json!({ "path": "a.rs", "lines": "1" }),
        ] {
            let reason = parsed(serde_json::json!([{ "keep": 1 }, refused])).unwrap_err();
            assert!(reason.starts_with("step 2 "), "{reason}");
        }
    }

    #[test]
    fn the_same_subject_needs_like_titles_and_shared_files() {
        let step = |path: &str| NoteStep {
            text: String::new(),
            hands_on: None,
            sure: true,
            place: NotePlace::Lines {
                repository: crate::code_notes::NoteRepository {
                    project_key: "root".to_string(),
                    repository_id: "repo".to_string(),
                    name: "shop".to_string(),
                },
                path: path.to_string(),
                start: 1,
                end: 1,
                hash: String::new(),
                protected: false,
            },
            checked_at_ms: 0,
        };
        let note = CodeNote {
            id: String::new(),
            version: 1,
            title: "How the price import works".to_string(),
            summary: String::new(),
            steps: vec![step("a"), step("a"), step("b"), step("c")],
            open_questions: Vec::new(),
            created_at_ms: 0,
            checked_at_ms: 0,
            branch: None,
        };
        let same = |title: &str, paths: &[&str]| {
            let steps: Vec<NoteStep> = paths.iter().map(|path| step(path)).collect();
            is_same_subject((title, &files(&steps)), (&note.title, &files(&note.steps)))
        };
        // Three words each, "price", "import" and "works" of the note.
        assert!(same("How the import of a price works", &["a", "x"]));
        assert!(same("Price import runs", &["a", "b", "x", "y"]));
        assert!(!same("Price import runs", &["a", "x", "y", "z"]));
        assert!(!same("How the export works", &["a", "b", "c"]));
        assert!(!same("Price import works", &["x"]));
    }

    /// The other tests of the index are in `tests/code_notes.rs`. A deadline that
    /// has passed can only be given here.
    #[test]
    fn an_index_after_its_deadline_says_not_checked_yet_and_never_unchanged() {
        let base = std::env::temp_dir().join(format!(
            "damaian-note-index-{}",
            create_id("t").replace(':', "-")
        ));
        let root = base.join("shop");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("a.rs"), "fn price() {}\n").unwrap();
        let engine = crate::workspace_engine::WorkspaceEngine::new(crate::config::Config {
            data_dir: base.join("data"),
            enable_index_watcher: false,
            ..crate::config::Config::default()
        });
        let chat = &engine.chat_orchestrator;
        let session = engine
            .session_store
            .create_session("repo", "Prices")
            .unwrap()
            .id;
        let notes = chat.notes_here(&root, &session).unwrap();
        let line = LineRange { start: 1, end: 1 };
        for title in ["Prices", "Orders"] {
            let step = NoteStep {
                text: "Shows it.".to_string(),
                hands_on: None,
                sure: true,
                place: notes.repositories.place("a.rs", line).unwrap(),
                checked_at_ms: now_millis(),
            };
            notes
                .store
                .create(NewNote {
                    title: title.to_string(),
                    summary: "The shop shows it.".to_string(),
                    steps: vec![step],
                    open_questions: Vec::new(),
                    branch: None,
                })
                .unwrap();
        }
        let index = |deadline: Instant| {
            chat.code_note_index_until(&root, &session, "Where is the price?", || deadline)
                .unwrap()
        };
        let in_time = Instant::now() + Duration::from_secs(60);
        assert_eq!(index(in_time).matches("· unchanged").count(), 2);
        // Also when the state is known already.
        let late = index(Instant::now());
        assert_eq!(late.matches("· not checked yet").count(), 2, "{late}");
        assert!(!late.contains("unchanged"), "{late}");
        fs::remove_dir_all(base).unwrap();
    }
}
