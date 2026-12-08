// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The text file nodes (`weave.library.text_files`,
//! `advanced_text_files`): load and save text, with the codecs, newline
//! handling and status texts of Python's `Path.read_text`/`write_text`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use weave_core::kernels::Entry;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput, Ui};
use weave_core::value::{Value, ValueMap};

use crate::paths::PyPath;
use crate::{entry, get, get_or, out, py};

/// Why a read failed: a codec's (`UnicodeDecodeError`) or another.
pub(crate) enum ReadError {
    Decode,
    Other(String),
}

/// The codecs the loaders offer, by Python's name for them.
pub(crate) fn decode(bytes: &[u8], encoding: &str) -> Result<String, ReadError> {
    let norm = encoding.to_ascii_lowercase().replace('_', "-");
    let text = match norm.as_str() {
        "utf-8" | "utf8" => String::from_utf8(bytes.to_vec()).map_err(|_| ReadError::Decode)?,
        "latin-1" | "latin1" | "iso-8859-1" => bytes.iter().map(|&b| b as char).collect(),
        "ascii" => {
            if !bytes.is_ascii() {
                return Err(ReadError::Decode);
            }
            bytes.iter().map(|&b| b as char).collect()
        }
        "utf-16" | "utf16" => {
            if bytes.len() % 2 != 0 {
                return Err(ReadError::Decode);
            }
            let (big, body) = match bytes {
                [0xFE, 0xFF, rest @ ..] => (true, rest),
                [0xFF, 0xFE, rest @ ..] => (false, rest),
                _ => (false, bytes),
            };
            let units = body.chunks_exact(2).map(|c| {
                if big {
                    u16::from_be_bytes([c[0], c[1]])
                } else {
                    u16::from_le_bytes([c[0], c[1]])
                }
            });
            char::decode_utf16(units).collect::<Result<String, _>>().map_err(|_| ReadError::Decode)?
        }
        "cp1252" | "windows-1252" => {
            let mut s = String::with_capacity(bytes.len());
            for &b in bytes {
                s.push(cp1252(b).ok_or(ReadError::Decode)?);
            }
            s
        }
        _ => return Err(ReadError::Other(format!("unknown encoding: {encoding}"))),
    };
    Ok(text)
}

/// A cp1252 byte as a character; `None` for the five it leaves undefined.
fn cp1252(b: u8) -> Option<char> {
    const HIGH: [u16; 32] = [
        0x20AC, 0, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0,
        0x017D, 0, 0, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A,
        0x0153, 0, 0x017E, 0x0178,
    ];
    match b {
        0x80..=0x9F => match HIGH[(b - 0x80) as usize] {
            0 => None,
            c => char::from_u32(u32::from(c)),
        },
        _ => Some(b as char),
    }
}

/// Text mode's universal newlines: `\r\n` and `\r` read as `\n`.
fn universal_newlines(text: String) -> String {
    if !text.contains('\r') {
        return text;
    }
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// An OS error as Python words it (`[Errno 13] Permission denied: 'x'`).
pub(crate) fn os_error(e: &std::io::Error, path: &str) -> String {
    use std::io::ErrorKind;
    let (code, text) = match e.kind() {
        ErrorKind::PermissionDenied => (13, "Permission denied".to_string()),
        ErrorKind::NotFound => (2, "No such file or directory".to_string()),
        ErrorKind::AlreadyExists => (17, "File exists".to_string()),
        _ => (e.raw_os_error().unwrap_or(0), e.to_string()),
    };
    format!("[Errno {code}] {text}: {}", py::str_repr(path))
}

/// `path.read_text(encoding)`.
pub(crate) fn read_text(path: &PyPath, encoding: &str) -> Result<String, ReadError> {
    let name = path.to_string();
    let bytes = std::fs::read(&name).map_err(|e| ReadError::Other(os_error(&e, &name)))?;
    decode(&bytes, encoding).map(universal_newlines)
}

/// `path.write_text(text, encoding="utf-8")`, after making its folder.
pub(crate) fn write_text(path: &PyPath, text: &str) -> Result<(), String> {
    let name = path.to_string();
    let parent = path.parent().to_string();
    std::fs::create_dir_all(&parent).map_err(|e| os_error(&e, &parent))?;
    let body = if cfg!(windows) { text.replace('\n', "\r\n") } else { text.to_string() };
    std::fs::write(&name, body).map_err(|e| os_error(&e, &name))
}

/// The first *n* characters of *s* (Python's `s[:n]`).
pub(crate) fn head(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// `f"{n:,}"`.
pub(crate) fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn path_value(p: &PyPath) -> Value {
    Value::str(p.to_string())
}

/// What both loaders do: (status, text, the path out).
fn load(path_value_in: &Value, encoding: &Value, ctx: &Context) -> Option<(String, Value, Value)> {
    let encoding = if py::truthy(encoding) { py::str(encoding) } else { "utf-8".to_string() };
    if !py::truthy(path_value_in) || py::str(path_value_in).trim().is_empty() {
        return Some(("No file selected.".into(), Value::str(""), Value::None));
    }
    let path = PyPath::of(path_value_in);
    if !path.is_file() {
        return Some(("File not found.".into(), Value::str(""), path_value(&path)));
    }
    match read_text(&path, &encoding) {
        Ok(content) => {
            if ctx.is_cancelled() {
                return None;
            }
            let status = format!("Loaded {} chars.", thousands(content.chars().count()));
            Some((status, Value::str(content), path_value(&path)))
        }
        Err(ReadError::Decode) => {
            Some((format!("Decode Error ({encoding}). Try another."), Value::str(""), path_value(&path)))
        }
        Err(ReadError::Other(e)) => {
            Some((format!("Read Error: {}", head(&e, 20)), Value::str(""), path_value(&path)))
        }
    }
}

/// `TextFileLoaderNode`.
#[derive(Default)]
pub struct TextFileLoader;
impl Kernel for TextFileLoader {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let empty = || out([("text", Value::str("")), ("filepath", Value::None)]);
        if ctx.is_cancelled() {
            return empty();
        }
        match load(get(inputs, "internal_path"), get(inputs, "internal_encoding"), ctx) {
            Some((status, text, path)) => {
                ctx.display("status", status);
                out([("text", text), ("filepath", path)])
            }
            None => empty(),
        }
    }
}

/// `AdvancedTextLoaderNode`: the loader with a path input and Reload.
#[derive(Default)]
pub struct AdvancedTextLoader;
impl Kernel for AdvancedTextLoader {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let empty = || out([("text", Value::str("")), ("filepath_out", Value::None)]);
        if ctx.is_cancelled() {
            return empty();
        }
        match load(get(inputs, "filepath"), get(inputs, "internal_encoding"), ctx) {
            Some((status, text, path)) => {
                ctx.display("status", status);
                out([("text", text), ("filepath_out", path)])
            }
            None => empty(),
        }
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(ReloadHooks))
    }
}

struct ReloadHooks;
impl Hooks for ReloadHooks {
    fn on_action(&self, name: &str, ui: &mut Ui) -> Result<(), KernelError> {
        if name == "btn_reload" {
            ui.execute();
        }
        Ok(())
    }
}

/// The Save button's request, set on the main thread and taken by the
/// next run (`intent_to_save`).
#[derive(Default)]
struct Intent(AtomicBool);
impl Intent {
    fn take(&self) -> bool {
        self.0.swap(false, Ordering::SeqCst)
    }
}

struct SaveHooks {
    intent: Arc<Intent>,
    status: &'static str,
}
impl Hooks for SaveHooks {
    fn on_action(&self, name: &str, ui: &mut Ui) -> Result<(), KernelError> {
        if name == "btn_save" {
            self.intent.0.store(true, Ordering::SeqCst);
            ui.display("status", Value::str(self.status));
            ui.execute();
        }
        Ok(())
    }
}

/// `TextFileSaveNode`: writes only when Save is pressed.
#[derive(Default)]
pub struct TextFileSave {
    intent: Arc<Intent>,
}
impl Kernel for TextFileSave {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let none = || out([("saved_path", Value::None)]);
        let intent = self.intent.take();
        if ctx.is_cancelled() || !intent {
            return none();
        }
        let text = py::str(&get_or(inputs, "text", Value::str("")));
        let target = get(inputs, "filepath");
        if !py::truthy(target) {
            ctx.display("status", "Awaiting destination path...");
            return none();
        }
        let path = PyPath::of(target);
        match write_text(&path, &text) {
            Ok(()) if ctx.is_cancelled() => none(),
            Ok(()) => {
                ctx.display("status", format!("Saved {} chars.", thousands(text.chars().count())));
                out([("saved_path", path_value(&path))])
            }
            Err(e) => {
                ctx.display("status", format!("Write Error: {}", head(&e, 20)));
                none()
            }
        }
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(SaveHooks { intent: self.intent.clone(), status: "Saving..." }))
    }
}

/// What `AdvancedTextSaverNode` keeps between runs.
#[derive(Default)]
struct SaverState {
    last_text: String,
    last_path: String,
}

#[derive(Default)]
struct Saver {
    intent: Intent,
    state: Mutex<SaverState>,
    /// Set by a run that wrote; `on_finished` pulses `on_saved` for it.
    just_saved: AtomicBool,
}

struct SaverHooks(Arc<Saver>);
impl Hooks for SaverHooks {
    fn on_action(&self, name: &str, ui: &mut Ui) -> Result<(), KernelError> {
        if name == "btn_save" {
            self.0.intent.0.store(true, Ordering::SeqCst);
            ui.display("status", Value::str("Evaluating..."));
            ui.execute();
        }
        Ok(())
    }
    fn on_finished(&self, ui: &mut Ui) -> Result<(), KernelError> {
        if self.0.just_saved.swap(false, Ordering::SeqCst) {
            ui.pulse("on_saved", Value::Bool(true));
        }
        Ok(())
    }
    fn wants_finished(&self) -> bool {
        true
    }
}

/// `AdvancedTextSaverNode`: saves on Save Now or, with auto-save on, a
/// delay after the last change (a cancellable wait: a change while it
/// waits starts a new run, which waits again). An unchanged save skips
/// the disk.
#[derive(Default)]
pub struct AdvancedTextSaver(Arc<Saver>);
impl Kernel for AdvancedTextSaver {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let s = &*self.0;
        let intent = s.intent.take();
        s.just_saved.store(false, Ordering::SeqCst);
        let prev = s.state.lock().expect("saver state").last_path.clone();
        let unchanged = || {
            let v = if prev.is_empty() { Value::None } else { path_value(&PyPath::new(&prev)) };
            out([("saved_path", v)])
        };
        if ctx.is_cancelled() {
            return unchanged();
        }
        let or_empty = |v: Value| if py::truthy(&v) { py::str(&v) } else { String::new() };
        let text = or_empty(get_or(inputs, "text", Value::str("")));
        let path_str = or_empty(get_or(inputs, "filepath", Value::str("")));
        let auto_save = py::truthy(&get_or(inputs, "auto_save", Value::Bool(true)));
        if path_str.is_empty() {
            if intent {
                ctx.display("status", "Awaiting destination path...");
            }
            return unchanged();
        }
        if !intent {
            if !auto_save {
                ctx.display("status", "Pending manual save...");
                return unchanged();
            }
            let raw = get(inputs, "delay_sec");
            let delay = if py::truthy(raw) { py::float(raw).map_err(KernelError::new)? } else { 2.0 };
            ctx.display("status", format!("Saving in {delay:.1}s..."));
            let deadline =
                Instant::now() + Duration::try_from_secs_f64(delay.max(0.0)).unwrap_or(Duration::MAX / 2);
            while Instant::now() < deadline {
                if ctx.is_cancelled() {
                    return unchanged();
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        {
            let st = s.state.lock().expect("saver state");
            if text == st.last_text && path_str == st.last_path {
                ctx.display("status", "Up to date.");
                return out([("saved_path", path_value(&PyPath::new(&path_str)))]);
            }
        }
        let path = PyPath::new(&path_str);
        if let Err(e) = write_text(&path, &text) {
            ctx.display("status", format!("Write Error: {}", head(&e, 40)));
            return unchanged();
        }
        let count = text.chars().count();
        *s.state.lock().expect("saver state") = SaverState { last_text: text, last_path: path_str };
        s.just_saved.store(true, Ordering::SeqCst);
        ctx.display("status", format!("Saved {} chars.", thousands(count)));
        out([("saved_path", path_value(&path))])
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(SaverHooks(self.0.clone())))
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    vec![
        entry::<TextFileLoader>("TextFileLoaderNode"),
        entry::<TextFileSave>("TextFileSaveNode"),
        entry::<AdvancedTextLoader>("AdvancedTextLoaderNode"),
        entry::<AdvancedTextSaver>("AdvancedTextSaverNode"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codecs_decode_as_python_does() {
        assert_eq!(decode(b"caf\xc3\xa9", "utf-8").ok(), Some("café".to_string()));
        assert!(matches!(decode(b"caf\xe9", "utf-8"), Err(ReadError::Decode)));
        assert_eq!(decode(b"caf\xe9", "latin-1").ok(), Some("café".to_string()));
        assert_eq!(decode(b"\x80", "cp1252").ok(), Some("€".to_string()));
        assert!(matches!(decode(b"\x81", "cp1252"), Err(ReadError::Decode)));
        assert!(matches!(decode(b"\x80", "ascii"), Err(ReadError::Decode)));
        assert_eq!(decode(b"\xff\xfeh\x00i\x00", "utf-16").ok(), Some("hi".to_string()));
        assert_eq!(decode(b"\xfe\xff\x00h\x00i", "utf-16").ok(), Some("hi".to_string()));
        assert!(matches!(decode(b"x", "nope"), Err(ReadError::Other(e)) if e == "unknown encoding: nope"));
    }

    #[test]
    fn counts_print_as_python_prints_them() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1000), "1,000");
        assert_eq!(thousands(1234567), "1,234,567");
        assert_eq!(format!("{:.1}", 0.25), "0.2"); // as Python's f"{0.25:.1f}"
        assert_eq!(universal_newlines("a\r\nb\rc\n".into()), "a\nb\nc\n");
    }
}
