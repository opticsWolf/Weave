// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The child-process binding's frames and values (`process.md`,
//! weave-node 1.1), for both ends: the SDK's `weave_node::process::serve` and
//! Weave's process provider.
//!
//! A frame is a JSON header and a byte payload. Arrays under
//! [`INLINE_LIMIT`] bytes ride in the payload; larger ones go in a
//! shared-memory file the sender writes once and the receiver maps in
//! place (and unlinks), so a large spectrum is never copied through the
//! pipe.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use serde_json::{json, Value as Json};
use weave_array::{Array, Buffer, DType};

use crate::value::Value;

/// Arrays at least this many bytes go through shared memory.
pub const INLINE_LIMIT: usize = 4096;

/// Where shared-memory files go: `/dev/shm` where it exists (memory, not
/// disk), else the temporary directory.
pub fn shm_dir() -> PathBuf {
    let dev = PathBuf::from("/dev/shm");
    if dev.is_dir() {
        dev
    } else {
        std::env::temp_dir()
    }
}

/// The prefix of every shared-memory file a process with id *pid* makes.
pub fn shm_prefix(pid: u32) -> String {
    format!("weave-node-{pid}-")
}

pub fn write_frame(w: &mut dyn Write, header: &Json, payload: &[u8]) -> io::Result<()> {
    let head = header.to_string();
    w.write_all(&(head.len() as u32).to_le_bytes())?;
    w.write_all(head.as_bytes())?;
    w.write_all(&(payload.len() as u64).to_le_bytes())?;
    w.write_all(payload)?;
    w.flush()
}

/// The next frame, or `None` at the end of the stream.
pub fn read_frame(r: &mut dyn Read) -> io::Result<Option<(Json, Vec<u8>)>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let mut head = vec![0u8; u32::from_le_bytes(len) as usize];
    r.read_exact(&mut head)?;
    let header: Json =
        serde_json::from_slice(&head).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let mut plen = [0u8; 8];
    r.read_exact(&mut plen)?;
    let mut payload = vec![0u8; u64::from_le_bytes(plen) as usize];
    r.read_exact(&mut payload)?;
    Ok(Some((header, payload)))
}

static SHM_COUNT: AtomicU64 = AtomicU64::new(0);

/// Values on their way out: the frame's payload, and the shared-memory
/// files written for it.
#[derive(Default)]
pub struct Outgoing {
    pub payload: Vec<u8>,
    pub files: Vec<PathBuf>,
}

impl Outgoing {
    pub fn new() -> Self {
        Self::default()
    }

    /// A value's header form; array elements go to the payload or a file.
    pub fn value(&mut self, v: &Value) -> Result<Json, String> {
        Ok(match v {
            Value::None => json!({"none": null}),
            Value::Bool(b) => json!({"bool": b}),
            Value::Int(i) => json!({"int": i}),
            Value::Float(f) if f.is_nan() => json!({"float": "nan"}),
            Value::Float(f) if f.is_infinite() => json!({"float": if *f > 0.0 { "inf" } else { "-inf" }}),
            Value::Float(f) => json!({"float": f}),
            Value::Text(s) => json!({"text": s}),
            Value::Json(j) => json!({"json": j.to_string()}),
            Value::Array(a) => {
                if a.null_count() > 0 {
                    return Err("an array with null rows cannot go to a child process".into());
                }
                let bytes = a.bytes();
                let mut desc = json!({"dtype": a.dtype().name(), "shape": a.shape()});
                if bytes.len() < INLINE_LIMIT {
                    desc["offset"] = json!(self.payload.len());
                    desc["len"] = json!(bytes.len());
                    self.payload.extend_from_slice(bytes);
                } else {
                    let path = write_shm(bytes).map_err(|e| format!("shared memory: {e}"))?;
                    desc["shm"] = json!(path.display().to_string());
                    desc["len"] = json!(bytes.len());
                    self.files.push(path);
                }
                json!({"array": desc})
            }
        })
    }

    /// `[[name, value], ...]`.
    pub fn values(&mut self, items: &[(String, Value)]) -> Result<Json, String> {
        let mut out = Vec::with_capacity(items.len());
        for (name, v) in items {
            out.push(json!([name, self.value(v)?]));
        }
        Ok(Json::Array(out))
    }

    /// Remove the files written so far (the frame was never sent, or its
    /// receiver died before mapping them).
    pub fn discard(&mut self) {
        for f in self.files.drain(..) {
            let _ = std::fs::remove_file(f);
        }
    }
}

fn write_shm(bytes: &[u8]) -> io::Result<PathBuf> {
    let n = SHM_COUNT.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let path = shm_dir().join(format!("{}{n}-{nanos}", shm_prefix(std::process::id())));
    let file = OpenOptions::new().read(true).write(true).create_new(true).open(&path)?;
    file.set_len(bytes.len() as u64)?;
    let mut map = unsafe { memmap2::MmapMut::map_mut(&file)? };
    map.copy_from_slice(bytes);
    Ok(path)
}

fn read_shm(path: &str, len: usize) -> Result<Buffer, String> {
    let file = File::open(path).map_err(|e| format!("{path}: {e}"))?;
    let map = unsafe { memmap2::Mmap::map(&file) }.map_err(|e| format!("{path}: {e}"))?;
    // Mapped: the name is no longer needed, and unlinking it now means a
    // crash later cannot leave it behind.
    let _ = std::fs::remove_file(path);
    if map.len() < len {
        return Err(format!("{path} holds {} bytes, not {len}", map.len()));
    }
    let ptr = map.as_ptr();
    Ok(unsafe { Buffer::foreign(ptr, len, Box::new(map)) })
}

/// A value from its header form and the frame's payload. An array in
/// shared memory is mapped, not copied.
pub fn read_value(j: &Json, payload: &[u8]) -> Result<Value, String> {
    let (key, v) = j.as_object().and_then(|o| o.iter().next()).ok_or_else(|| format!("not a value: {j}"))?;
    Ok(match key.as_str() {
        "none" => Value::None,
        "bool" => Value::Bool(v.as_bool().ok_or("bool")?),
        "int" => Value::Int(v.as_i64().ok_or("int")?),
        "float" => Value::Float(match v {
            Json::String(s) if s == "nan" => f64::NAN,
            Json::String(s) if s == "inf" => f64::INFINITY,
            Json::String(s) if s == "-inf" => f64::NEG_INFINITY,
            other => other.as_f64().ok_or("float")?,
        }),
        "text" => Value::Text(v.as_str().ok_or("text")?.to_string()),
        "json" => {
            Value::Json(serde_json::from_str(v.as_str().ok_or("json")?).map_err(|e| format!("json: {e}"))?)
        }
        "array" => {
            let dtype =
                v["dtype"].as_str().and_then(DType::from_name).ok_or_else(|| format!("array dtype: {v}"))?;
            let shape: Vec<usize> =
                serde_json::from_value(v["shape"].clone()).map_err(|e| format!("array shape: {e}"))?;
            let len = v["len"].as_u64().ok_or("array len")? as usize;
            let buffer = match v.get("shm").and_then(Json::as_str) {
                Some(path) => read_shm(path, len)?,
                None => {
                    let at = v["offset"].as_u64().ok_or("array offset")? as usize;
                    let bytes = payload.get(at..at + len).ok_or("an array past the payload's end")?;
                    Buffer::copy_of(bytes)
                }
            };
            Value::Array(Array::new(dtype, shape, Arc::new(buffer), 0).map_err(|e| e.0)?)
        }
        other => return Err(format!("{other:?} is not a value kind")),
    })
}

/// `[[name, value], ...]`.
pub fn read_values(j: &Json, payload: &[u8]) -> Result<Vec<(String, Value)>, String> {
    let items = j.as_array().ok_or("a list of [name, value]")?;
    items
        .iter()
        .map(|pair| {
            let name = pair.get(0).and_then(Json::as_str).ok_or("a [name, value] pair")?;
            Ok((name.to_string(), read_value(pair.get(1).ok_or("a [name, value] pair")?, payload)?))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_round_trip_inline_and_through_shared_memory() {
        let small = Array::vector(vec![1.0f64, 2.0, 3.0]);
        let big = Array::from_vec((0..2000).map(|i| i as f64).collect::<Vec<_>>(), vec![2, 1000]).unwrap();
        let items = vec![
            ("a".to_string(), Value::None),
            ("b".to_string(), Value::Float(f64::NAN)),
            ("c".to_string(), Value::Text("x".into())),
            ("d".to_string(), Value::Array(small.clone())),
            ("e".to_string(), Value::Array(big.clone())),
            ("f".to_string(), Value::Json(json!({"k": [1, 2]}))),
        ];
        let mut out = Outgoing::new();
        let header = out.values(&items).unwrap();
        assert_eq!(out.files.len(), 1, "the big array went to shared memory");
        let mut frame = Vec::new();
        write_frame(&mut frame, &json!({"op": "x", "v": header}), &out.payload).unwrap();
        let (h, payload) = read_frame(&mut frame.as_slice()).unwrap().unwrap();
        let back = read_values(&h["v"], &payload).unwrap();
        assert!(!out.files[0].exists(), "the receiver unlinked it");
        assert!(matches!(back[1].1, Value::Float(f) if f.is_nan()));
        assert_eq!(back[3].1, Value::Array(small));
        assert_eq!(back[4].1, Value::Array(big));
        match &back[4].1 {
            Value::Array(a) => assert!(a.is_borrowed(), "mapped in place"),
            _ => unreachable!(),
        }
        assert_eq!(back[5].1, items[5].1);
        assert!(read_frame(&mut [].as_slice()).unwrap().is_none());
    }
}
