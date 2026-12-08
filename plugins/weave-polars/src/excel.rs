// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The Excel Reader and Excel Writer (V6 `weave.plugins.polars.nodes.excel`
//! and `functions/excel_io.py`).
//!
//! **Reading** is calamine, the library under V6's fastexcel engine, with
//! what fastexcel and polars' `read_excel` make of a sheet ported on top:
//! the first row as the header (`__UNNAMED__{i}` for an empty name,
//! `name_1` for a repeated one; `column_{i}` without a header), one type
//! per column from its cells (numbers, booleans, text, datetimes; a mix
//! reads as text), unnamed columns with no data and rows with no cells
//! dropped, whole-number floats read as Int64 and midnight datetimes as
//! Date.
//!
//! **Writing** is rust_xlsxwriter, the library V6's default writer
//! (rustpy-xlsxwriter) binds: the header row, then the cells, a datetime
//! as an Excel date with its format. Every writer choice V6 offers writes
//! through it, so the status names rust_xlsxwriter. The file is written
//! next to the target and moved into place, so a failed save leaves an
//! old file whole.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use calamine::{open_workbook_auto, Data, Range, Reader};
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput, Ui};
use weave_core::value::{Value, ValueMap};
use weave_stdlib::py;

use crate::frame::{days_from_civil, Column, Frame};
use crate::{as_frame, entry, out};

pub const WRITERS: [&str; 3] = ["auto", "rustpy-xlsxwriter", "xlsxwriter"];
pub const WRITTEN_WITH: &str = "rust_xlsxwriter";
const READ_SUFFIXES: [&str; 5] = [".ods", ".xls", ".xlsb", ".xlsm", ".xlsx"];
const SHEET_MAX: usize = 31;
const SHEET_BAD: &str = "[]:*?/\\";

/// `"" if value is None else str(value).strip()`.
fn text(inputs: &ValueMap, key: &str) -> String {
    match inputs.get(key) {
        None | Some(Value::None) => String::new(),
        Some(v) => py::str(v).trim().to_string(),
    }
}

/// `Path(source).expanduser()`.
pub fn expand_user(source: &str) -> PathBuf {
    let rest = source.strip_prefix('~').filter(|r| r.is_empty() || r.starts_with(['/', '\\']));
    match (rest, std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest.trim_start_matches(['/', '\\'])),
        _ => PathBuf::from(source),
    }
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// `f"{n:,}"`.
pub fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Shows `Failed: <why>` in Info and fails the node, as V6 does.
fn failed(ctx: &mut Context, why: String) -> KernelError {
    ctx.display("status", Value::str(format!("Failed: {why}")));
    KernelError::new(why)
}

// --- reading ----------------------------------------------------------------

/// The workbook's sheet names, in order.
pub fn sheet_names(path: &Path) -> Result<Vec<String>, String> {
    let book = open_workbook_auto(path).map_err(|e| e.to_string())?;
    Ok(book.sheet_names())
}

/// One sheet of a workbook as a frame; the first when *sheet* is empty.
pub fn read_excel(path: &Path, sheet: &str, has_header: bool) -> Result<Frame, String> {
    let suffix =
        path.extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase())).unwrap_or_default();
    if !READ_SUFFIXES.contains(&suffix.as_str()) {
        return Err(format!("{}: expected {}.", file_name(path), READ_SUFFIXES.join(", ")));
    }
    let mut book = open_workbook_auto(path).map_err(|e| e.to_string())?;
    let name = if sheet.is_empty() {
        book.sheet_names().into_iter().next().ok_or_else(|| "the workbook has no sheets".to_string())?
    } else {
        sheet.to_string()
    };
    let range = book.worksheet_range(&name).map_err(|e| e.to_string())?;
    frame_of(&range, has_header)
}

/// A cell's kind, for a column's type.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Int,
    Float,
    Bool,
    Str,
    Datetime,
    Other,
}

fn kind(d: &Data) -> Option<Kind> {
    Some(match d {
        Data::Empty | Data::Error(_) => return None,
        Data::Int(_) => Kind::Int,
        Data::Float(_) => Kind::Float,
        Data::Bool(_) => Kind::Bool,
        Data::String(_) | Data::DateTimeIso(_) | Data::DurationIso(_) => Kind::Str,
        Data::DateTime(t) if t.is_datetime() => Kind::Datetime,
        Data::DateTime(_) => Kind::Other,
    })
}

/// Milliseconds since 1970 of a datetime cell.
fn datetime_ms(d: &Data) -> Option<i64> {
    match d {
        Data::DateTime(t) => {
            let (y, mo, day, h, mi, s, ms) = t.to_ymd_hms_milli();
            let days = days_from_civil(i64::from(y), u32::from(mo), u32::from(day));
            Some(
                days * 86_400_000
                    + ((i64::from(h) * 60 + i64::from(mi)) * 60 + i64::from(s)) * 1000
                    + i64::from(ms),
            )
        }
        _ => None,
    }
}

/// A cell as text when its column is text (fastexcel's coercion: `1` for
/// a whole float, `true` for a boolean).
fn cell_text(d: &Data) -> Option<String> {
    Some(match d {
        Data::Empty | Data::Error(_) => return None,
        Data::Int(i) => i.to_string(),
        Data::Float(f) => f.to_string(),
        Data::Bool(b) => b.to_string(),
        Data::String(s) | Data::DateTimeIso(s) | Data::DurationIso(s) => s.clone(),
        Data::DateTime(t) if t.is_datetime() => {
            let ms = datetime_ms(d).unwrap_or(0);
            let base = crate::frame::datetime_text(ms - ms.rem_euclid(1000));
            match ms.rem_euclid(1000) {
                0 => base,
                frac => format!("{base}.{frac:03}"),
            }
        }
        Data::DateTime(t) => t.as_f64().to_string(),
    })
}

/// The column of *cells*, typed by what they hold.
fn column(cells: &[&Data]) -> Column {
    let kinds: HashSet<Kind> = cells.iter().filter_map(|d| kind(d)).collect();
    let only = |k: Kind| kinds.len() == 1 && kinds.contains(&k);
    let numbers = !kinds.is_empty() && kinds.iter().all(|k| matches!(k, Kind::Int | Kind::Float));
    if only(Kind::Int) {
        Column::Int(cells.iter().map(|d| if let Data::Int(i) = d { Some(*i) } else { None }).collect())
    } else if numbers {
        Column::Float(
            cells
                .iter()
                .map(|d| match d {
                    Data::Int(i) => Some(*i as f64),
                    Data::Float(f) => Some(*f),
                    _ => None,
                })
                .collect(),
        )
    } else if only(Kind::Bool) {
        Column::Bool(cells.iter().map(|d| if let Data::Bool(b) = d { Some(*b) } else { None }).collect())
    } else if only(Kind::Datetime) {
        Column::Datetime(cells.iter().map(|d| datetime_ms(d)).collect())
    } else {
        Column::Str(cells.iter().map(|d| cell_text(d).map(Arc::from)).collect())
    }
}

/// The header names, as fastexcel gives them.
fn header(range: &Range<Data>, width: usize, has_header: bool) -> Vec<String> {
    if !has_header {
        return (1..=width).map(|i| format!("column_{i}")).collect();
    }
    let mut used = HashSet::new();
    (0..width)
        .map(|c| {
            let given = range.get((0, c)).and_then(cell_text).filter(|s| !s.is_empty());
            let base = given.unwrap_or_else(|| format!("__UNNAMED__{c}"));
            let mut name = base.clone();
            let mut k = 1;
            while used.contains(&name) {
                name = format!("{base}_{k}");
                k += 1;
            }
            used.insert(name.clone());
            name
        })
        .collect()
}

fn unnamed(name: &str) -> bool {
    name.is_empty()
        || ["__UNNAMED__", "_duplicated_"].iter().any(|p| {
            name.strip_prefix(p).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
}

/// Whether a column holds no data (all missing, or all zero when numeric).
fn no_data(c: &Column) -> bool {
    match c {
        Column::Int(v) => v.iter().all(|x| matches!(x, None | Some(0))),
        Column::Float(v) => v.iter().all(|x| matches!(x, None) || *x == Some(0.0)),
        other => (0..other.len()).all(|r| other.is_null(r)),
    }
}

/// A sheet's cells as polars' `read_excel` reads them.
pub fn frame_of(range: &Range<Data>, has_header: bool) -> Result<Frame, String> {
    let (height, width) = range.get_size();
    let names = header(range, width, has_header && height > 0);
    let first = usize::from(has_header && height > 0);
    const EMPTY: Data = Data::Empty;
    let mut kept_names = Vec::new();
    let mut columns = Vec::new();
    for (c, name) in names.into_iter().enumerate() {
        let cells: Vec<&Data> = (first..height).map(|r| range.get((r, c)).unwrap_or(&EMPTY)).collect();
        let col = column(&cells);
        if unnamed(&name) && no_data(&col) {
            continue;
        }
        kept_names.push(name);
        columns.push(col);
    }
    let frame = Frame::new(kept_names, columns)?;
    if frame.height() == 0 && frame.width() == 0 {
        return Err("empty Excel sheet\n\nIf you want to read this as an empty DataFrame, set `raise_if_empty=False`.".into());
    }
    let frame = frame.without_empty_rows();
    let (names, columns) = (frame.names().to_vec(), frame.columns().iter().map(refined).collect());
    Frame::new(names, columns)
}

/// Polars' refinement: a float column of whole numbers is Int64, a
/// datetime column of midnights is Date.
fn refined(c: &Column) -> Column {
    match c {
        Column::Float(v) if v.iter().flatten().all(|x| x.fract() == 0.0 && x.abs() < 9.2e18) => {
            Column::Int(v.iter().map(|x| x.map(|x| x as i64)).collect())
        }
        Column::Datetime(v) if v.iter().flatten().all(|ms| ms.rem_euclid(86_400_000) == 0) => {
            Column::Date(v.iter().map(|ms| ms.map(|ms| ms.div_euclid(86_400_000) as i32)).collect())
        }
        other => other.clone(),
    }
}

/// `PolarsExcelReaderNode`: one sheet of a workbook as a DataFrame.
#[derive(Default)]
pub struct ExcelReader;

impl ExcelReader {
    fn read(inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, String> {
        let source = text(inputs, "path");
        if source.is_empty() {
            ctx.display("status", Value::str("Pick a workbook."));
            return Ok(KernelOutput::Map(
                [("table".to_string(), Value::None), ("sheets".to_string(), Value::None)]
                    .into_iter()
                    .collect(),
            ));
        }
        let path = expand_user(&source);
        if !path.is_file() {
            return Err(format!("No file at {source}."));
        }
        let sheets = sheet_names(&path)?;
        let sheet = text(inputs, "sheet");
        if !sheet.is_empty() && !sheets.contains(&sheet) {
            let has = if sheets.is_empty() { "none".to_string() } else { sheets.join(", ") };
            return Err(format!(
                "{} has no sheet {}; it has {has}.",
                file_name(&path),
                py::repr(&Value::str(&*sheet))
            ));
        }
        let has_header = match inputs.get("has_header") {
            None | Some(Value::None) => true,
            Some(v) => py::truthy(v),
        };
        let df = read_excel(&path, &sheet, has_header)?;
        let shown = if sheet.is_empty() { sheets.first().cloned().unwrap_or_default() } else { sheet };
        ctx.display(
            "status",
            Value::str(format!(
                "{} [{shown}]: {} rows x {} columns. Sheets: {}.",
                file_name(&path),
                grouped(df.height()),
                df.width(),
                sheets.join(", ")
            )),
        );
        let sheets = Value::list(sheets.into_iter().map(Value::str).collect());
        out([("table", df.into_value()), ("sheets", sheets)]).map_err(|e| e.message)
    }
}

impl Kernel for ExcelReader {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        Self::read(inputs, ctx).map_err(|why| failed(ctx, why))
    }
}

// --- writing ----------------------------------------------------------------

/// Why Excel would refuse *name* as a sheet name, or `None`.
pub fn sheet_name_problem(name: &str) -> Option<String> {
    if name.trim().is_empty() {
        return Some("a sheet name cannot be empty".into());
    }
    if name.chars().count() > SHEET_MAX {
        return Some(format!("a sheet name is at most {SHEET_MAX} characters"));
    }
    let mut bad: Vec<char> = name.chars().filter(|c| SHEET_BAD.contains(*c)).collect();
    bad.sort_unstable();
    bad.dedup();
    if !bad.is_empty() {
        return Some(format!(
            "a sheet name cannot contain {}",
            bad.iter().map(char::to_string).collect::<Vec<_>>().join(" ")
        ));
    }
    if name.starts_with('\'') || name.ends_with('\'') {
        return Some("a sheet name cannot start or end with an apostrophe".into());
    }
    None
}

/// The Excel serial of milliseconds since 1970.
fn serial(ms: i64) -> f64 {
    ms as f64 / 86_400_000.0 + 25_569.0
}

/// *df* written to an xlsx at *path* as sheet *sheet*, through a partial
/// file next to it. Returns the library that wrote it.
pub fn write_excel(
    df: &Frame,
    sheet: &str,
    path: &Path,
    writer: &str,
    autofit: bool,
) -> Result<&'static str, String> {
    use rust_xlsxwriter::{Format, Workbook};

    let suffix = path.extension().map(|e| e.to_string_lossy().to_lowercase());
    if suffix.as_deref() != Some("xlsx") {
        return Err(format!("{}: Excel files are written as .xlsx.", file_name(path)));
    }
    if let Some(problem) = sheet_name_problem(sheet) {
        return Err(format!("Sheet {}: {problem}.", py::repr(&Value::str(sheet))));
    }
    if !writer.is_empty() && !WRITERS.contains(&writer) {
        let options = WRITERS.iter().map(|w| format!("'{w}'")).collect::<Vec<_>>().join(", ");
        return Err(format!("Unknown Excel writer {}; one of ({options}).", py::repr(&Value::str(writer))));
    }
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let partial = parent.join(format!(".{stem}.partial.xlsx"));
    let result = (|| -> Result<(), String> {
        let e = |e: rust_xlsxwriter::XlsxError| e.to_string();
        let mut book = Workbook::new();
        let ws = book.add_worksheet();
        ws.set_name(sheet).map_err(e)?;
        let bold = Format::new().set_bold();
        let when = Format::new().set_num_format("yyyy-mm-dd hh:mm:ss");
        let day = Format::new().set_num_format("yyyy-mm-dd");
        for (c, name) in df.names().iter().enumerate() {
            let c = u16::try_from(c).map_err(|_| "more columns than Excel holds".to_string())?;
            ws.write_string_with_format(0, c, name, &bold).map_err(e)?;
        }
        for (c, col) in df.columns().iter().enumerate() {
            let c = c as u16;
            for r in 0..col.len() {
                let row = u32::try_from(r + 1).map_err(|_| "more rows than Excel holds".to_string())?;
                match col {
                    Column::Int(v) => {
                        if let Some(i) = v[r] {
                            ws.write_number(row, c, i as f64).map_err(e)?;
                        }
                    }
                    Column::Float(v) => {
                        if let Some(f) = v[r].filter(|f| f.is_finite()) {
                            ws.write_number(row, c, f).map_err(e)?;
                        }
                    }
                    Column::Bool(v) => {
                        if let Some(b) = v[r] {
                            ws.write_boolean(row, c, b).map_err(e)?;
                        }
                    }
                    Column::Str(v) => {
                        if let Some(s) = &v[r] {
                            ws.write_string(row, c, &**s).map_err(e)?;
                        }
                    }
                    Column::Datetime(v) => {
                        if let Some(ms) = v[r] {
                            ws.write_number_with_format(row, c, serial(ms), &when).map_err(e)?;
                        }
                    }
                    Column::Date(v) => {
                        if let Some(d) = v[r] {
                            ws.write_number_with_format(row, c, serial(i64::from(d) * 86_400_000), &day)
                                .map_err(e)?;
                        }
                    }
                }
            }
        }
        if autofit {
            ws.autofit();
        }
        book.save(&partial).map_err(e)?;
        std::fs::rename(&partial, path).map_err(|e| e.to_string())
    })();
    let _ = std::fs::remove_file(&partial);
    result.map(|()| WRITTEN_WITH)
}

/// `PolarsExcelWriterNode`: a DataFrame saved as an xlsx, on Save.
#[derive(Default)]
pub struct ExcelWriter;

impl ExcelWriter {
    fn write(inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, String> {
        let table = inputs.get("table").unwrap_or(&Value::None);
        if matches!(table, Value::None) {
            return Err("Nothing to save: wire a DataFrame into table.".into());
        }
        let Some(df) = as_frame(table) else {
            return Err(format!("table is a {}, not a DataFrame.", py::type_name(table)));
        };
        let target = text(inputs, "target");
        if target.is_empty() {
            return Err("Pick where to save the workbook.".into());
        }
        let mut path = expand_user(&target);
        if path.extension().is_none() {
            path.set_extension("xlsx");
        }
        let sheet = Some(text(inputs, "sheet")).filter(|s| !s.is_empty()).unwrap_or_else(|| "Sheet1".into());
        let writer = Some(text(inputs, "writer")).filter(|s| !s.is_empty()).unwrap_or_else(|| "auto".into());
        let autofit = inputs.get("autofit").is_some_and(py::truthy);
        let used = write_excel(&df, &sheet, &path, &writer, autofit)?;
        ctx.display(
            "status",
            Value::str(format!(
                "Saved {} rows x {} columns to {} [{sheet}] with {used}.",
                grouped(df.height()),
                df.width(),
                file_name(&path)
            )),
        );
        out([("path", Value::str(path.to_string_lossy().into_owned()))]).map_err(|e| e.message)
    }
}

impl Kernel for ExcelWriter {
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

/// The Save button runs the node (`ui.execute()`).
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
    vec![entry::<ExcelReader>("PolarsExcelReaderNode"), entry::<ExcelWriter>("PolarsExcelWriterNode")]
}
