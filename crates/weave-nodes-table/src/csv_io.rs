// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The CSV Reader and CSV Writer nodes.
//!
//! **Reading** streams a delimited text file in two low-memory passes:
//! 1. Detect encoding (BOM, UTF-16 zero bytes, UTF-8 validity, Windows-1252),
//!    skip preamble lines and optional `sep=` directive, sample the first
//!    records for separator, decimal sign, and header row, then scan every
//!    row to decide each column's final type with zero per-cell allocations.
//! 2. Stream again with the final column types and pre-allocated column
//!    vectors, preserving original text (such as `"007"` or `"1.50"`) for any
//!    column that turns out to be text even at row 900,000.
//!
//! **Writing** formats a [`Frame`] into a temporary file beside the target
//! and renames it into place so a failure never destroys an existing file or
//! leaves a partial one behind.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use encoding_rs::{Decoder, DecoderResult, UTF_8, UTF_16BE, UTF_16LE, WINDOWS_1252};
use indexmap::IndexMap;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput, Ui};
use weave_core::value::{Value, ValueMap};
use weave_stdlib::py;

use crate::excel::{expand_user, grouped};
use crate::frame::{Column, Frame, civil, date_text, datetime_text, days_from_civil};
use crate::{as_frame, entry, out};

const CHUNK_SIZE: usize = 64 * 1024;
const SAMPLE_BYTES: usize = 64 * 1024;
const SAMPLE_MAX_ROWS: usize = 64;
const PROGRESS_INTERVAL_ROWS: usize = 16_384;
const WRITER_PROGRESS_ROWS: usize = 4_096;

static PARTIAL_SEQ: AtomicU64 = AtomicU64::new(0);

// --- settings ---------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CsvEncoding {
    Utf8,
    Utf16Le,
    Utf16Be,
    Windows1252,
}

impl CsvEncoding {
    pub fn name(self) -> &'static str {
        match self {
            CsvEncoding::Utf8 => "utf-8",
            CsvEncoding::Utf16Le => "utf-16le",
            CsvEncoding::Utf16Be => "utf-16be",
            CsvEncoding::Windows1252 => "windows-1252",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            CsvEncoding::Utf8 => "UTF-8",
            CsvEncoding::Utf16Le => "UTF-16 LE",
            CsvEncoding::Utf16Be => "UTF-16 BE",
            CsvEncoding::Windows1252 => "Windows-1252",
        }
    }

    fn parse_read(s: &str) -> Result<Option<CsvEncoding>, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Ok(None),
            "utf-8" | "utf8" => Ok(Some(CsvEncoding::Utf8)),
            "utf-16le" | "utf16le" | "utf-16-le" => Ok(Some(CsvEncoding::Utf16Le)),
            "utf-16be" | "utf16be" | "utf-16-be" => Ok(Some(CsvEncoding::Utf16Be)),
            "windows-1252" | "windows1252" | "cp1252" => Ok(Some(CsvEncoding::Windows1252)),
            other => Err(format!(
                "Unknown encoding '{other}'; expected auto, utf-8, utf-16le, utf-16be, or windows-1252."
            )),
        }
    }

    fn bom(self) -> &'static [u8] {
        match self {
            CsvEncoding::Utf8 => &[0xEF, 0xBB, 0xBF],
            CsvEncoding::Utf16Le => &[0xFF, 0xFE],
            CsvEncoding::Utf16Be => &[0xFE, 0xFF],
            CsvEncoding::Windows1252 => &[],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteEncoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Windows1252,
}

impl WriteEncoding {
    pub fn name(self) -> &'static str {
        match self {
            WriteEncoding::Utf8 => "utf-8",
            WriteEncoding::Utf8Bom => "utf-8-bom",
            WriteEncoding::Utf16Le => "utf-16le",
            WriteEncoding::Windows1252 => "windows-1252",
        }
    }

    fn parse(s: &str) -> Result<WriteEncoding, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "utf-8" | "utf8" => Ok(WriteEncoding::Utf8),
            "utf-8-bom" | "utf8-bom" => Ok(WriteEncoding::Utf8Bom),
            "utf-16le" | "utf16le" | "utf-16-le" => Ok(WriteEncoding::Utf16Le),
            "windows-1252" | "windows1252" | "cp1252" => Ok(WriteEncoding::Windows1252),
            other => Err(format!(
                "Unknown encoding '{other}'; expected utf-8, utf-8-bom, utf-16le, or windows-1252."
            )),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Separator {
    Comma,
    Semicolon,
    Tab,
    Pipe,
}

const ALL_SEPARATORS: [Separator; 4] =
    [Separator::Comma, Separator::Semicolon, Separator::Tab, Separator::Pipe];

impl Separator {
    pub fn byte(self) -> u8 {
        match self {
            Separator::Comma => b',',
            Separator::Semicolon => b';',
            Separator::Tab => b'\t',
            Separator::Pipe => b'|',
        }
    }

    pub fn char_str(self) -> &'static str {
        match self {
            Separator::Comma => ",",
            Separator::Semicolon => ";",
            Separator::Tab => "\t",
            Separator::Pipe => "|",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Separator::Comma => "comma",
            Separator::Semicolon => "semicolon",
            Separator::Tab => "tab",
            Separator::Pipe => "pipe",
        }
    }

    fn from_byte(b: u8) -> Option<Separator> {
        match b {
            b',' => Some(Separator::Comma),
            b';' => Some(Separator::Semicolon),
            b'\t' => Some(Separator::Tab),
            b'|' => Some(Separator::Pipe),
            _ => None,
        }
    }

    fn parse_read(s: &str) -> Result<Option<Separator>, String> {
        if s == "\t" {
            return Ok(Some(Separator::Tab));
        }
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Ok(None),
            "comma" | "," => Ok(Some(Separator::Comma)),
            "semicolon" | ";" => Ok(Some(Separator::Semicolon)),
            "tab" | "\\t" => Ok(Some(Separator::Tab)),
            "pipe" | "|" => Ok(Some(Separator::Pipe)),
            other => {
                Err(format!("Unknown separator '{other}'; expected auto, comma, semicolon, tab, or pipe."))
            }
        }
    }

    fn parse_write(s: &str) -> Result<Separator, String> {
        match Self::parse_read(s)? {
            Some(sep) => Ok(sep),
            None => Ok(Separator::Comma),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecimalSign {
    Point,
    Comma,
}

impl DecimalSign {
    pub fn name(self) -> &'static str {
        match self {
            DecimalSign::Point => "point",
            DecimalSign::Comma => "comma",
        }
    }

    fn parse_read(s: &str) -> Result<Option<DecimalSign>, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Ok(None),
            "point" | "." => Ok(Some(DecimalSign::Point)),
            "comma" | "," => Ok(Some(DecimalSign::Comma)),
            other => Err(format!("Unknown decimal sign '{other}'; expected auto, point, or comma.")),
        }
    }

    fn parse_write(s: &str) -> Result<DecimalSign, String> {
        match Self::parse_read(s)? {
            Some(d) => Ok(d),
            None => Ok(DecimalSign::Point),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderMode {
    Auto,
    Yes,
    No,
}

impl HeaderMode {
    fn parse(s: &str) -> Result<HeaderMode, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Ok(HeaderMode::Auto),
            "yes" | "true" | "1" => Ok(HeaderMode::Yes),
            "no" | "false" | "0" => Ok(HeaderMode::No),
            other => Err(format!("Unknown header setting '{other}'; expected auto, yes, or no.")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quoting {
    Minimal,
    Always,
}

impl Quoting {
    fn parse(s: &str) -> Result<Quoting, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "minimal" => Ok(Quoting::Minimal),
            "always" => Ok(Quoting::Always),
            other => Err(format!("Unknown quoting setting '{other}'; expected minimal or always.")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineEnding {
    Windows,
    Unix,
}

impl LineEnding {
    fn parse(s: &str) -> Result<LineEnding, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "windows" | "crlf" => Ok(LineEnding::Windows),
            "unix" | "lf" => Ok(LineEnding::Unix),
            other => Err(format!("Unknown line ending '{other}'; expected windows or unix.")),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            LineEnding::Windows => "\r\n",
            LineEnding::Unix => "\n",
        }
    }
}

/// Options for [`read_csv`].
#[derive(Clone, Debug)]
pub struct ReadOptions {
    pub encoding: Option<CsvEncoding>,
    pub separator: Option<Separator>,
    pub has_header: HeaderMode,
    pub decimal: Option<DecimalSign>,
    pub skip_lines: usize,
    pub all_text: bool,
    pub keep_going: bool,
}

impl Default for ReadOptions {
    fn default() -> Self {
        Self {
            encoding: None,
            separator: None,
            has_header: HeaderMode::Auto,
            decimal: None,
            skip_lines: 0,
            all_text: false,
            keep_going: false,
        }
    }
}

/// Options for [`write_csv`].
#[derive(Clone, Debug)]
pub struct WriteOptions {
    pub separator: Separator,
    pub encoding: WriteEncoding,
    pub decimal: DecimalSign,
    pub has_header: bool,
    pub quoting: Quoting,
    pub line_ending: LineEnding,
}

impl Default for WriteOptions {
    fn default() -> Self {
        Self {
            separator: Separator::Comma,
            encoding: WriteEncoding::Utf8,
            decimal: DecimalSign::Point,
            has_header: true,
            quoting: Quoting::Minimal,
            line_ending: LineEnding::Windows,
        }
    }
}

/// Metadata returned by [`read_csv`] alongside the [`Frame`].
#[derive(Clone, Debug)]
pub struct CsvInfo {
    pub encoding: CsvEncoding,
    pub bom: bool,
    pub separator: Option<Separator>,
    pub sep_directive: bool,
    pub has_header: bool,
    pub decimal: DecimalSign,
    pub rows: usize,
    pub columns: usize,
    pub column_types: IndexMap<String, &'static str>,
    pub utc_columns: Vec<String>,
    pub short_rows: usize,
    pub long_rows: usize,
    pub empty_lines: usize,
    pub skipped_lines: usize,
    pub notes: Vec<String>,
    pub warnings: Vec<String>,
}

impl CsvInfo {
    pub fn to_value(&self) -> Value {
        let mut m = IndexMap::new();
        m.insert("encoding".into(), Value::str(self.encoding.name()));
        m.insert("bom".into(), Value::Bool(self.bom));
        m.insert("separator".into(), Value::str(self.separator.map_or("none", Separator::name)));
        m.insert("separator_char".into(), Value::str(self.separator.map_or("", Separator::char_str)));
        m.insert("sep_directive".into(), Value::Bool(self.sep_directive));
        m.insert("header".into(), Value::Bool(self.has_header));
        m.insert("decimal".into(), Value::str(self.decimal.name()));
        m.insert("rows".into(), Value::Int(self.rows as i64));
        m.insert("columns".into(), Value::Int(self.columns as i64));
        let mut types = IndexMap::new();
        for (name, dt) in &self.column_types {
            types.insert(name.clone(), Value::str(*dt));
        }
        m.insert("column_types".into(), Value::map(types));
        m.insert(
            "utc_columns".into(),
            Value::list(self.utc_columns.iter().map(|c| Value::str(&**c)).collect()),
        );
        m.insert("short_rows".into(), Value::Int(self.short_rows as i64));
        m.insert("long_rows".into(), Value::Int(self.long_rows as i64));
        m.insert("empty_lines".into(), Value::Int(self.empty_lines as i64));
        m.insert("skipped_lines".into(), Value::Int(self.skipped_lines as i64));
        m.insert("notes".into(), Value::list(self.notes.iter().map(|n| Value::str(&**n)).collect()));
        m.insert("warnings".into(), Value::list(self.warnings.iter().map(|w| Value::str(&**w)).collect()));
        Value::map(m)
    }

    pub fn status_text(&self, file_name: &str) -> String {
        let hdr = if self.has_header { "header" } else { "no header" };
        let sep = self.separator.map_or("none", Separator::name);
        let mut line1 = format!(
            "{file_name}: {} rows × {} cols | {}, {sep}, {hdr}, dec {}",
            grouped(self.rows),
            self.columns,
            self.encoding.label(),
            self.decimal.name(),
        );
        if !self.utc_columns.is_empty() {
            line1.push_str(", times are UTC");
        }
        if self.warnings.is_empty() {
            line1
        } else {
            format!("{line1}\nWarnings: {}", self.warnings.join("; "))
        }
    }
}

// --- helpers ----------------------------------------------------------------

fn text(inputs: &ValueMap, key: &str) -> String {
    match inputs.get(key) {
        None | Some(Value::None) => String::new(),
        Some(v) => py::str(v).to_string(),
    }
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn failed(ctx: &mut Context, why: String) -> KernelError {
    ctx.display("status", Value::str(format!("Failed: {why}")));
    KernelError::new(why)
}

fn open_readable(path: &Path, display_path: &str) -> Result<File, String> {
    if !path.exists() {
        return Err(format!("No file at {display_path}."));
    }
    if path.is_dir() {
        return Err(format!("{display_path} is a folder, not a file."));
    }
    File::open(path).map_err(|e| format!("Could not open {display_path}: {e}"))
}

// --- encoding detection -----------------------------------------------------

fn detect_bom(bytes: &[u8]) -> Option<(CsvEncoding, usize)> {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        Some((CsvEncoding::Utf8, 3))
    } else if bytes.starts_with(&[0xFF, 0xFE]) {
        Some((CsvEncoding::Utf16Le, 2))
    } else if bytes.starts_with(&[0xFE, 0xFF]) {
        Some((CsvEncoding::Utf16Be, 2))
    } else {
        None
    }
}

fn looks_like_utf16(sample: &[u8], file_len: u64) -> Option<CsvEncoding> {
    if sample.len() < 2 || !file_len.is_multiple_of(2) {
        return None;
    }
    let pairs = sample.len() / 2;
    let mut even_zeros = 0usize;
    let mut odd_zeros = 0usize;
    for i in 0..pairs {
        if sample[i * 2] == 0 {
            even_zeros += 1;
        }
        if sample[i * 2 + 1] == 0 {
            odd_zeros += 1;
        }
    }
    let le_candidate = (pairs == 1 && odd_zeros == 1 && even_zeros == 0)
        || (odd_zeros >= 2 && odd_zeros * 4 >= pairs && even_zeros * 10 <= pairs);
    if le_candidate && decodes_cleanly(UTF_16LE, sample, sample.len() as u64 == file_len) {
        return Some(CsvEncoding::Utf16Le);
    }
    let be_candidate = (pairs == 1 && even_zeros == 1 && odd_zeros == 0)
        || (even_zeros >= 2 && even_zeros * 4 >= pairs && odd_zeros * 10 <= pairs);
    if be_candidate && decodes_cleanly(UTF_16BE, sample, sample.len() as u64 == file_len) {
        return Some(CsvEncoding::Utf16Be);
    }
    None
}

fn decodes_cleanly(enc: &'static encoding_rs::Encoding, sample: &[u8], last: bool) -> bool {
    let mut dec = enc.new_decoder_without_bom_handling();
    let mut out = vec![0u8; sample.len().saturating_mul(2).max(16)];
    let mut src = sample;
    loop {
        let (res, read, _) = dec.decode_to_utf8_without_replacement(src, &mut out, last);
        match res {
            DecoderResult::InputEmpty => return true,
            DecoderResult::Malformed(_, _) => return false,
            DecoderResult::OutputFull => {
                src = &src[read..];
                if src.is_empty() && !last {
                    return true;
                }
            }
        }
    }
}

/// Outcome of checking whether a UTF-8 sample decodes cleanly, tracking
/// whether valid non-ASCII UTF-8 bytes appeared before any malformed byte.
enum Utf8Check {
    Valid { seen_non_ascii: bool },
    Malformed { line: usize, seen_non_ascii: bool },
}

fn check_utf8_sample(sample: &[u8], last: bool) -> Utf8Check {
    let mut dec = UTF_8.new_decoder_without_bom_handling();
    let mut out = vec![0u8; sample.len().saturating_mul(2).max(16)];
    let mut src = sample;
    let mut seen_non_ascii = false;
    let mut line = 1usize;
    loop {
        let (res, read, written) = dec.decode_to_utf8_without_replacement(src, &mut out, last);
        let chunk = &out[..written];
        if !seen_non_ascii && chunk.iter().any(|&b| b >= 0x80) {
            seen_non_ascii = true;
        }
        line += chunk.iter().filter(|&&b| b == b'\n').count();
        match res {
            DecoderResult::InputEmpty => return Utf8Check::Valid { seen_non_ascii },
            DecoderResult::Malformed(_, _) => return Utf8Check::Malformed { line, seen_non_ascii },
            DecoderResult::OutputFull => {
                src = &src[read..];
                if src.is_empty() && !last {
                    return Utf8Check::Valid { seen_non_ascii };
                }
            }
        }
    }
}

fn resolve_encoding(
    file: &mut File,
    file_len: u64,
    manual: Option<CsvEncoding>,
) -> Result<(CsvEncoding, bool, bool, bool), String> {
    let mut sample = vec![0u8; SAMPLE_BYTES.min(file_len as usize)];
    let mut filled = 0;
    while filled < sample.len() {
        let n = file.read(&mut sample[filled..]).map_err(|e| format!("Could not read file: {e}"))?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    sample.truncate(filled);

    let bom = detect_bom(&sample);
    if let Some(enc) = manual {
        let has_bom = bom.is_some_and(|(b, _)| b == enc);
        if enc == CsvEncoding::Windows1252
            && let Some((bom_enc, _)) = bom
            && matches!(bom_enc, CsvEncoding::Utf16Le | CsvEncoding::Utf16Be)
        {
            return Err(format!("File starts with a {} byte order mark, not Windows-1252.", bom_enc.label()));
        }
        if matches!(enc, CsvEncoding::Utf16Le | CsvEncoding::Utf16Be) {
            let bom_len = if has_bom { 2 } else { 0 };
            if !(file_len - bom_len).is_multiple_of(2) {
                return Err(format!("Invalid {}: file has an odd number of bytes.", enc.label()));
            }
        }
        return Ok((enc, has_bom, false, false));
    }

    if let Some((enc, _)) = bom {
        return Ok((enc, true, false, false));
    }
    if sample.is_empty() {
        return Ok((CsvEncoding::Utf8, false, false, false));
    }
    if let Some(enc) = looks_like_utf16(&sample, file_len) {
        return Ok((enc, false, false, false));
    }
    let last = sample.len() as u64 == file_len;
    match check_utf8_sample(&sample, last) {
        Utf8Check::Valid { seen_non_ascii } => Ok((CsvEncoding::Utf8, false, true, seen_non_ascii)),
        Utf8Check::Malformed { line, seen_non_ascii: true } => Err(format!(
            "Invalid UTF-8 byte sequence on line {line}. Choose the encoding by hand if the file uses another encoding."
        )),
        Utf8Check::Malformed { seen_non_ascii: false, .. } => {
            Ok((CsvEncoding::Windows1252, false, false, false))
        }
    }
}

// --- streaming decoded reader -----------------------------------------------

enum DecodeOutcome {
    Ok,
    FallbackWindows1252,
}

struct Utf8Stream {
    file: Option<File>,
    encoding: CsvEncoding,
    auto_utf8: bool,
    seen_non_ascii: bool,
    decoder: Decoder,
    raw: Vec<u8>,
    raw_pos: usize,
    raw_len: usize,
    raw_eof: bool,
    utf8: Vec<u8>,
    pos: usize,
    eof: bool,
    bytes_read: u64,
    file_len: u64,
    line_no: usize,
    bom_bytes: u64,
}

impl Utf8Stream {
    fn from_memory(sample: &[u8]) -> Self {
        Self {
            file: None,
            encoding: CsvEncoding::Utf8,
            auto_utf8: false,
            seen_non_ascii: false,
            decoder: UTF_8.new_decoder_without_bom_handling(),
            raw: Vec::new(),
            raw_pos: 0,
            raw_len: 0,
            raw_eof: true,
            utf8: sample.to_vec(),
            pos: 0,
            eof: true,
            bytes_read: sample.len() as u64,
            file_len: sample.len() as u64,
            line_no: 1,
            bom_bytes: 0,
        }
    }

    fn open(
        path: &Path,
        display_path: &str,
        encoding: CsvEncoding,
        has_bom: bool,
        auto_utf8: bool,
        seen_non_ascii: bool,
        file_len: u64,
    ) -> Result<Self, String> {
        let mut file = open_readable(path, display_path)?;
        let bom_len = if has_bom { encoding.bom().len() as u64 } else { 0 };
        if bom_len > 0 {
            let mut skip = [0u8; 3];
            file.read_exact(&mut skip[..bom_len as usize])
                .map_err(|e| format!("Could not read byte order mark: {e}"))?;
        }
        let dec = match encoding {
            CsvEncoding::Utf8 => UTF_8.new_decoder_without_bom_handling(),
            CsvEncoding::Utf16Le => UTF_16LE.new_decoder_without_bom_handling(),
            CsvEncoding::Utf16Be => UTF_16BE.new_decoder_without_bom_handling(),
            CsvEncoding::Windows1252 => WINDOWS_1252.new_decoder_without_bom_handling(),
        };
        Ok(Self {
            file: Some(file),
            encoding,
            auto_utf8,
            seen_non_ascii,
            decoder: dec,
            raw: vec![0u8; CHUNK_SIZE],
            raw_pos: 0,
            raw_len: 0,
            raw_eof: false,
            utf8: Vec::with_capacity(CHUNK_SIZE * 2),
            pos: 0,
            eof: false,
            bytes_read: bom_len,
            file_len,
            line_no: 1,
            bom_bytes: bom_len,
        })
    }

    fn refill(&mut self) -> Result<DecodeOutcome, String> {
        if self.pos > 0 {
            let rem = self.utf8.len() - self.pos;
            if rem > 0 {
                self.utf8.copy_within(self.pos.., 0);
            }
            self.utf8.truncate(rem);
            self.pos = 0;
        }
        if self.eof {
            return Ok(DecodeOutcome::Ok);
        }
        let Some(file) = self.file.as_mut() else {
            self.eof = true;
            return Ok(DecodeOutcome::Ok);
        };

        let start_len = self.utf8.len();
        self.utf8.resize(start_len + CHUNK_SIZE * 2, 0);
        let mut out_off = start_len;

        loop {
            if self.raw_pos == self.raw_len && !self.raw_eof {
                let n = file
                    .read(&mut self.raw)
                    .map_err(|e| format!("Read error near line {}: {e}", self.line_no))?;
                if n == 0 {
                    self.raw_eof = true;
                } else {
                    self.raw_pos = 0;
                    self.raw_len = n;
                    self.bytes_read += n as u64;
                }
            }

            let src = &self.raw[self.raw_pos..self.raw_len];
            let last = self.raw_eof;
            if self.encoding == CsvEncoding::Windows1252 && src.contains(&0) {
                self.utf8.truncate(out_off);
                return Err(format!(
                    "Invalid Windows-1252 data near line {}: unexpected null byte.",
                    self.line_no
                ));
            }
            let (res, read, written) =
                self.decoder.decode_to_utf8_without_replacement(src, &mut self.utf8[out_off..], last);
            self.raw_pos += read;
            if self.encoding == CsvEncoding::Utf8
                && !self.seen_non_ascii
                && self.utf8[out_off..out_off + written].iter().any(|&b| b >= 0x80)
            {
                self.seen_non_ascii = true;
            }
            out_off += written;

            match res {
                DecoderResult::InputEmpty => {
                    if last {
                        self.eof = true;
                        break;
                    }
                    if out_off > start_len {
                        break;
                    }
                }
                DecoderResult::OutputFull => break,
                DecoderResult::Malformed(_, _) => {
                    if self.auto_utf8 && self.encoding == CsvEncoding::Utf8 && !self.seen_non_ascii {
                        self.utf8.truncate(out_off);
                        return Ok(DecodeOutcome::FallbackWindows1252);
                    }
                    let extra_lines = self.utf8[start_len..out_off].iter().filter(|&&b| b == b'\n').count();
                    let approx_line = self.line_no + extra_lines;
                    self.utf8.truncate(out_off);
                    if self.auto_utf8 && self.encoding == CsvEncoding::Utf8 {
                        return Err(format!(
                            "Invalid UTF-8 byte sequence on line {approx_line}. Choose the encoding by hand if the file uses another encoding."
                        ));
                    }
                    return Err(format!(
                        "Invalid {} byte sequence on line {approx_line}.",
                        self.encoding.label()
                    ));
                }
            }
        }

        self.utf8.truncate(out_off);
        Ok(DecodeOutcome::Ok)
    }

    fn ensure(&mut self, min: usize) -> Result<DecodeOutcome, String> {
        while self.utf8.len() - self.pos < min && !self.eof {
            if let DecodeOutcome::FallbackWindows1252 = self.refill()? {
                return Ok(DecodeOutcome::FallbackWindows1252);
            }
        }
        Ok(DecodeOutcome::Ok)
    }

    fn peek_byte(&mut self) -> Result<(Option<u8>, bool), String> {
        if let DecodeOutcome::FallbackWindows1252 = self.ensure(1)? {
            return Ok((None, true));
        }
        Ok((self.utf8.get(self.pos).copied(), false))
    }

    fn skip_physical_lines(&mut self, count: usize) -> Result<bool, String> {
        let mut skipped = 0;
        while skipped < count {
            if let DecodeOutcome::FallbackWindows1252 = self.ensure(1)? {
                return Ok(true);
            }
            if self.pos >= self.utf8.len() {
                break;
            }
            match memchr::memchr2(b'\n', b'\r', &self.utf8[self.pos..]) {
                Some(idx) => {
                    let b = self.utf8[self.pos + idx];
                    self.pos += idx + 1;
                    if b == b'\r' {
                        if let DecodeOutcome::FallbackWindows1252 = self.ensure(1)? {
                            return Ok(true);
                        }
                        if self.utf8.get(self.pos) == Some(&b'\n') {
                            self.pos += 1;
                        }
                    }
                    self.line_no += 1;
                    skipped += 1;
                }
                None => {
                    self.pos = self.utf8.len();
                }
            }
        }
        Ok(false)
    }

    /// Checks whether the next line is Excel's `sep=<c>` directive.
    /// Returns `(Option<Separator>, fallback_to_cp1252)`.
    fn try_consume_sep_directive(&mut self) -> Result<(Option<Separator>, bool), String> {
        if let DecodeOutcome::FallbackWindows1252 = self.ensure(16)? {
            return Ok((None, true));
        }
        let slice = &self.utf8[self.pos..];
        if slice.len() < 5 {
            return Ok((None, false));
        }
        if !slice[..4].eq_ignore_ascii_case(b"sep=") {
            return Ok((None, false));
        }
        let Some(sep) = Separator::from_byte(slice[4]) else {
            return Ok((None, false));
        };
        let mut end = 5;
        while end < slice.len() && (slice[end] == b' ' || slice[end] == b'\t') {
            end += 1;
        }
        if end == slice.len() {
            if self.eof {
                self.pos += end;
                return Ok((Some(sep), false));
            }
            return Ok((None, false));
        }
        if slice[end] == b'\n' {
            self.pos += end + 1;
            self.line_no += 1;
            Ok((Some(sep), false))
        } else if slice[end] == b'\r' {
            self.pos += end + 1;
            if let DecodeOutcome::FallbackWindows1252 = self.ensure(1)? {
                return Ok((None, true));
            }
            if self.utf8.get(self.pos) == Some(&b'\n') {
                self.pos += 1;
            }
            self.line_no += 1;
            Ok((Some(sep), false))
        } else {
            Ok((None, false))
        }
    }

    fn peek_sample(&mut self, max_bytes: usize) -> Result<(Vec<u8>, bool), String> {
        let mut buf = Vec::new();
        let saved_pos = self.pos;
        let saved_line = self.line_no;
        while self.utf8.len() - self.pos < max_bytes && !self.eof {
            let before = self.utf8.len();
            if let DecodeOutcome::FallbackWindows1252 = self.refill()? {
                return Ok((Vec::new(), true));
            }
            // If refill compacted `utf8`, adjust saved positions.
            let _ = (before, saved_pos, saved_line);
            if self.utf8.len() >= max_bytes {
                break;
            }
        }
        let take = (self.utf8.len() - self.pos).min(max_bytes);
        buf.extend_from_slice(&self.utf8[self.pos..self.pos + take]);
        Ok((buf, false))
    }

    fn progress_pct(&self, base: i32, span: i32) -> i32 {
        let total = self.file_len.saturating_sub(self.bom_bytes);
        if total == 0 {
            return base + span;
        }
        let done = self.bytes_read.saturating_sub(self.bom_bytes).min(total);
        base + ((done as f64 / total as f64) * span as f64) as i32
    }
}

// --- reusable RFC-4180 record buffer ----------------------------------------

#[derive(Clone, Copy, Debug)]
struct FieldSpan {
    start: usize,
    end: usize,
    quoted: bool,
}

#[derive(Default)]
struct RecordBuf {
    bytes: Vec<u8>,
    fields: Vec<FieldSpan>,
    start_line: usize,
}

impl RecordBuf {
    fn clear(&mut self) {
        self.bytes.clear();
        self.fields.clear();
    }

    fn len(&self) -> usize {
        self.fields.len()
    }

    fn field(&self, idx: usize) -> (&str, bool) {
        let span = self.fields[idx];
        // Safety: stream only appends valid UTF-8 chunks split at ASCII bytes (sep, quote, CR, LF).
        let s = std::str::from_utf8(&self.bytes[span.start..span.end]).unwrap_or("");
        (s, span.quoted)
    }
}

enum ReadRecResult {
    Record,
    Eof,
    FallbackWindows1252,
}

/// Reads one logical RFC-4180 record from *stream* into *rec*.
fn read_record(stream: &mut Utf8Stream, sep: u8, rec: &mut RecordBuf) -> Result<ReadRecResult, String> {
    rec.clear();
    let (first, fb) = stream.peek_byte()?;
    if fb {
        return Ok(ReadRecResult::FallbackWindows1252);
    }
    if first.is_none() {
        return Ok(ReadRecResult::Eof);
    }
    rec.start_line = stream.line_no;

    loop {
        let (next, fb) = stream.peek_byte()?;
        if fb {
            return Ok(ReadRecResult::FallbackWindows1252);
        }
        let start = rec.bytes.len();
        let field_line = stream.line_no;

        match next {
            None => {
                // Reached EOF right after a trailing separator.
                rec.fields.push(FieldSpan { start, end: start, quoted: false });
                return Ok(ReadRecResult::Record);
            }
            Some(b'"') => {
                stream.pos += 1;
                loop {
                    if let DecodeOutcome::FallbackWindows1252 = stream.ensure(1)? {
                        return Ok(ReadRecResult::FallbackWindows1252);
                    }
                    if stream.pos >= stream.utf8.len() {
                        return Err(format!("Unclosed quoted field starting on line {field_line}."));
                    }
                    match memchr::memchr3(b'"', b'\n', b'\r', &stream.utf8[stream.pos..]) {
                        Some(idx) => {
                            let b = stream.utf8[stream.pos + idx];
                            rec.bytes.extend_from_slice(&stream.utf8[stream.pos..stream.pos + idx]);
                            stream.pos += idx + 1;
                            if b == b'"' {
                                let (after, fb) = stream.peek_byte()?;
                                if fb {
                                    return Ok(ReadRecResult::FallbackWindows1252);
                                }
                                match after {
                                    Some(b'"') => {
                                        rec.bytes.push(b'"');
                                        stream.pos += 1;
                                    }
                                    Some(c) if sep != 0 && c == sep => {
                                        let end = rec.bytes.len();
                                        rec.fields.push(FieldSpan { start, end, quoted: true });
                                        stream.pos += 1;
                                        break;
                                    }
                                    Some(b'\n') => {
                                        let end = rec.bytes.len();
                                        rec.fields.push(FieldSpan { start, end, quoted: true });
                                        stream.pos += 1;
                                        stream.line_no += 1;
                                        return Ok(ReadRecResult::Record);
                                    }
                                    Some(b'\r') => {
                                        let end = rec.bytes.len();
                                        rec.fields.push(FieldSpan { start, end, quoted: true });
                                        stream.pos += 1;
                                        let (after_cr, fb) = stream.peek_byte()?;
                                        if fb {
                                            return Ok(ReadRecResult::FallbackWindows1252);
                                        }
                                        if after_cr == Some(b'\n') {
                                            stream.pos += 1;
                                        }
                                        stream.line_no += 1;
                                        return Ok(ReadRecResult::Record);
                                    }
                                    None => {
                                        let end = rec.bytes.len();
                                        rec.fields.push(FieldSpan { start, end, quoted: true });
                                        return Ok(ReadRecResult::Record);
                                    }
                                    Some(_) => {
                                        return Err(format!("Malformed quoted field on line {field_line}."));
                                    }
                                }
                            } else if b == b'\n' {
                                rec.bytes.push(b'\n');
                                stream.line_no += 1;
                            } else {
                                // b == b'\r'
                                rec.bytes.push(b'\r');
                                let (after_cr, fb) = stream.peek_byte()?;
                                if fb {
                                    return Ok(ReadRecResult::FallbackWindows1252);
                                }
                                if after_cr == Some(b'\n') {
                                    rec.bytes.push(b'\n');
                                    stream.pos += 1;
                                }
                                stream.line_no += 1;
                            }
                        }
                        None => {
                            rec.bytes.extend_from_slice(&stream.utf8[stream.pos..]);
                            stream.pos = stream.utf8.len();
                        }
                    }
                }
            }
            Some(_) => loop {
                if let DecodeOutcome::FallbackWindows1252 = stream.ensure(1)? {
                    return Ok(ReadRecResult::FallbackWindows1252);
                }
                if stream.pos >= stream.utf8.len() {
                    let end = rec.bytes.len();
                    rec.fields.push(FieldSpan { start, end, quoted: false });
                    return Ok(ReadRecResult::Record);
                }
                let hit = if sep == 0 {
                    memchr::memchr2(b'\n', b'\r', &stream.utf8[stream.pos..])
                } else {
                    memchr::memchr3(sep, b'\n', b'\r', &stream.utf8[stream.pos..])
                };
                match hit {
                    Some(idx) => {
                        let chunk = &stream.utf8[stream.pos..stream.pos + idx];
                        rec.bytes.extend_from_slice(chunk);
                        let delim = stream.utf8[stream.pos + idx];
                        stream.pos += idx + 1;
                        let end = rec.bytes.len();
                        rec.fields.push(FieldSpan { start, end, quoted: false });
                        if sep != 0 && delim == sep {
                            break;
                        }
                        if delim == b'\r' {
                            let (after_cr, fb) = stream.peek_byte()?;
                            if fb {
                                return Ok(ReadRecResult::FallbackWindows1252);
                            }
                            if after_cr == Some(b'\n') {
                                stream.pos += 1;
                            }
                        }
                        stream.line_no += 1;
                        return Ok(ReadRecResult::Record);
                    }
                    None => {
                        let chunk = &stream.utf8[stream.pos..];
                        rec.bytes.extend_from_slice(chunk);
                        stream.pos = stream.utf8.len();
                    }
                }
            },
        }
    }
}

fn is_empty_record(rec: &RecordBuf) -> bool {
    rec.len() == 1 && {
        let (s, quoted) = rec.field(0);
        s.is_empty() && !quoted
    }
}

fn is_empty_sample_row(row: &[(String, bool)]) -> bool {
    row.len() == 1 && row[0].0.is_empty() && !row[0].1
}

/// Parses up to `max_rows` records from an in-memory UTF-8 sample buffer
/// using the exact same [`read_record`] parser used for streaming reads.
fn read_sample_records(
    sample: &[u8],
    sep: u8,
    max_rows: usize,
    partial_eof_ok: bool,
) -> Option<Vec<Vec<(String, bool)>>> {
    let mut stream = Utf8Stream::from_memory(sample);
    let mut rec = RecordBuf::default();
    let mut rows = Vec::new();
    while rows.len() < max_rows {
        match read_record(&mut stream, sep, &mut rec) {
            Ok(ReadRecResult::Record) => {
                let row = (0..rec.len())
                    .map(|i| {
                        let (s, q) = rec.field(i);
                        (s.to_string(), q)
                    })
                    .collect();
                rows.push(row);
            }
            Ok(ReadRecResult::Eof) => break,
            Ok(ReadRecResult::FallbackWindows1252) => return None,
            Err(err) => {
                if partial_eof_ok && !rows.is_empty() && err.starts_with("Unclosed quoted field") {
                    break;
                }
                return None;
            }
        }
    }
    Some(rows)
}

// --- separator, decimal, and header detection -------------------------------

fn is_simple_comma_decimal(s: &str) -> bool {
    let s = s.trim();
    let s = s.strip_prefix(['+', '-']).unwrap_or(s);
    let Some((int_part, frac)) = s.split_once(',') else { return false };
    if frac.is_empty() || frac.contains(',') || frac.contains('.') {
        return false;
    }
    valid_plain_int_part(int_part) && frac.bytes().all(|b| b.is_ascii_digit())
}

fn detect_separator(sample: &[u8], partial_eof_ok: bool) -> Option<Separator> {
    if sample.is_empty() {
        return None;
    }
    let mut best: Option<(Separator, f64)> = None;

    for (rank, &sep) in ALL_SEPARATORS.iter().enumerate() {
        let Some(raw_rows) = read_sample_records(sample, sep.byte(), SAMPLE_MAX_ROWS, partial_eof_ok) else {
            continue;
        };
        let rows: Vec<&[(String, bool)]> =
            raw_rows.iter().filter(|r| !is_empty_sample_row(r)).map(Vec::as_slice).collect();
        if rows.is_empty() {
            continue;
        }
        // Ignore a potentially truncated last row in a partial sample when > 2 rows exist.
        let rows = if partial_eof_ok && rows.len() > 2 { &rows[..rows.len() - 1] } else { &rows[..] };

        let mut counts: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
        for r in rows {
            *counts.entry(r.len()).or_insert(0) += 1;
        }
        let (&modal_cols, &modal_rows) = counts.iter().max_by_key(|(cols, cnt)| (**cnt, **cols)).unwrap();
        if modal_cols < 2 {
            continue;
        }
        let consistency = modal_rows as f64 / rows.len() as f64;
        // Require majority agreement (or multiple rows all having >= 2 fields so short/long rows still detect).
        if consistency <= 0.5 && !(modal_rows >= 2 && rows.iter().all(|r| r.len() >= 2)) {
            continue;
        }

        let mut stray_other_sep = 0usize;
        let mut decimal_comma_hits = 0usize;
        let mut total_cells = 0usize;
        for r in rows {
            for (cell, quoted) in *r {
                total_cells += 1;
                if *quoted {
                    continue;
                }
                if sep != Separator::Comma && is_simple_comma_decimal(cell) {
                    decimal_comma_hits += 1;
                }
                for &other in &ALL_SEPARATORS {
                    if other == sep {
                        continue;
                    }
                    // A comma inside a valid decimal-comma number is not a stray separator.
                    if other == Separator::Comma && is_simple_comma_decimal(cell) {
                        continue;
                    }
                    if cell.as_bytes().contains(&other.byte()) {
                        // A comma after digits and before digits with non-3 len could be prose;
                        // other separators (;, \t, |) inside an unquoted cell are strong evidence
                        // against the current candidate.
                        if other != Separator::Comma {
                            stray_other_sep += 1;
                        }
                    }
                }
            }
        }
        let total = total_cells.max(1) as f64;
        let stray_ratio = stray_other_sep as f64 / total;
        let dec_comma_ratio = decimal_comma_hits as f64 / total;

        let score = consistency * 100.0
            + (modal_cols.min(50) as f64) * 0.2
            + dec_comma_ratio * 25.0
            - stray_ratio * 80.0
            // Slight deterministic tie-break matching ALL_SEPARATORS order.
            - (rank as f64) * 0.001;

        if best.is_none_or(|(_, s)| score > s) {
            best = Some((sep, score));
        }
    }

    best.map(|(s, _)| s)
}

fn valid_plain_int_part(s: &str) -> bool {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    s.len() == 1 || !s.starts_with('0')
}

/// Parses an integer with optional unambiguous thousands grouping.
/// Requires at least TWO groups of 3 digits so `"1,234"` alone stays ambiguous.
fn parse_grouped_int(s: &str, group_sep: char) -> Option<i64> {
    let (neg, rest) = if let Some(r) = s.strip_prefix('-') { (true, r) } else { (false, s) };
    let mut parts = rest.split(group_sep);
    let first = parts.next()?;
    if first.is_empty()
        || first.len() > 3
        || first.starts_with('0')
        || !first.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let mut digits = String::with_capacity(rest.len());
    digits.push_str(first);
    let mut groups = 0usize;
    for p in parts {
        if p.len() != 3 || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.push_str(p);
        groups += 1;
    }
    if groups < 2 {
        return None;
    }
    let signed = if neg { format!("-{digits}") } else { digits };
    signed.parse::<i64>().ok()
}

fn parse_grouped_float(s: &str, group_sep: char, dec_sep: char) -> Option<f64> {
    let (neg, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };
    let (int_side, frac_exp) = rest.split_once(dec_sep)?;
    let (frac, exp) = match frac_exp.split_once(['e', 'E']) {
        Some((f, e)) => (f, Some(e)),
        None => (frac_exp, None),
    };
    if frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if let Some(e) = exp {
        let e = e.strip_prefix(['+', '-']).unwrap_or(e);
        if e.is_empty() || !e.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    let mut parts = int_side.split(group_sep);
    let first = parts.next()?;
    if first.is_empty()
        || first.len() > 3
        || first.starts_with('0')
        || !first.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let mut norm = String::with_capacity(s.len() + 1);
    if neg {
        norm.push('-');
    }
    norm.push_str(first);
    let mut groups = 0usize;
    for p in parts {
        if p.len() != 3 || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        norm.push_str(p);
        groups += 1;
    }
    if groups < 1 {
        return None;
    }
    norm.push('.');
    norm.push_str(frac);
    if let Some(e) = exp {
        norm.push('e');
        norm.push_str(e);
    }
    norm.parse::<f64>().ok()
}

/// Checks whether a string is an unambiguous comma-decimal or point-decimal float for detection.
fn decimal_evidence(s: &str) -> Option<DecimalSign> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    // Unmistakable thousands + decimal: e.g. 1.234,56 or 1,234.56
    if parse_grouped_float(s, '.', ',').is_some() {
        return Some(DecimalSign::Comma);
    }
    if parse_grouped_float(s, ',', '.').is_some() {
        return Some(DecimalSign::Point);
    }
    let unsigned = s.strip_prefix(['+', '-']).unwrap_or(s);
    if let Some((int_part, frac_exp)) = unsigned.split_once(',')
        && !frac_exp.contains([',', '.'])
    {
        let (frac, exp) = frac_exp.split_once(['e', 'E']).map_or((frac_exp, None), |(f, e)| (f, Some(e)));
        let exp_ok = exp.is_none_or(|e| {
            let e = e.strip_prefix(['+', '-']).unwrap_or(e);
            !e.is_empty() && e.bytes().all(|b| b.is_ascii_digit())
        });
        if valid_plain_int_part(int_part)
            && !frac.is_empty()
            && frac.bytes().all(|b| b.is_ascii_digit())
            && exp_ok
            && (frac.len() != 3 || exp.is_some() || int_part == "0")
        {
            return Some(DecimalSign::Comma);
        }
    }
    if let Some((int_part, frac_exp)) = unsigned.split_once('.')
        && !frac_exp.contains(['.', ','])
    {
        let (frac, exp) = frac_exp.split_once(['e', 'E']).map_or((frac_exp, None), |(f, e)| (f, Some(e)));
        let exp_ok = exp.is_none_or(|e| {
            let e = e.strip_prefix(['+', '-']).unwrap_or(e);
            !e.is_empty() && e.bytes().all(|b| b.is_ascii_digit())
        });
        if valid_plain_int_part(int_part)
            && !frac.is_empty()
            && frac.bytes().all(|b| b.is_ascii_digit())
            && exp_ok
            && (frac.len() != 3 || exp.is_some() || int_part == "0")
        {
            return Some(DecimalSign::Point);
        }
    }
    None
}

fn detect_decimal(rows: &[Vec<(String, bool)>]) -> Option<DecimalSign> {
    if rows.is_empty() {
        return None;
    }
    let start = usize::from(rows.len() >= 2);
    let mut comma_hits = 0usize;
    let mut point_hits = 0usize;
    for r in &rows[start..] {
        for (cell, _) in r {
            match decimal_evidence(cell) {
                Some(DecimalSign::Comma) => comma_hits += 1,
                Some(DecimalSign::Point) => point_hits += 1,
                None => {}
            }
        }
    }
    // If start skipped row 0 and found nothing, also inspect row 0 (e.g. headerless single data row).
    if comma_hits == 0 && point_hits == 0 && start == 1 {
        for (cell, _) in &rows[0] {
            match decimal_evidence(cell) {
                Some(DecimalSign::Comma) => comma_hits += 1,
                Some(DecimalSign::Point) => point_hits += 1,
                None => {}
            }
        }
    }
    if comma_hits == 0 && point_hits == 0 {
        None
    } else if comma_hits > 0 && point_hits == 0 {
        Some(DecimalSign::Comma)
    } else if point_hits > 0 && comma_hits == 0 {
        Some(DecimalSign::Point)
    } else if comma_hits > point_hits.saturating_mul(2) {
        Some(DecimalSign::Comma)
    } else {
        Some(DecimalSign::Point)
    }
}

fn decide_decimal(comma_hits: usize, point_hits: usize) -> DecimalSign {
    if comma_hits > 0 && point_hits == 0 {
        DecimalSign::Comma
    } else if point_hits > 0 && comma_hits == 0 {
        DecimalSign::Point
    } else if comma_hits > point_hits.saturating_mul(2) {
        DecimalSign::Comma
    } else {
        DecimalSign::Point
    }
}

// --- cell value parsers -----------------------------------------------------

fn int_exact_as_f64(i: i64) -> bool {
    let f = i as f64;
    f.is_finite() && (f as i128) == i128::from(i)
}

fn parse_int(raw: &str, decimal: DecimalSign) -> Option<i64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    // Leading '+' keeps values such as phone numbers ("+491701234567") as text.
    let unsigned = s.strip_prefix('-').unwrap_or(s);
    if valid_plain_int_part(unsigned) {
        return s.parse::<i64>().ok();
    }
    // Unambiguous thousands-only integer (requires >= 2 groups of 3 digits).
    let group_sep = match decimal {
        DecimalSign::Point => ',',
        DecimalSign::Comma => '.',
    };
    parse_grouped_int(s, group_sep)
}

enum FloatKind {
    Finite(f64),
    NonFinite(f64),
}

fn parse_float(raw: &str, decimal: DecimalSign) -> Option<FloatKind> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    match s.to_ascii_lowercase().as_str() {
        "nan" => return Some(FloatKind::NonFinite(f64::NAN)),
        "inf" | "+inf" | "infinity" | "+infinity" => return Some(FloatKind::NonFinite(f64::INFINITY)),
        "-inf" | "-infinity" => return Some(FloatKind::NonFinite(f64::NEG_INFINITY)),
        _ => {}
    }

    let (dec_sep, group_sep) = match decimal {
        DecimalSign::Point => ('.', ','),
        DecimalSign::Comma => (',', '.'),
    };
    // Unmistakable thousands + decimal (e.g. 1.234,56 with comma decimal or 1,234.56 with point).
    if let Some(f) = parse_grouped_float(s, group_sep, dec_sep) {
        return Some(FloatKind::Finite(f));
    }

    let (neg, unsigned) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };

    // Simple decimal (no thousands separator).
    let (mantissa, exp) = match unsigned.split_once(['e', 'E']) {
        Some((m, e)) => (m, Some(e)),
        None => (unsigned, None),
    };
    if let Some(e) = exp {
        let e_digits = e.strip_prefix(['+', '-']).unwrap_or(e);
        if e_digits.is_empty() || !e_digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }

    let (int_part, frac_part) = match mantissa.split_once(dec_sep) {
        Some((i, f)) => {
            if f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            (i, Some(f))
        }
        None => {
            // An integer mantissa with an exponent ("12E5", "1E10") is often a part number;
            // only treat it as a float when the exponent carries an explicit sign ("1e+16", "1e-05").
            let e = exp?;
            if !e.starts_with(['+', '-']) {
                return None;
            }
            (mantissa, None)
        }
    };
    if !valid_plain_int_part(int_part) {
        return None;
    }

    let mut norm = String::with_capacity(s.len() + 1);
    if neg {
        norm.push('-');
    }
    norm.push_str(int_part);
    if let Some(f) = frac_part {
        norm.push('.');
        norm.push_str(f);
    }
    if let Some(e) = exp {
        norm.push('e');
        norm.push_str(e);
    }
    norm.parse::<f64>().ok().map(FloatKind::Finite)
}

fn parse_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn is_valid_date(y: i64, m: u32, d: u32) -> bool {
    if !(1..=9999).contains(&y) || !(1..=12).contains(&m) || d < 1 {
        return false;
    }
    let days = days_from_civil(y, m, d);
    civil(days) == (y, m, d)
}

fn parse_iso_date(raw: &str) -> Option<i32> {
    let s = raw.trim();
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    if !b[0..4].iter().all(u8::is_ascii_digit)
        || !b[5..7].iter().all(u8::is_ascii_digit)
        || !b[8..10].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let y: i64 = s[0..4].parse().ok()?;
    let m: u32 = s[5..7].parse().ok()?;
    let d: u32 = s[8..10].parse().ok()?;
    if !is_valid_date(y, m, d) {
        return None;
    }
    i32::try_from(days_from_civil(y, m, d)).ok()
}

fn parse_iso_datetime(raw: &str) -> Option<(i64, bool)> {
    let s = raw.trim();
    let b = s.as_bytes();
    if b.len() < 16 {
        return None;
    }
    if b[10] != b' ' && b[10] != b'T' && b[10] != b't' {
        return None;
    }
    let days = parse_iso_date(&s[..10])?;
    let mut time_str = &s[11..];
    let has_z = if let Some(stripped) = time_str.strip_suffix(['Z', 'z']) {
        time_str = stripped;
        true
    } else {
        false
    };
    let (hms, frac) = match time_str.split_once('.') {
        Some((h, f)) => (h, Some(f)),
        None => (time_str, None),
    };
    let hb = hms.as_bytes();
    let (h, mi, sec): (i64, i64, i64) = if hb.len() == 5 && hb[2] == b':' {
        if !hb[0..2].iter().all(u8::is_ascii_digit) || !hb[3..5].iter().all(u8::is_ascii_digit) {
            return None;
        }
        (hms[0..2].parse().ok()?, hms[3..5].parse().ok()?, 0)
    } else if hb.len() == 8 && hb[2] == b':' && hb[5] == b':' {
        if !hb[0..2].iter().all(u8::is_ascii_digit)
            || !hb[3..5].iter().all(u8::is_ascii_digit)
            || !hb[6..8].iter().all(u8::is_ascii_digit)
        {
            return None;
        }
        (hms[0..2].parse().ok()?, hms[3..5].parse().ok()?, hms[6..8].parse().ok()?)
    } else {
        return None;
    };
    if !(0..=23).contains(&h) || !(0..=59).contains(&mi) || !(0..=59).contains(&sec) {
        return None;
    }
    let mut ms: i64 = 0;
    if let Some(f) = frac {
        if f.is_empty() || !f.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        // Only accept fractional seconds that fit losslessly in milliseconds (trailing zeros OK).
        if f.len() > 3 && !f[3..].bytes().all(|c| c == b'0') {
            return None;
        }
        let fb = f.as_bytes();
        let d0 = i64::from(fb[0] - b'0');
        let d1 = i64::from(fb.get(1).copied().unwrap_or(b'0') - b'0');
        let d2 = i64::from(fb.get(2).copied().unwrap_or(b'0') - b'0');
        ms = d0 * 100 + d1 * 10 + d2;
    }
    Some((i64::from(days) * 86_400_000 + ((h * 60 + mi) * 60 + sec) * 1000 + ms, has_z))
}

#[derive(Clone, Copy, Debug)]
struct SlashDate {
    sep: u8,
    dmy: Option<i32>,
    mdy: Option<i32>,
}

fn parse_dmy_or_mdy_date(raw: &str) -> Option<SlashDate> {
    let s = raw.trim();
    let sep = if s.contains('/') {
        b'/'
    } else if s.contains('.') {
        b'.'
    } else if s.contains('-') {
        b'-'
    } else {
        return None;
    };
    let mut parts = s.split(sep as char);
    let p0 = parts.next()?;
    let p1 = parts.next()?;
    let p2 = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    // Year must be 4 digits in the third position (ISO is YYYY-MM-DD, handled separately).
    if !(1..=2).contains(&p0.len()) || !(1..=2).contains(&p1.len()) || p2.len() != 4 {
        return None;
    }
    if !p0.bytes().all(|b| b.is_ascii_digit())
        || !p1.bytes().all(|b| b.is_ascii_digit())
        || !p2.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let a: u32 = p0.parse().ok()?;
    let b: u32 = p1.parse().ok()?;
    let y: i64 = p2.parse().ok()?;
    let dmy = is_valid_date(y, b, a).then(|| days_from_civil(y, b, a) as i32);
    let mdy = is_valid_date(y, a, b).then(|| days_from_civil(y, a, b) as i32);
    if dmy.is_none() && mdy.is_none() {
        return None;
    }
    Some(SlashDate { sep, dmy, mdy })
}

// --- column type inference state machine ------------------------------------

#[derive(Clone, Copy, Debug)]
enum ColState {
    Empty,
    Int { has_inexact_f64: bool },
    Float { has_finite: bool },
    Bool,
    Date,
    Datetime { has_z: bool, has_no_z: bool },
    RegionalDate { sep: u8, can_dmy: bool, can_mdy: bool },
    Text,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FinalColType {
    Int,
    Float,
    Bool,
    Date,
    Datetime { utc: bool },
    DateDayFirst(u8),
    DateMonthFirst(u8),
    Text,
}

impl ColState {
    fn observe(&mut self, raw: &str, decimal: DecimalSign) {
        if matches!(self, ColState::Text) {
            return;
        }
        if raw.is_empty() {
            return;
        }
        match *self {
            ColState::Empty => {
                if let Some(i) = parse_int(raw, decimal) {
                    *self = ColState::Int { has_inexact_f64: !int_exact_as_f64(i) };
                } else if let Some(fk) = parse_float(raw, decimal) {
                    *self = ColState::Float { has_finite: matches!(fk, FloatKind::Finite(_)) };
                } else if parse_bool(raw).is_some() {
                    *self = ColState::Bool;
                } else if parse_iso_date(raw).is_some() {
                    *self = ColState::Date;
                } else if let Some((_, has_z)) = parse_iso_datetime(raw) {
                    *self = ColState::Datetime { has_z, has_no_z: !has_z };
                } else if let Some(sd) = parse_dmy_or_mdy_date(raw) {
                    *self = ColState::RegionalDate {
                        sep: sd.sep,
                        can_dmy: sd.dmy.is_some(),
                        can_mdy: sd.mdy.is_some(),
                    };
                } else {
                    *self = ColState::Text;
                }
            }
            ColState::Int { has_inexact_f64 } => {
                if let Some(i) = parse_int(raw, decimal) {
                    *self = ColState::Int { has_inexact_f64: has_inexact_f64 || !int_exact_as_f64(i) };
                } else if parse_float(raw, decimal).is_some() {
                    // Preserve exactness: if an integer > 2^53 (not exact as f64) shares a column
                    // with a float, keep the column as text instead of losing digits.
                    if has_inexact_f64 {
                        *self = ColState::Text;
                    } else {
                        *self = ColState::Float { has_finite: true };
                    }
                } else {
                    *self = ColState::Text;
                }
            }
            ColState::Float { has_finite } => {
                if let Some(i) = parse_int(raw, decimal) {
                    if !int_exact_as_f64(i) {
                        *self = ColState::Text;
                    } else {
                        *self = ColState::Float { has_finite: true };
                    }
                } else if let Some(fk) = parse_float(raw, decimal) {
                    *self = ColState::Float { has_finite: has_finite || matches!(fk, FloatKind::Finite(_)) };
                } else {
                    *self = ColState::Text;
                }
            }
            ColState::Bool => {
                if parse_bool(raw).is_none() {
                    *self = ColState::Text;
                }
            }
            ColState::Date => {
                if parse_iso_date(raw).is_some() {
                    // stays Date
                } else if let Some((_, has_z)) = parse_iso_datetime(raw) {
                    *self = ColState::Datetime { has_z, has_no_z: !has_z };
                } else {
                    *self = ColState::Text;
                }
            }
            ColState::Datetime { has_z, has_no_z } => {
                if let Some((_, z)) = parse_iso_datetime(raw) {
                    let nz = has_z || z;
                    let nn = has_no_z || !z;
                    // Mixed Z and non-Z date-times stay text.
                    if nz && nn {
                        *self = ColState::Text;
                    } else {
                        *self = ColState::Datetime { has_z: nz, has_no_z: nn };
                    }
                } else if parse_iso_date(raw).is_none() {
                    *self = ColState::Text;
                }
            }
            ColState::RegionalDate { sep, can_dmy, can_mdy } => {
                if let Some(sd) = parse_dmy_or_mdy_date(raw)
                    && sd.sep == sep
                {
                    let d = can_dmy && sd.dmy.is_some();
                    let m = can_mdy && sd.mdy.is_some();
                    if d || m {
                        *self = ColState::RegionalDate { sep, can_dmy: d, can_mdy: m };
                    } else {
                        *self = ColState::Text;
                    }
                } else {
                    *self = ColState::Text;
                }
            }
            ColState::Text => {}
        }
    }

    fn finalize(self) -> FinalColType {
        match self {
            ColState::Empty | ColState::Text => FinalColType::Text,
            ColState::Int { .. } => FinalColType::Int,
            ColState::Float { has_finite: true } => FinalColType::Float,
            ColState::Float { has_finite: false } => FinalColType::Text,
            ColState::Bool => FinalColType::Bool,
            ColState::Date => FinalColType::Date,
            ColState::Datetime { has_z, .. } => FinalColType::Datetime { utc: has_z },
            ColState::RegionalDate { sep, can_dmy: true, can_mdy: false } => FinalColType::DateDayFirst(sep),
            ColState::RegionalDate { sep, can_dmy: false, can_mdy: true } => {
                FinalColType::DateMonthFirst(sep)
            }
            ColState::RegionalDate { .. } => FinalColType::Text,
        }
    }
}

fn detect_header(rows: &[Vec<(String, bool)>], decimal: DecimalSign) -> bool {
    if rows.is_empty() {
        return false;
    }
    if rows.len() == 1 {
        let row0 = &rows[0];
        let non_empty: Vec<&str> = row0.iter().map(|(s, _)| s.as_str()).filter(|s| !s.is_empty()).collect();
        if non_empty.is_empty() {
            return false;
        }
        let all_typed = non_empty.iter().all(|s| {
            parse_int(s, decimal).is_some()
                || parse_float(s, decimal).is_some()
                || parse_bool(s).is_some()
                || parse_iso_date(s).is_some()
                || parse_iso_datetime(s).is_some()
                || parse_dmy_or_mdy_date(s).is_some()
        });
        return !all_typed;
    }
    let width = rows[0].len();
    let mut mismatch_typed = 0usize;
    let mut match_typed = 0usize;
    for c in 0..width {
        let mut st = ColState::Empty;
        for r in &rows[1..] {
            if let Some((cell, _)) = r.get(c) {
                st.observe(cell, decimal);
            }
        }
        let col_type = st.finalize();
        let h = rows[0][c].0.as_str();
        if h.is_empty() {
            continue;
        }
        match col_type {
            FinalColType::Text => {}
            FinalColType::Int => {
                if parse_int(h, decimal).is_some() {
                    match_typed += 1;
                } else {
                    mismatch_typed += 1;
                }
            }
            FinalColType::Float => {
                if parse_float(h, decimal).is_some() || parse_int(h, decimal).is_some() {
                    match_typed += 1;
                } else {
                    mismatch_typed += 1;
                }
            }
            FinalColType::Bool => {
                if parse_bool(h).is_some() {
                    match_typed += 1;
                } else {
                    mismatch_typed += 1;
                }
            }
            FinalColType::Date => {
                if parse_iso_date(h).is_some() {
                    match_typed += 1;
                } else {
                    mismatch_typed += 1;
                }
            }
            FinalColType::Datetime { .. } => {
                if parse_iso_datetime(h).is_some() || parse_iso_date(h).is_some() {
                    match_typed += 1;
                } else {
                    mismatch_typed += 1;
                }
            }
            FinalColType::DateDayFirst(_) | FinalColType::DateMonthFirst(_) => {
                if parse_dmy_or_mdy_date(h).is_some() {
                    match_typed += 1;
                } else {
                    mismatch_typed += 1;
                }
            }
        }
    }
    if mismatch_typed > match_typed {
        return true;
    }
    if match_typed > mismatch_typed {
        return false;
    }
    // Tie (typically all text columns): treat row 0 as header if all cells are non-empty,
    // unique, and not shaped like numbers/booleans/dates.
    let mut seen = HashSet::new();
    let mut row0_clean = true;
    for (cell, _) in &rows[0] {
        let t = cell.trim();
        if t.is_empty()
            || !seen.insert(t)
            || parse_int(t, decimal).is_some()
            || parse_float(t, decimal).is_some()
            || parse_bool(t).is_some()
            || parse_iso_date(t).is_some()
            || parse_iso_datetime(t).is_some()
        {
            row0_clean = false;
            break;
        }
    }
    row0_clean
}

fn make_unique_headers(raw_names: Vec<String>) -> (Vec<String>, usize, usize) {
    let mut used = HashSet::new();
    let mut out = Vec::with_capacity(raw_names.len());
    let mut empty_count = 0usize;
    let mut dup_count = 0usize;

    for (i, given) in raw_names.into_iter().enumerate() {
        let trimmed = given.trim();
        let base = if trimmed.is_empty() {
            empty_count += 1;
            format!("column_{}", i + 1)
        } else {
            given
        };
        let mut name = base.clone();
        let mut k = 1usize;
        if used.contains(&name) {
            dup_count += 1;
            while used.contains(&name) {
                name = format!("{base}_{k}");
                k += 1;
            }
        }
        used.insert(name.clone());
        out.push(name);
    }
    (out, empty_count, dup_count)
}

// --- streaming column builder -----------------------------------------------

enum ColBuilder {
    Int(Vec<Option<i64>>),
    Float(Vec<Option<f64>>),
    Bool(Vec<Option<bool>>),
    Date(Vec<Option<i32>>),
    Datetime(Vec<Option<i64>>),
    DateDayFirst(Vec<Option<i32>>),
    DateMonthFirst(Vec<Option<i32>>),
    Text(Vec<Option<Arc<str>>>),
}

impl ColBuilder {
    fn with_capacity(ty: FinalColType, cap: usize) -> Self {
        match ty {
            FinalColType::Int => ColBuilder::Int(Vec::with_capacity(cap)),
            FinalColType::Float => ColBuilder::Float(Vec::with_capacity(cap)),
            FinalColType::Bool => ColBuilder::Bool(Vec::with_capacity(cap)),
            FinalColType::Date => ColBuilder::Date(Vec::with_capacity(cap)),
            FinalColType::Datetime { .. } => ColBuilder::Datetime(Vec::with_capacity(cap)),
            FinalColType::DateDayFirst(_) => ColBuilder::DateDayFirst(Vec::with_capacity(cap)),
            FinalColType::DateMonthFirst(_) => ColBuilder::DateMonthFirst(Vec::with_capacity(cap)),
            FinalColType::Text => ColBuilder::Text(Vec::with_capacity(cap)),
        }
    }

    fn push_null(&mut self, empty_arc: &Arc<str>, quoted: bool) {
        match self {
            ColBuilder::Int(v) => v.push(None),
            ColBuilder::Float(v) => v.push(None),
            ColBuilder::Bool(v) => v.push(None),
            ColBuilder::Date(v) | ColBuilder::DateDayFirst(v) | ColBuilder::DateMonthFirst(v) => v.push(None),
            ColBuilder::Datetime(v) => v.push(None),
            ColBuilder::Text(v) => v.push(if quoted { Some(empty_arc.clone()) } else { None }),
        }
    }

    fn push(
        &mut self,
        raw: &str,
        quoted: bool,
        decimal: DecimalSign,
        empty_arc: &Arc<str>,
        line_no: usize,
    ) -> Result<(), String> {
        if raw.is_empty() {
            self.push_null(empty_arc, quoted);
            return Ok(());
        }
        let changed = || format!("The file changed while it was being read (line {line_no}).");
        match self {
            ColBuilder::Int(v) => v.push(Some(parse_int(raw, decimal).ok_or_else(changed)?)),
            ColBuilder::Float(v) => {
                let val = parse_float(raw, decimal)
                    .map(|fk| match fk {
                        FloatKind::Finite(x) | FloatKind::NonFinite(x) => x,
                    })
                    .or_else(|| parse_int(raw, decimal).filter(|&i| int_exact_as_f64(i)).map(|i| i as f64))
                    .ok_or_else(changed)?;
                v.push(Some(val));
            }
            ColBuilder::Bool(v) => v.push(Some(parse_bool(raw).ok_or_else(changed)?)),
            ColBuilder::Date(v) => v.push(Some(parse_iso_date(raw).ok_or_else(changed)?)),
            ColBuilder::Datetime(v) => {
                let val = parse_iso_datetime(raw)
                    .map(|(ms, _)| ms)
                    .or_else(|| parse_iso_date(raw).map(|d| i64::from(d) * 86_400_000))
                    .ok_or_else(changed)?;
                v.push(Some(val));
            }
            ColBuilder::DateDayFirst(v) => {
                v.push(Some(parse_dmy_or_mdy_date(raw).and_then(|sd| sd.dmy).ok_or_else(changed)?));
            }
            ColBuilder::DateMonthFirst(v) => {
                v.push(Some(parse_dmy_or_mdy_date(raw).and_then(|sd| sd.mdy).ok_or_else(changed)?));
            }
            ColBuilder::Text(v) => v.push(Some(Arc::from(raw))),
        }
        Ok(())
    }

    fn finish(self) -> Column {
        match self {
            ColBuilder::Int(v) => Column::Int(v),
            ColBuilder::Float(v) => Column::Float(v),
            ColBuilder::Bool(v) => Column::Bool(v),
            ColBuilder::Date(v) | ColBuilder::DateDayFirst(v) | ColBuilder::DateMonthFirst(v) => {
                Column::Date(v)
            }
            ColBuilder::Datetime(v) => Column::Datetime(v),
            ColBuilder::Text(v) => Column::Str(v),
        }
    }
}

// --- reading entry point ----------------------------------------------------

/// Read a CSV file into a [`Frame`] and [`CsvInfo`], supporting cancellation
/// and progress updates through *ctx* when provided.
pub fn read_csv(
    path: &Path,
    opts: &ReadOptions,
    ctx: Option<&mut Context>,
) -> Result<(Frame, CsvInfo), String> {
    let display_path = path.to_string_lossy().into_owned();
    let mut file = open_readable(path, &display_path)?;
    let file_len = file.metadata().map_err(|e| format!("Could not inspect {display_path}: {e}"))?.len();
    let (mut encoding, mut has_bom, mut auto_utf8, mut seen_non_ascii) =
        resolve_encoding(&mut file, file_len, opts.encoding)?;
    drop(file);

    // Retry once as Windows-1252 only if Auto picked UTF-8 on an ASCII-only prefix
    // and encountered a bad byte before any valid non-ASCII UTF-8 appeared.
    let mut ctx = ctx;
    loop {
        match read_csv_with_encoding(
            path,
            &display_path,
            file_len,
            encoding,
            has_bom,
            auto_utf8,
            seen_non_ascii,
            opts,
            ctx.as_deref_mut(),
        )? {
            ReadAttempt::Done(frame, info) => return Ok((frame, *info)),
            ReadAttempt::RetryWindows1252 => {
                encoding = CsvEncoding::Windows1252;
                has_bom = false;
                auto_utf8 = false;
                seen_non_ascii = false;
            }
        }
    }
}

enum ReadAttempt {
    Done(Frame, Box<CsvInfo>),
    RetryWindows1252,
}

#[allow(clippy::too_many_arguments)]
fn read_csv_with_encoding(
    path: &Path,
    display_path: &str,
    file_len: u64,
    encoding: CsvEncoding,
    has_bom: bool,
    auto_utf8: bool,
    seen_non_ascii: bool,
    opts: &ReadOptions,
    mut ctx: Option<&mut Context>,
) -> Result<ReadAttempt, String> {
    let mut stream =
        Utf8Stream::open(path, display_path, encoding, has_bom, auto_utf8, seen_non_ascii, file_len)?;
    let mut warnings = Vec::new();
    let mut notes = Vec::new();

    if stream.skip_physical_lines(opts.skip_lines)? {
        return Ok(ReadAttempt::RetryWindows1252);
    }

    let (directive_sep, fb) = stream.try_consume_sep_directive()?;
    if fb {
        return Ok(ReadAttempt::RetryWindows1252);
    }
    let sep_directive = directive_sep.is_some();

    let (sample, fb) = stream.peek_sample(SAMPLE_BYTES)?;
    if fb {
        return Ok(ReadAttempt::RetryWindows1252);
    }
    let partial_eof_ok = !stream.eof;

    let (separator, parse_sep) = match (opts.separator, directive_sep) {
        (Some(manual), Some(dir)) => {
            if manual != dir {
                warnings.push(format!(
                    "file says sep={}, using manual separator {}",
                    dir.name(),
                    manual.name()
                ));
            }
            (Some(manual), manual.byte())
        }
        (Some(manual), None) => (Some(manual), manual.byte()),
        (None, Some(dir)) => (Some(dir), dir.byte()),
        (None, None) => match detect_separator(&sample, partial_eof_ok) {
            Some(sep) => (Some(sep), sep.byte()),
            None => (None, 0),
        },
    };

    let raw_sample_rows =
        read_sample_records(&sample, parse_sep, SAMPLE_MAX_ROWS, partial_eof_ok).unwrap_or_default();
    let first_non_empty_width = raw_sample_rows.iter().find(|r| !is_empty_sample_row(r)).map_or(0, Vec::len);
    let skip_empty_lines = parse_sep != 0 && first_non_empty_width > 1;
    let sample_rows: Vec<Vec<(String, bool)>> = if skip_empty_lines {
        raw_sample_rows.into_iter().filter(|r| !is_empty_sample_row(r)).collect()
    } else {
        raw_sample_rows
    };

    let fixed_decimal = opts.decimal.or_else(|| detect_decimal(&sample_rows));
    let header_decimal = fixed_decimal.unwrap_or(DecimalSign::Point);
    let has_header = match opts.has_header {
        HeaderMode::Yes => true,
        HeaderMode::No => false,
        HeaderMode::Auto => detect_header(&sample_rows, header_decimal),
    };

    // Track both point and comma column states across pass 1 when the sample gave no decimal evidence.
    let track_both = !opts.all_text && fixed_decimal.is_none();
    let mut comma_evidence = 0usize;
    let mut point_evidence = 0usize;

    // Pass 1: stream every row to determine exact width, row count, headers, and whole-column types.
    let mut rec = RecordBuf::default();
    let mut data_rows = 0usize;
    let mut short_rows = 0usize;
    let mut long_rows = 0usize;
    let mut empty_lines = 0usize;
    let mut first_long_line: Option<usize> = None;

    let first_record = loop {
        match read_record(&mut stream, parse_sep, &mut rec)? {
            ReadRecResult::FallbackWindows1252 => return Ok(ReadAttempt::RetryWindows1252),
            ReadRecResult::Eof => break None,
            ReadRecResult::Record => {
                if skip_empty_lines && is_empty_record(&rec) {
                    empty_lines += 1;
                    continue;
                }
                break Some(());
            }
        }
    };

    let (expected_width, raw_headers, mut states_point, mut states_comma) = match first_record {
        None => {
            let decimal = fixed_decimal.unwrap_or(DecimalSign::Point);
            let info = CsvInfo {
                encoding,
                bom: has_bom,
                separator,
                sep_directive,
                has_header: false,
                decimal,
                rows: 0,
                columns: 0,
                column_types: IndexMap::new(),
                utc_columns: Vec::new(),
                short_rows: 0,
                long_rows: 0,
                empty_lines,
                skipped_lines: opts.skip_lines,
                notes,
                warnings,
            };
            return Ok(ReadAttempt::Done(Frame::default(), Box::new(info)));
        }
        Some(()) => {
            let width = rec.len();
            let mut st_p = vec![ColState::Empty; width];
            let mut st_c = if track_both { vec![ColState::Empty; width] } else { Vec::new() };
            let hdrs = if has_header {
                (0..width).map(|i| rec.field(i).0.to_string()).collect()
            } else {
                if !opts.all_text {
                    for i in 0..width {
                        let cell = rec.field(i).0;
                        if track_both {
                            match decimal_evidence(cell) {
                                Some(DecimalSign::Comma) => comma_evidence += 1,
                                Some(DecimalSign::Point) => point_evidence += 1,
                                None => {}
                            }
                            st_p[i].observe(cell, DecimalSign::Point);
                            st_c[i].observe(cell, DecimalSign::Comma);
                        } else {
                            st_p[i].observe(cell, fixed_decimal.unwrap_or(DecimalSign::Point));
                        }
                    }
                }
                data_rows = 1;
                (1..=width).map(|i| format!("column_{i}")).collect()
            };
            (width, hdrs, st_p, st_c)
        }
    };

    loop {
        if data_rows.is_multiple_of(PROGRESS_INTERVAL_ROWS)
            && let Some(c) = ctx.as_deref_mut()
        {
            if c.is_cancelled() {
                return Err("Cancelled.".into());
            }
            c.progress(stream.progress_pct(0, 50));
        }
        match read_record(&mut stream, parse_sep, &mut rec)? {
            ReadRecResult::FallbackWindows1252 => return Ok(ReadAttempt::RetryWindows1252),
            ReadRecResult::Eof => break,
            ReadRecResult::Record => {
                if skip_empty_lines && is_empty_record(&rec) {
                    empty_lines += 1;
                    continue;
                }
                let n = rec.len();
                if n < expected_width {
                    short_rows += 1;
                } else if n > expected_width {
                    if !opts.keep_going {
                        return Err(format!(
                            "Line {} has {n} fields, expected {expected_width}.",
                            rec.start_line
                        ));
                    }
                    long_rows += 1;
                    first_long_line.get_or_insert(rec.start_line);
                }
                if !opts.all_text {
                    let take = n.min(expected_width);
                    for i in 0..take {
                        let cell = rec.field(i).0;
                        if track_both {
                            match decimal_evidence(cell) {
                                Some(DecimalSign::Comma) => comma_evidence += 1,
                                Some(DecimalSign::Point) => point_evidence += 1,
                                None => {}
                            }
                            states_point[i].observe(cell, DecimalSign::Point);
                            states_comma[i].observe(cell, DecimalSign::Comma);
                        } else {
                            states_point[i].observe(cell, fixed_decimal.unwrap_or(DecimalSign::Point));
                        }
                    }
                }
                data_rows += 1;
            }
        }
    }

    let decimal = fixed_decimal.unwrap_or_else(|| decide_decimal(comma_evidence, point_evidence));
    let chosen_states = if track_both && decimal == DecimalSign::Comma { states_comma } else { states_point };

    let (names, empty_hdrs, dup_hdrs) =
        if has_header { make_unique_headers(raw_headers) } else { (raw_headers, 0, 0) };
    if empty_hdrs > 0 {
        warnings.push(format!(
            "{empty_hdrs} empty header{} named automatically",
            if empty_hdrs == 1 { "" } else { "s" }
        ));
    }
    if dup_hdrs > 0 {
        warnings
            .push(format!("{dup_hdrs} duplicate header{} made unique", if dup_hdrs == 1 { "" } else { "s" }));
    }
    if short_rows > 0 {
        warnings.push(format!(
            "{short_rows} short row{} padded with missing values",
            if short_rows == 1 { "" } else { "s" }
        ));
    }
    if long_rows > 0 {
        let first = first_long_line.unwrap_or(1);
        warnings.push(format!(
            "{long_rows} long row{} truncated (first at line {first})",
            if long_rows == 1 { "" } else { "s" }
        ));
    }

    let final_types: Vec<FinalColType> = if opts.all_text {
        vec![FinalColType::Text; expected_width]
    } else {
        chosen_states.into_iter().map(ColState::finalize).collect()
    };

    let mut utc_columns = Vec::new();
    for (name, ty) in names.iter().zip(&final_types) {
        if matches!(ty, FinalColType::Datetime { utc: true }) {
            utc_columns.push(name.clone());
            notes.push(format!("{name}: times are UTC"));
        }
    }

    // Pass 2: stream data rows directly into pre-allocated typed columns.
    // Any mismatch in structure, row count, or parsing means the file changed between passes.
    let changed_err = || "The file changed while it was being read.".to_string();
    let mut stream2 = Utf8Stream::open(path, display_path, encoding, has_bom, false, false, file_len)?;
    if stream2.skip_physical_lines(opts.skip_lines)? {
        return Err(changed_err());
    }
    if sep_directive {
        let (dir2, fb) = stream2.try_consume_sep_directive()?;
        if fb || dir2 != directive_sep {
            return Err(changed_err());
        }
    }

    let mut pass2_empty_lines = 0usize;
    let mut pass2_short_rows = 0usize;
    let mut pass2_long_rows = 0usize;

    if has_header {
        loop {
            match read_record(&mut stream2, parse_sep, &mut rec)? {
                ReadRecResult::FallbackWindows1252 => return Err(changed_err()),
                ReadRecResult::Eof => return Err(changed_err()),
                ReadRecResult::Record => {
                    if skip_empty_lines && is_empty_record(&rec) {
                        pass2_empty_lines += 1;
                        continue;
                    }
                    if rec.len() != expected_width {
                        return Err(changed_err());
                    }
                    break;
                }
            }
        }
    }

    let mut builders: Vec<ColBuilder> =
        final_types.iter().map(|&ty| ColBuilder::with_capacity(ty, data_rows)).collect();
    let empty_arc: Arc<str> = Arc::from("");
    let mut loaded = 0usize;

    loop {
        if loaded.is_multiple_of(PROGRESS_INTERVAL_ROWS)
            && let Some(c) = ctx.as_deref_mut()
        {
            if c.is_cancelled() {
                return Err("Cancelled.".into());
            }
            c.progress(stream2.progress_pct(50, 50));
        }
        match read_record(&mut stream2, parse_sep, &mut rec)? {
            ReadRecResult::FallbackWindows1252 => return Err(changed_err()),
            ReadRecResult::Eof => break,
            ReadRecResult::Record => {
                if skip_empty_lines && is_empty_record(&rec) {
                    pass2_empty_lines += 1;
                    continue;
                }
                if loaded >= data_rows {
                    return Err(changed_err());
                }
                let n = rec.len();
                if n < expected_width {
                    pass2_short_rows += 1;
                } else if n > expected_width {
                    if !opts.keep_going {
                        return Err(changed_err());
                    }
                    pass2_long_rows += 1;
                }
                let take = n.min(expected_width);
                for (i, b) in builders.iter_mut().enumerate().take(take) {
                    let (raw, quoted) = rec.field(i);
                    b.push(raw, quoted, decimal, &empty_arc, rec.start_line)?;
                }
                for b in &mut builders[take..expected_width] {
                    b.push_null(&empty_arc, false);
                }
                loaded += 1;
            }
        }
    }
    if loaded != data_rows
        || pass2_empty_lines != empty_lines
        || pass2_short_rows != short_rows
        || pass2_long_rows != long_rows
    {
        return Err(changed_err());
    }
    if let Some(c) = ctx {
        c.progress(100);
    }

    let columns: Vec<Column> = builders.into_iter().map(ColBuilder::finish).collect();
    let mut column_types = IndexMap::with_capacity(names.len());
    for (name, col) in names.iter().zip(&columns) {
        column_types.insert(name.clone(), col.dtype());
    }
    let frame = Frame::new(names, columns)?;
    let info = CsvInfo {
        encoding,
        bom: has_bom,
        separator,
        sep_directive,
        has_header,
        decimal,
        rows: frame.height(),
        columns: frame.width(),
        column_types,
        utc_columns,
        short_rows,
        long_rows,
        empty_lines,
        skipped_lines: opts.skip_lines,
        notes,
        warnings,
    };
    Ok(ReadAttempt::Done(frame, Box::new(info)))
}

// --- reader kernel ----------------------------------------------------------

/// `CsvReader`: streams a CSV/TSV file into a DataFrame with detected metadata.
#[derive(Default)]
pub struct CsvReader;

impl CsvReader {
    fn read(inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, String> {
        let source = text(inputs, "path").trim().to_string();
        if source.is_empty() {
            ctx.display("status", Value::str("Pick a CSV file."));
            return Ok(KernelOutput::Map(
                [("table".to_string(), Value::None), ("info".to_string(), Value::None)].into_iter().collect(),
            ));
        }
        let skip_lines = match inputs.get("skip_lines") {
            None | Some(Value::None) => 0usize,
            Some(Value::Int(i)) if *i >= 0 => *i as usize,
            Some(Value::Float(f)) if *f >= 0.0 && f.fract() == 0.0 => *f as usize,
            Some(other) => {
                return Err(format!("skip_lines must be a non-negative integer, got {}.", py::str(other)));
            }
        };
        let opts = ReadOptions {
            encoding: CsvEncoding::parse_read(&text(inputs, "encoding"))?,
            separator: Separator::parse_read(&text(inputs, "separator"))?,
            has_header: HeaderMode::parse(&text(inputs, "has_header"))?,
            decimal: DecimalSign::parse_read(&text(inputs, "decimal"))?,
            skip_lines,
            all_text: inputs.get("all_text").is_some_and(py::truthy),
            keep_going: inputs.get("keep_going").is_some_and(py::truthy),
        };
        let path = expand_user(&source);
        let (frame, info) = read_csv(&path, &opts, Some(ctx))?;
        ctx.display("status", Value::str(info.status_text(&file_name(&path))));
        out([("table", frame.into_value()), ("info", info.to_value())]).map_err(|e| e.message)
    }
}

impl Kernel for CsvReader {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        Self::read(inputs, ctx).map_err(|why| failed(ctx, why))
    }
}

// --- writing ----------------------------------------------------------------

fn write_encoded(
    writer: &mut impl Write,
    text: &str,
    encoding: WriteEncoding,
    line_no: usize,
) -> Result<(), String> {
    match encoding {
        WriteEncoding::Utf8 | WriteEncoding::Utf8Bom => {
            writer.write_all(text.as_bytes()).map_err(|e| format!("Write error on line {line_no}: {e}"))
        }
        WriteEncoding::Utf16Le => {
            let mut buf = Vec::with_capacity(text.len() * 2);
            for unit in text.encode_utf16() {
                buf.extend_from_slice(&unit.to_le_bytes());
            }
            writer.write_all(&buf).map_err(|e| format!("Write error on line {line_no}: {e}"))
        }
        WriteEncoding::Windows1252 => {
            let (cow, _, had_errors) = WINDOWS_1252.encode(text);
            if had_errors {
                for ch in text.chars() {
                    let mut single = [0u8; 4];
                    let s = ch.encode_utf8(&mut single);
                    let (_, _, bad) = WINDOWS_1252.encode(s);
                    if bad {
                        return Err(format!(
                            "Character '{ch}' (U+{:04X}) on line {line_no} cannot be written in Windows-1252.",
                            ch as u32
                        ));
                    }
                }
                return Err(format!("Text on line {line_no} cannot be written in Windows-1252."));
            }
            writer.write_all(&cow).map_err(|e| format!("Write error on line {line_no}: {e}"))
        }
    }
}

fn push_csv_field(out: &mut String, text: &str, sep: u8, quoting: Quoting, force_quote: bool) {
    let sep_ch = sep as char;
    let needs_quote = force_quote
        || quoting == Quoting::Always
        || text.contains(sep_ch)
        || text.contains('"')
        || text.contains('\n')
        || text.contains('\r');
    if !needs_quote {
        out.push_str(text);
        return;
    }
    out.push('"');
    for ch in text.chars() {
        if ch == '"' {
            out.push_str("\"\"");
        } else {
            out.push(ch);
        }
    }
    out.push('"');
}

fn format_float(f: f64, decimal: DecimalSign) -> String {
    let s = py::float_repr(f);
    if decimal == DecimalSign::Comma { s.replace('.', ",") } else { s }
}

/// Write *df* to *path* atomically via a temporary file beside it.
pub fn write_csv(
    df: &Frame,
    path: &Path,
    opts: &WriteOptions,
    mut ctx: Option<&mut Context>,
) -> Result<(), String> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    if !parent.exists() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Could not create folder: {e}"))?;
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "csv".into());
    let seq = PARTIAL_SEQ.fetch_add(1, Ordering::Relaxed);
    let partial = parent.join(format!(".{stem}.{}.{seq}.partial.csv", std::process::id()));
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&partial)
        .map_err(|e| format!("Could not create temporary file: {e}"))?;

    let result = (|| -> Result<(), String> {
        let mut w = BufWriter::with_capacity(CHUNK_SIZE, file);
        match opts.encoding {
            WriteEncoding::Utf8Bom => w.write_all(&[0xEF, 0xBB, 0xBF]).map_err(|e| e.to_string())?,
            WriteEncoding::Utf16Le => w.write_all(&[0xFF, 0xFE]).map_err(|e| e.to_string())?,
            WriteEncoding::Utf8 | WriteEncoding::Windows1252 => {}
        }

        let sep = opts.separator.byte();
        let eol = opts.line_ending.as_str();
        let mut line_buf = String::with_capacity(256);
        let mut line_no = 1usize;

        if opts.has_header && df.width() > 0 {
            line_buf.clear();
            for (c, name) in df.names().iter().enumerate() {
                if c > 0 {
                    line_buf.push(sep as char);
                }
                push_csv_field(&mut line_buf, name, sep, opts.quoting, name.is_empty());
            }
            line_buf.push_str(eol);
            write_encoded(&mut w, &line_buf, opts.encoding, line_no)?;
            line_no += 1;
        }

        let h = df.height();
        let cols = df.columns();
        for r in 0..h {
            if r.is_multiple_of(WRITER_PROGRESS_ROWS)
                && let Some(c) = ctx.as_deref_mut()
            {
                if c.is_cancelled() {
                    return Err("Cancelled.".into());
                }
                if h > 0 {
                    c.progress(((r as f64 / h as f64) * 100.0) as i32);
                }
            }
            line_buf.clear();
            for (c, col) in cols.iter().enumerate() {
                if c > 0 {
                    line_buf.push(sep as char);
                }
                match col {
                    Column::Int(v) => {
                        if let Some(i) = v[r] {
                            push_csv_field(&mut line_buf, &i.to_string(), sep, opts.quoting, false);
                        }
                    }
                    Column::Float(v) => {
                        if let Some(f) = v[r] {
                            let s = format_float(f, opts.decimal);
                            push_csv_field(&mut line_buf, &s, sep, opts.quoting, false);
                        }
                    }
                    Column::Bool(v) => {
                        if let Some(b) = v[r] {
                            let s = if b { "true" } else { "false" };
                            push_csv_field(&mut line_buf, s, sep, opts.quoting, false);
                        }
                    }
                    Column::Date(v) => {
                        if let Some(d) = v[r] {
                            let s = date_text(d);
                            push_csv_field(&mut line_buf, &s, sep, opts.quoting, false);
                        }
                    }
                    Column::Datetime(v) => {
                        if let Some(ms) = v[r] {
                            let s = datetime_text(ms);
                            push_csv_field(&mut line_buf, &s, sep, opts.quoting, false);
                        }
                    }
                    Column::Str(v) => {
                        if let Some(s) = &v[r] {
                            push_csv_field(&mut line_buf, s, sep, opts.quoting, s.is_empty());
                        }
                    }
                }
            }
            line_buf.push_str(eol);
            write_encoded(&mut w, &line_buf, opts.encoding, line_no)?;
            line_no += 1;
        }

        w.flush().map_err(|e| format!("Could not finish writing {}: {e}", file_name(path)))?;
        let inner =
            w.into_inner().map_err(|e| format!("Could not finish writing {}: {e}", file_name(path)))?;
        inner.sync_all().map_err(|e| format!("Could not sync {}: {e}", file_name(path)))?;
        drop(inner);
        std::fs::rename(&partial, path)
            .map_err(|e| format!("Could not move temporary file into {}: {e}", path.to_string_lossy()))?;
        if let Some(c) = ctx {
            c.progress(100);
        }
        Ok(())
    })();

    if result.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    result
}

// --- writer kernel ----------------------------------------------------------

/// `CsvWriter`: saves a DataFrame as a CSV file on Save.
#[derive(Default)]
pub struct CsvWriter;

impl CsvWriter {
    fn write(inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, String> {
        let table = inputs.get("table").unwrap_or(&Value::None);
        if matches!(table, Value::None) {
            return Err("Nothing to save: wire a DataFrame into table.".into());
        }
        let Some(df) = as_frame(table) else {
            return Err(format!("table is a {}, not a DataFrame.", py::type_name(table)));
        };
        let target = text(inputs, "target").trim().to_string();
        if target.is_empty() {
            return Err("Pick where to save the CSV file.".into());
        }
        let path = expand_user(&target);
        let has_header = match inputs.get("has_header") {
            None | Some(Value::None) => true,
            Some(v) => py::truthy(v),
        };
        let opts = WriteOptions {
            separator: Separator::parse_write(&text(inputs, "separator"))?,
            encoding: WriteEncoding::parse(&text(inputs, "encoding"))?,
            decimal: DecimalSign::parse_write(&text(inputs, "decimal"))?,
            has_header,
            quoting: Quoting::parse(&text(inputs, "quoting"))?,
            line_ending: LineEnding::parse(&text(inputs, "line_ending"))?,
        };
        write_csv(&df, &path, &opts, Some(ctx))?;
        ctx.display(
            "status",
            Value::str(format!(
                "Saved {} rows × {} columns to {} ({}, {}).",
                grouped(df.height()),
                df.width(),
                file_name(&path),
                opts.encoding.name(),
                opts.separator.name(),
            )),
        );
        out([("path", Value::str(path.to_string_lossy()))]).map_err(|e| e.message)
    }
}

impl Kernel for CsvWriter {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        Self::write(inputs, ctx).map_err(|why| failed(ctx, why))
    }

    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(SaveOn))
    }
}

struct SaveOn;
impl Hooks for SaveOn {
    fn on_action(&self, name: &str, ui: &mut Ui) -> Result<(), KernelError> {
        if name == "btn_save" || name == "save" {
            ui.execute();
        }
        Ok(())
    }
}

pub(crate) fn entries() -> Vec<weave_core::kernels::Entry> {
    vec![entry::<CsvReader>("CsvReader"), entry::<CsvWriter>("CsvWriter")]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pass2_parse_failure_reports_file_changed() {
        let empty: Arc<str> = Arc::from("");
        let mut b = ColBuilder::with_capacity(FinalColType::Int, 1);
        let err = b.push("not_an_int", false, DecimalSign::Point, &empty, 4).unwrap_err();
        assert_eq!(err, "The file changed while it was being read (line 4).");

        let mut bf = ColBuilder::with_capacity(FinalColType::Float, 1);
        let err = bf.push("9007199254740993", false, DecimalSign::Point, &empty, 7).unwrap_err();
        assert_eq!(err, "The file changed while it was being read (line 7).");

        let mut bd = ColBuilder::with_capacity(FinalColType::Date, 1);
        let err = bd.push("2024-02-30", false, DecimalSign::Point, &empty, 9).unwrap_err();
        assert_eq!(err, "The file changed while it was being read (line 9).");
    }

    #[test]
    fn sample_parser_reuses_read_record_with_unquoted_quotes() {
        let sample = b"desc,qty\n5\" pipe,10\nSize 10\" x 4\",20\n";
        let rows = read_sample_records(sample, b',', SAMPLE_MAX_ROWS, false).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1][0].0, "5\" pipe");
        assert_eq!(rows[2][0].0, "Size 10\" x 4\"");
        assert_eq!(detect_separator(sample, false), Some(Separator::Comma));
    }
}
