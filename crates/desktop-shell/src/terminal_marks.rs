//! What the shell reports about its commands, and the readable end of a
//! command's output (spec 123).
//!
//! The zsh integration (`terminal_integration.zsh`) prints a mark when a command
//! starts and when it ends. [`MarkReader`] takes those marks out of the
//! terminal's output again, so the page never sees them.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

/// The most text [`OutputTail`] gives back.
pub const OUTPUT_TAIL_BYTES: usize = 64 * 1024;

#[derive(Clone, PartialEq, Eq)]
pub enum ShellMark {
    CommandStarted,
    /// The text the user submitted, as preexec's first argument gave it.
    CommandText {
        text: String,
        truncated: bool,
    },
    CommandEnded {
        exit_code: i32,
    },
    Folder(PathBuf),
}

impl std::fmt::Debug for ShellMark {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CommandStarted => formatter.write_str("CommandStarted"),
            Self::CommandText { truncated, .. } => formatter
                .debug_struct("CommandText")
                .field("text", &"<hidden>")
                .field("truncated", truncated)
                .finish(),
            Self::CommandEnded { exit_code } => formatter
                .debug_struct("CommandEnded")
                .field("exit_code", exit_code)
                .finish(),
            Self::Folder(folder) => formatter.debug_tuple("Folder").field(folder).finish(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellChunk {
    Text(Vec<u8>),
    Mark(ShellMark),
}

/// The most command text the integration reports. Longer commands are cut
/// before they are escaped.
pub const MAX_COMMAND_BYTES: usize = 4 * 1024;

/// Longer than any path in percent-encoded form. It bounds how much output is
/// held back while a folder mark is incomplete.
const MAX_FOLDER_BYTES: usize = 16 * 1024;
/// Three bytes for every byte of command text at worst.
const MAX_ENCODED_COMMAND_BYTES: usize = MAX_COMMAND_BYTES * 3;

const ENDED_PREFIX: &str = "\x1b]133;D;";
const ESCAPE: u8 = 0x1b;
const BELL: u8 = 0x07;

/// Separates the shell's marks from the terminal's output.
///
/// Only a mark with this session's nonce counts. Everything else, including
/// marks printed by other programs, stays text byte for byte.
pub struct MarkReader {
    /// The start mark, whole.
    started: String,
    /// What comes before the command text's flag in a command mark.
    command: String,
    /// What follows the exit code in an end mark.
    ended_suffix: String,
    /// What comes before the path in a folder mark.
    folder: String,
    /// The end of the output so far, when it may be the start of a mark.
    held: Vec<u8>,
}

enum Parsed {
    Mark(ShellMark, usize),
    Incomplete,
    Text,
}

impl MarkReader {
    pub fn new(nonce: &str) -> Self {
        Self {
            started: format!("\x1b]133;C;k={nonce}\x07"),
            command: format!("\x1b]133;T;k={nonce};"),
            ended_suffix: format!(";k={nonce}\x07"),
            folder: format!("\x1b]7;k={nonce};file://"),
            held: Vec::new(),
        }
    }

    pub fn push(&mut self, bytes: &[u8]) -> Vec<ShellChunk> {
        let mut input = std::mem::take(&mut self.held);
        input.extend_from_slice(bytes);

        let mut chunks = Vec::new();
        let mut text_start = 0;
        let mut position = 0;
        while let Some(offset) = input[position..].iter().position(|byte| *byte == ESCAPE) {
            position += offset;
            match self.parse(&input[position..]) {
                Parsed::Mark(mark, length) => {
                    if position > text_start {
                        chunks.push(ShellChunk::Text(input[text_start..position].to_vec()));
                    }
                    chunks.push(ShellChunk::Mark(mark));
                    position += length;
                    text_start = position;
                }
                Parsed::Incomplete => {
                    self.held = input.split_off(position);
                    break;
                }
                Parsed::Text => position += 1,
            }
        }
        if input.len() > text_start {
            chunks.push(ShellChunk::Text(input.split_off(text_start)));
        }
        chunks
    }

    /// What was held back when the output ended.
    pub fn finish(self) -> Vec<u8> {
        self.held
    }

    fn parse(&self, bytes: &[u8]) -> Parsed {
        if bytes.starts_with(self.started.as_bytes()) {
            return Parsed::Mark(ShellMark::CommandStarted, self.started.len());
        }
        if let Some(rest) = bytes.strip_prefix(self.command.as_bytes()) {
            return parse_command(rest, self.command.len());
        }
        if let Some(rest) = bytes.strip_prefix(ENDED_PREFIX.as_bytes()) {
            return parse_ended(rest, &self.ended_suffix, ENDED_PREFIX.len());
        }
        if let Some(rest) = bytes.strip_prefix(self.folder.as_bytes()) {
            return parse_folder(rest, self.folder.len());
        }
        if [
            self.started.as_str(),
            self.command.as_str(),
            ENDED_PREFIX,
            self.folder.as_str(),
        ]
        .iter()
        .any(|mark| mark.as_bytes().starts_with(bytes))
        {
            return Parsed::Incomplete;
        }
        Parsed::Text
    }
}

fn parse_ended(rest: &[u8], suffix: &str, prefix_len: usize) -> Parsed {
    let digits = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
    // An exit code has at most three digits; ten is all an `i32` can hold.
    if digits > 10 {
        return Parsed::Text;
    }
    let after = &rest[digits..];
    if after.is_empty() {
        return Parsed::Incomplete;
    }
    let exit_code = std::str::from_utf8(&rest[..digits])
        .ok()
        .and_then(|code| code.parse().ok());
    match exit_code {
        Some(exit_code) if after.starts_with(suffix.as_bytes()) => Parsed::Mark(
            ShellMark::CommandEnded { exit_code },
            prefix_len + digits + suffix.len(),
        ),
        Some(_) if suffix.as_bytes().starts_with(after) => Parsed::Incomplete,
        _ => Parsed::Text,
    }
}

fn parse_folder(rest: &[u8], prefix_len: usize) -> Parsed {
    // The integration escapes everything else, so another byte means that this
    // is not one of its marks.
    let length = rest
        .iter()
        .take(MAX_FOLDER_BYTES + 1)
        .take_while(|byte| byte.is_ascii_graphic())
        .count();
    if length > MAX_FOLDER_BYTES {
        return Parsed::Text;
    }
    match rest.get(length) {
        None => Parsed::Incomplete,
        Some(&BELL) => Parsed::Mark(
            ShellMark::Folder(decode_folder(&rest[..length])),
            prefix_len + length + 1,
        ),
        Some(_) => Parsed::Text,
    }
}

fn parse_command(rest: &[u8], prefix_len: usize) -> Parsed {
    let Some(&flag) = rest.first() else {
        return Parsed::Incomplete;
    };
    if !matches!(flag, b'0' | b'1') {
        return Parsed::Text;
    }
    let Some(&separator) = rest.get(1) else {
        return Parsed::Incomplete;
    };
    if separator != b';' {
        return Parsed::Text;
    }
    let body = &rest[2..];
    let length = body
        .iter()
        .take(MAX_ENCODED_COMMAND_BYTES + 1)
        .take_while(|byte| is_command_body(**byte))
        .count();
    if length > MAX_ENCODED_COMMAND_BYTES {
        return Parsed::Text;
    }
    match body.get(length) {
        None => Parsed::Incomplete,
        Some(&BELL) => Parsed::Mark(
            ShellMark::CommandText {
                text: String::from_utf8_lossy(&decode_bytes(&body[..length])).into_owned(),
                truncated: flag == b'1',
            },
            prefix_len + 2 + length + 1,
        ),
        Some(_) => Parsed::Text,
    }
}

fn is_command_body(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'_' | b'~' | b'-' | b'%')
}

fn decode_bytes(encoded: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(encoded.len());
    let mut index = 0;
    while index < encoded.len() {
        let escaped = (encoded[index] == b'%')
            .then(|| encoded.get(index + 1..index + 3))
            .flatten()
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        bytes.push(escaped.unwrap_or(encoded[index]));
        index += if escaped.is_some() { 3 } else { 1 };
    }
    bytes
}

/// Decodes to bytes, because a macOS path need not be valid UTF-8 everywhere.
fn decode_folder(encoded: &[u8]) -> PathBuf {
    PathBuf::from(OsString::from_vec(decode_bytes(encoded)))
}

/// The readable end of a command's output, as plain text.
///
/// It follows what a terminal would show closely enough to read: colours are
/// gone and a line that redraws itself, such as a progress bar, counts once.
/// It is not a terminal, so programs that move between lines leave each state.
#[derive(Default)]
pub struct OutputTail {
    text: Vec<u8>,
    line_start: usize,
    cursor: LineCursor,
    state: EscapeState,
}

/// Where on its line the output is.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum LineCursor {
    #[default]
    End,
    /// After a carriage return. The line is replaced only when something new is
    /// written to it, since `\r\n` is also an ordinary line end.
    Start,
    /// After a carriage return and one space, which is not yet written.
    StartSpace,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum EscapeState {
    #[default]
    Ground,
    Escape,
    /// `ESC (` and similar: one more byte belongs to it.
    Intermediate,
    /// `ESC [`, up to its final byte. Remembers whether the parameter is one
    /// that makes `K` erase text already written (`1` or `2`).
    Control {
        erases_written: bool,
    },
    /// `ESC ]` and the other string sequences, up to `BEL` or `ESC \`.
    String,
}

impl OutputTail {
    pub fn push(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.push_byte(*byte);
        }
    }

    pub fn text(&self) -> String {
        let text = String::from_utf8_lossy(&self.text[..complete_len(&self.text)]);
        text[tail_start(text.as_bytes())..].to_string()
    }

    fn push_byte(&mut self, byte: u8) {
        // CAN and SUB abort a sequence in every state.
        if matches!(byte, 0x18 | 0x1a) {
            self.state = EscapeState::Ground;
            return;
        }
        if byte == ESCAPE {
            self.state = EscapeState::Escape;
            return;
        }
        self.state = match self.state {
            EscapeState::Ground => {
                self.write(byte);
                EscapeState::Ground
            }
            EscapeState::Escape => match byte {
                b'[' => EscapeState::Control {
                    erases_written: false,
                },
                b']' | b'P' | b'X' | b'^' | b'_' => EscapeState::String,
                0x20..=0x2f => EscapeState::Intermediate,
                _ => EscapeState::Ground,
            },
            EscapeState::Intermediate => EscapeState::Ground,
            EscapeState::Control { erases_written } => match byte {
                b'K' => {
                    if erases_written || self.cursor != LineCursor::End {
                        self.clear_line();
                    }
                    EscapeState::Ground
                }
                0x40..=0x7e => EscapeState::Ground,
                _ => EscapeState::Control {
                    erases_written: matches!(byte, b'1' | b'2'),
                },
            },
            EscapeState::String if byte == BELL => EscapeState::Ground,
            EscapeState::String => EscapeState::String,
        };
    }

    fn write(&mut self, byte: u8) {
        match byte {
            b'\n' => {
                self.text.push(b'\n');
                self.line_start = self.text.len();
                self.cursor = LineCursor::End;
            }
            b'\r' => {
                if self.cursor == LineCursor::StartSpace {
                    self.erase_line_end_marker();
                }
                self.cursor = LineCursor::Start;
            }
            0x08 => self.erase_character(),
            b'\t' | 0x20..=0x7e | 0x80.. => match self.cursor {
                LineCursor::End => self.text.push(byte),
                LineCursor::Start if byte == b' ' => self.cursor = LineCursor::StartSpace,
                LineCursor::Start => {
                    self.clear_line();
                    self.text.push(byte);
                }
                LineCursor::StartSpace => {
                    self.clear_line();
                    self.text.extend([b' ', byte]);
                }
            },
            _ => {}
        }
        // Cutting only at twice the limit keeps the cost per byte constant.
        if self.text.len() > 2 * OUTPUT_TAIL_BYTES {
            let start = tail_start(&self.text);
            self.text.drain(..start);
            self.line_start = self.line_start.saturating_sub(start);
        }
    }

    fn clear_line(&mut self) {
        self.text.truncate(self.line_start);
        self.cursor = LineCursor::End;
    }

    /// Handles `\r \r`. zsh prints a `%` (`#` for root), spaces up to the edge
    /// of the window and this sequence before each prompt, to show where output
    /// had no line end. That comes before the end mark, so it would otherwise
    /// replace the last line of the output.
    fn erase_line_end_marker(&mut self) {
        let line = &self.text[self.line_start..];
        let without_spaces = line.trim_ascii_end();
        if without_spaces.len() == line.len() {
            self.clear_line();
            return;
        }
        let output = without_spaces
            .strip_suffix(b"%")
            .or_else(|| without_spaces.strip_suffix(b"#"))
            .unwrap_or(without_spaces);
        let length = self.line_start + output.len();
        self.text.truncate(length);
    }

    fn erase_character(&mut self) {
        while self.text.len() > self.line_start {
            let removed = self.text.pop();
            if removed.is_none_or(|byte| !is_continuation(byte)) {
                break;
            }
        }
    }
}

fn is_continuation(byte: u8) -> bool {
    byte & 0xc0 == 0x80
}

/// Where the last [`OUTPUT_TAIL_BYTES`] of `text` start, moved on to a whole
/// line. When one line fills all of it, to a whole character.
fn tail_start(text: &[u8]) -> usize {
    let Some(start) = text.len().checked_sub(OUTPUT_TAIL_BYTES) else {
        return 0;
    };
    if start == 0 || text[start - 1] == b'\n' {
        return start;
    }
    let window = &text[start..text.len() - 1];
    if let Some(newline) = window.iter().position(|byte| *byte == b'\n') {
        return start + newline + 1;
    }
    start
        + text[start..]
            .iter()
            .take_while(|byte| is_continuation(**byte))
            .count()
}

/// The length of `text` without a character whose last bytes are still to come.
fn complete_len(text: &[u8]) -> usize {
    let last = &text[text.len().saturating_sub(3)..];
    for (back, byte) in last.iter().rev().enumerate() {
        let needed = match byte {
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf4 => 4,
            byte if is_continuation(*byte) => continue,
            _ => return text.len(),
        };
        return if back + 1 < needed {
            text.len() - back - 1
        } else {
            text.len()
        };
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONCE: &str = "0123abcd";

    /// Joins neighbouring text, so that only the content and the order count,
    /// not where the reads happened to be cut.
    fn joined(chunks: Vec<ShellChunk>) -> Vec<ShellChunk> {
        let mut result: Vec<ShellChunk> = Vec::new();
        for chunk in chunks {
            match (result.last_mut(), chunk) {
                (Some(ShellChunk::Text(last)), ShellChunk::Text(text)) => last.extend(text),
                (_, chunk) => result.push(chunk),
            }
        }
        result
    }

    fn read(pieces: &[&[u8]]) -> Vec<ShellChunk> {
        let mut reader = MarkReader::new(NONCE);
        let mut chunks = Vec::new();
        for piece in pieces {
            chunks.extend(reader.push(piece));
        }
        let rest = reader.finish();
        if !rest.is_empty() {
            chunks.push(ShellChunk::Text(rest));
        }
        joined(chunks)
    }

    fn text(value: &[u8]) -> ShellChunk {
        ShellChunk::Text(value.to_vec())
    }

    fn session() -> Vec<u8> {
        format!(
            "$ make\r\n\x1b]133;C;k={NONCE}\x07\x1b]133;T;k={NONCE};0;make%20test\x07\
             \x1b[31mred\x1b[0m\r\n\
             \x1b]133;D;3;k={NONCE}\x07\x1b]7;k={NONCE};file:///tmp/my%20%C3%BCber\x07$ "
        )
        .into_bytes()
    }

    fn session_chunks() -> Vec<ShellChunk> {
        vec![
            text(b"$ make\r\n"),
            ShellChunk::Mark(ShellMark::CommandStarted),
            ShellChunk::Mark(ShellMark::CommandText {
                text: "make test".to_string(),
                truncated: false,
            }),
            text(b"\x1b[31mred\x1b[0m\r\n"),
            ShellChunk::Mark(ShellMark::CommandEnded { exit_code: 3 }),
            ShellChunk::Mark(ShellMark::Folder(PathBuf::from("/tmp/my über"))),
            text(b"$ "),
        ]
    }

    #[test]
    fn marks_are_taken_out_of_the_text() {
        assert_eq!(read(&[&session()]), session_chunks());
    }

    #[test]
    fn a_mark_split_at_any_byte_reads_the_same() {
        let bytes = session();
        for cut in 0..=bytes.len() {
            let (start, end) = bytes.split_at(cut);
            assert_eq!(read(&[start, end]), session_chunks(), "cut at {cut}");
        }
        let single: Vec<&[u8]> = bytes.chunks(1).collect();
        assert_eq!(read(&single), session_chunks());
    }

    #[test]
    fn a_mark_without_the_right_nonce_stays_text() {
        for fake in [
            "\x1b]133;C\x07",
            "\x1b]133;D;0\x07",
            "\x1b]133;D;0;k=\x07",
            "\x1b]133;D;0;k=0123abce\x07",
            "\x1b]133;D;0;k=0123abcdef\x07",
            "\x1b]133;D;zero;k=0123abcd\x07",
            "\x1b]133;D;99999999999;k=0123abcd\x07",
            "\x1b]7;file://host/tmp\x07",
            "\x1b]7;k=wrong;file:///tmp\x07",
            "\x1b]7;k=0123abcd;file:///tmp\n\x07",
            "\x1b]133;T;k=wrong;0;echo\x07",
            "\x1b]133;T;k=0123abce;0;echo\x07",
            "\x1b]133;C;k=0123abcd;0;echo\x07",
            "\x1b]133;T;k=0123abcd;2;echo\x07",
            "\x1b]133;T;k=0123abcd;0;echo\n\x07",
            "\x1b]133;T;k=0123abcd;0;echo\x1b\x07",
        ] {
            assert_eq!(
                read(&[fake.as_bytes()]),
                [text(fake.as_bytes())],
                "{fake:?}"
            );
            let single: Vec<&[u8]> = fake.as_bytes().chunks(1).collect();
            assert_eq!(read(&single), [text(fake.as_bytes())], "{fake:?}");
        }
    }

    fn encode_command(bytes: &[u8]) -> String {
        let mut encoded = String::new();
        for &byte in bytes {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'_' | b'~' | b'-') {
                encoded.push(char::from(byte));
            } else {
                encoded.push_str(&format!("%{byte:02X}"));
            }
        }
        encoded
    }

    fn command_mark(bytes: &[u8], truncated: bool) -> Vec<u8> {
        format!(
            "\x1b]133;T;k={NONCE};{};{}\x07",
            u8::from(truncated),
            encode_command(bytes)
        )
        .into_bytes()
    }

    #[test]
    fn a_command_text_survives_every_byte_and_a_split_read() {
        let raw = "echo 'héllo'\n\x1b]133;D;0;k=0123abcd\x07\x01\t\"\\ \u{fffd}";
        let expected = ShellChunk::Mark(ShellMark::CommandText {
            text: raw.to_string(),
            truncated: false,
        });
        let wire = command_mark(raw.as_bytes(), false);
        let one = std::slice::from_ref(&expected);
        assert_eq!(read(&[&wire]).as_slice(), one);
        for cut in 0..=wire.len() {
            let (start, end) = wire.split_at(cut);
            assert_eq!(read(&[start, end]).as_slice(), one, "cut at {cut}");
        }
        let single: Vec<&[u8]> = wire.chunks(1).collect();
        assert_eq!(read(&single).as_slice(), one);
    }

    #[test]
    fn a_cut_command_mark_says_so() {
        let wire = command_mark(b"echo cut", true);
        assert_eq!(
            read(&[&wire]),
            [ShellChunk::Mark(ShellMark::CommandText {
                text: "echo cut".to_string(),
                truncated: true,
            })]
        );
    }

    #[test]
    fn a_start_mark_without_text_is_still_a_start() {
        let bytes = format!("\x1b]133;C;k={NONCE}\x07");
        assert_eq!(
            read(&[bytes.as_bytes()]),
            [ShellChunk::Mark(ShellMark::CommandStarted)]
        );
    }

    #[test]
    fn a_command_mark_longer_than_the_limit_stays_text() {
        let mut bytes = format!("\x1b]133;T;k={NONCE};0;").into_bytes();
        bytes.resize(bytes.len() + 100_000, b'a');
        bytes.push(BELL);
        let mut reader = MarkReader::new(NONCE);
        let mut chunks = Vec::new();
        for piece in bytes.chunks(8192) {
            chunks.extend(reader.push(piece));
        }
        let rest = reader.finish();
        if !rest.is_empty() {
            chunks.push(ShellChunk::Text(rest));
        }
        assert_eq!(joined(chunks), [text(&bytes)]);
    }

    #[test]
    fn a_command_text_never_appears_in_debug_output() {
        let mark = ShellMark::CommandText {
            text: "hunter2".to_string(),
            truncated: false,
        };
        let debug = format!("{mark:?}");
        assert!(!debug.contains("hunter2"), "{debug}");
    }

    #[test]
    fn a_real_mark_right_after_a_broken_one_is_found() {
        let bytes = format!("\x1b]133;D;0;k=01\x1b]133;D;0;k={NONCE}\x07");
        assert_eq!(
            read(&[bytes.as_bytes()]),
            [
                text(b"\x1b]133;D;0;k=01"),
                ShellChunk::Mark(ShellMark::CommandEnded { exit_code: 0 }),
            ]
        );
    }

    /// Whatever is held back is missing from the screen until the next read.
    #[test]
    fn only_what_can_still_become_a_mark_is_held_back() {
        let mut reader = MarkReader::new(NONCE);
        assert_eq!(
            reader.push(b"Password: \x1b]133;D;0;k=9"),
            [text(b"Password: \x1b]133;D;0;k=9")]
        );
        assert_eq!(reader.push(b"ok\x1b]13"), [text(b"ok")]);
        assert_eq!(reader.push(b"4"), [text(b"\x1b]134")]);
    }

    #[test]
    fn an_endless_folder_is_not_held_back_forever() {
        let mut bytes = format!("\x1b]7;k={NONCE};file:///").into_bytes();
        bytes.resize(bytes.len() + 100_000, b'a');
        let mut reader = MarkReader::new(NONCE);
        assert_eq!(joined(reader.push(&bytes)), [text(&bytes)]);
    }

    fn tail(pieces: &[&[u8]]) -> String {
        let mut tail = OutputTail::default();
        for piece in pieces {
            tail.push(piece);
        }
        tail.text()
    }

    #[test]
    fn the_tail_has_no_colours_or_cursor_sequences() {
        let bytes = b"\x1b[1;31mred\x1b[0m\x1b[?25l \x1b(Bplain\x1b]0;title\x07\x1b]8;;http://x\x1b\\link\x1b[2A\x07\r\n\tend";
        assert_eq!(tail(&[bytes]), "red plainlink\n\tend");
        let single: Vec<&[u8]> = bytes.chunks(1).collect();
        assert_eq!(tail(&single), "red plainlink\n\tend");
    }

    #[test]
    fn a_redrawn_line_keeps_only_its_last_state() {
        assert_eq!(tail(&[b"a\r\n10%\r50%\r100%\n"]), "a\n100%\n");
        assert_eq!(tail(&[b"10%\r", b"50%\r", b"100%\r", b"\n"]), "100%\n");
        assert_eq!(tail(&[b"working\r\x1b[K"]), "");
        assert_eq!(tail(&[b"working\x1b[2K\rdone\n"]), "done\n");
        assert_eq!(
            tail(
                "aü\x08b"
                    .as_bytes()
                    .chunks(1)
                    .collect::<Vec<_>>()
                    .as_slice()
            ),
            "ab"
        );
    }

    /// zsh prints this before each prompt, and so before the end mark.
    #[test]
    fn zshs_missing_newline_marker_is_not_output() {
        let marker = format!("\x1b[1m\x1b[7m%\x1b[27m\x1b[1m\x1b[0m{:79}\r \r", "");
        for (output, expected) in [("hi\r\n", "hi\n"), ("a\r\nhi", "a\nhi"), ("", "")] {
            let bytes = format!("{output}{marker}").into_bytes();
            assert_eq!(tail(&[&bytes]), expected);
            assert_eq!(tail(&bytes.chunks(1).collect::<Vec<_>>()), expected);
        }
        assert_eq!(
            tail(&[b"100%\r  5%"]),
            "  5%",
            "a line that starts with spaces"
        );
        assert_eq!(tail(&[b"|\r \rdone"]), "done", "a spinner that cleans up");
    }

    #[test]
    fn the_tail_is_limited_and_starts_at_a_whole_line() {
        let mut tail = OutputTail::default();
        let mut number = 0;
        let mut pushed = 0;
        while pushed < 5 * 1024 * 1024 {
            let line = format!("line {number:08}\r\n");
            tail.push(line.as_bytes());
            pushed += line.len();
            number += 1;
        }
        let text = tail.text();
        assert!(text.len() <= OUTPUT_TAIL_BYTES);
        assert!(text.len() > OUTPUT_TAIL_BYTES - 20);
        assert!(text.lines().all(|line| line.len() == 13), "a cut line");
        assert!(text.ends_with(&format!("line {:08}\n", number - 1)));
    }

    #[test]
    fn one_line_longer_than_the_limit_keeps_its_end() {
        let mut bytes = "ü".repeat(OUTPUT_TAIL_BYTES * 3).into_bytes();
        bytes.extend(b"!\n");
        let text = tail(&bytes.chunks(8191).collect::<Vec<_>>());
        assert!(text.len() <= OUTPUT_TAIL_BYTES && text.len() > OUTPUT_TAIL_BYTES - 4);
        assert!(text.starts_with('ü') && text.ends_with("ü!\n"));
    }

    #[test]
    fn binary_output_stays_within_the_limit() {
        assert!(tail(&[&[0xff; OUTPUT_TAIL_BYTES]]).len() <= OUTPUT_TAIL_BYTES);
    }

    #[test]
    fn a_split_character_is_whole() {
        let bytes = "grüße".as_bytes();
        let mut tail = OutputTail::default();
        tail.push(&bytes[..3]);
        assert_eq!(tail.text(), "gr", "half a character is not shown yet");
        tail.push(&bytes[3..]);
        assert_eq!(tail.text(), "grüße");
    }
}
