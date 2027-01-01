// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Files a person attaches to a prompt: pictures and small text files, read
//! and checked here, and sent to the plugin in `blob.put` pieces.

use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::sync::Arc;

use gpui_kit::SharedString;
use gpui_kit::gpui::{Image, ImageFormat};
use lace_widgets::agent::{Attachment, Picture, Submission, format_bytes, read_picture};
use weave_contracts::agent_ui::{
    self, BlobHash, BlobPut, BlobRef, BlobStored, Content, INLINE_LIMIT, MAX_PICTURE_BYTES, PromptSubmit,
};

use crate::client::ClientError;
use crate::state;

/// The largest text file a prompt takes, in bytes.
pub const MAX_TEXT_BYTES: usize = 256 * 1024;
/// How many files one prompt takes.
pub const MAX_FILES: usize = 10;

/// A file on its way into a prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub name: String,
    pub mime: &'static str,
    pub bytes: Arc<Vec<u8>>,
    /// `640 × 480 · 47 KiB`, or a text file's size.
    pub detail: String,
}

impl Offer {
    /// *bytes* called *name*, if a prompt takes them.
    pub fn new(name: impl Into<String>, bytes: Vec<u8>) -> Result<Offer, String> {
        let name = name.into();
        let size = bytes.len() as u64;
        if let Some(info) = read_picture(&bytes) {
            if size > MAX_PICTURE_BYTES {
                return Err(format!(
                    "{name} is {}. A picture may have {} at most.",
                    format_bytes(size),
                    format_bytes(MAX_PICTURE_BYTES)
                ));
            }
            let picture = Picture {
                key: "".into(),
                name: "".into(),
                mime: info.mime.into(),
                size,
                width: info.width,
                height: info.height,
            };
            return Ok(Offer { name, mime: info.mime, bytes: Arc::new(bytes), detail: picture.detail() });
        }
        if std::str::from_utf8(&bytes).is_err() || bytes.contains(&0) {
            return Err(format!("{name} is neither a picture (PNG, JPEG, GIF, WebP, SVG) nor text."));
        }
        if bytes.is_empty() {
            return Err(format!("{name} is empty."));
        }
        if bytes.len() > MAX_TEXT_BYTES {
            return Err(format!(
                "{name} is {}. A text file may have {} at most.",
                format_bytes(size),
                format_bytes(MAX_TEXT_BYTES as u64)
            ));
        }
        Ok(Offer { name, mime: "text/plain", bytes: Arc::new(bytes), detail: format_bytes(size) })
    }

    /// The file at *path*.
    pub fn read(path: &Path) -> Result<Offer, String> {
        let name = path.file_name().map_or_else(|| "file".into(), |n| n.to_string_lossy().into_owned());
        let about = std::fs::metadata(path).map_err(|e| format!("{name}: {e}"))?;
        if !about.is_file() {
            return Err(format!("{name} is a folder. Attach the files in it."));
        }
        // Before reading: what no prompt takes is not loaded either.
        if about.len() > MAX_PICTURE_BYTES {
            return Err(format!(
                "{name} is {}. A file may have {} at most.",
                format_bytes(about.len()),
                format_bytes(MAX_PICTURE_BYTES)
            ));
        }
        Offer::new(name, std::fs::read(path).map_err(|e| format!("{path:?}: {e}"))?)
    }

    /// A pasted picture. A bitmap, as a screen print is, becomes a PNG.
    pub fn pasted(image: &Image) -> Result<Offer, String> {
        let kind = match image.format {
            ImageFormat::Bmp => image::ImageFormat::Bmp,
            ImageFormat::Tiff => image::ImageFormat::Tiff,
            _ => return Offer::new(pasted_name(&image.bytes), image.bytes.clone()),
        };
        let damaged = |e: image::ImageError| format!("The pasted picture cannot be read: {e}");
        let picture = image::load_from_memory_with_format(&image.bytes, kind).map_err(damaged)?;
        let mut png = std::io::Cursor::new(Vec::new());
        picture.to_rgba8().write_to(&mut png, image::ImageFormat::Png).map_err(damaged)?;
        Offer::new("Pasted picture.png", png.into_inner())
    }

    fn is_picture(&self) -> bool {
        self.mime.starts_with("image/")
    }

    /// The chip that stands for it, under the key *id*.
    pub fn chip(&self, id: String) -> Attachment {
        let chip = Attachment::new(id, self.name.clone()).detail(self.detail.clone());
        let format = match self.mime {
            "image/png" => ImageFormat::Png,
            "image/jpeg" => ImageFormat::Jpeg,
            "image/gif" => ImageFormat::Gif,
            "image/webp" => ImageFormat::Webp,
            _ => return chip,
        };
        chip.thumbnail(Arc::new(Image::from_bytes(format, self.bytes.to_vec())))
    }

    /// Its content, if it is small enough to go along with the prompt itself.
    pub fn inline(&self) -> Option<Content> {
        if self.is_picture() || self.bytes.len() > INLINE_LIMIT {
            return None;
        }
        std::str::from_utf8(&self.bytes).ok().map(Content::inline)
    }

    /// Its content once the plugin holds it as *blob*.
    pub fn stored(&self, blob: BlobHash) -> Content {
        Content::Blob(BlobRef {
            preview: String::new(),
            size: self.bytes.len() as u64,
            mime: self.mime.to_string(),
            blob,
        })
    }
}

/// The files of the prompt being written, by the id of the chip that stands
/// for each.
#[derive(Default)]
pub struct Chips {
    files: BTreeMap<SharedString, Offer>,
    last: u64,
}

impl Chips {
    /// Keep *offer*; the chip that stands for it.
    fn add(&mut self, offer: Offer) -> Attachment {
        self.last += 1;
        let id = format!("file-{}", self.last);
        let chip = offer.chip(id.clone());
        self.files.insert(id.into(), offer);
        chip
    }

    /// Keep what was read, beside the *held* files the prompt has already: the
    /// new chips, and why a file is not among them.
    pub fn take(
        &mut self,
        read: Vec<Result<Offer, String>>,
        held: usize,
    ) -> (Vec<Attachment>, Option<String>) {
        let (mut chips, mut why) = (Vec::new(), None);
        for offer in read {
            match offer {
                Ok(_) if held + chips.len() >= MAX_FILES => {
                    why = Some(format!("A prompt takes {MAX_FILES} files at most."));
                }
                Ok(offer) => chips.push(self.add(offer)),
                Err(reason) => why = Some(reason),
            }
        }
        (chips, why)
    }

    /// The chip *id* is gone, and its file with it.
    pub fn remove(&mut self, id: &SharedString) {
        self.files.remove(id);
    }

    /// The prompt *submission* for node *uid* with the files of its chips.
    pub fn upload(&self, uid: &str, submission: &Submission) -> Upload {
        let mut prompt = state::prompt_for(uid, submission);
        // The chips with a file carry it; the others are what the host put there.
        let plain = submission.attachments.iter().zip(prompt.attachments.drain(..));
        let parts = plain
            .map(|(chip, plain)| match self.files.get(&chip.id) {
                None => Part::Ready(plain),
                Some(file) => match file.inline() {
                    Some(content) => Part::Ready(agent_ui::Attachment { name: file.name.clone(), content }),
                    None => Part::Waiting { id: format!("{uid}-{}", chip.id), file: file.clone() },
                },
            })
            .collect();
        Upload { prompt, parts, offset: 0 }
    }
}

/// One attachment of a prompt on its way.
enum Part {
    /// It goes along with the prompt.
    Ready(agent_ui::Attachment),
    /// Its bytes go first, as the upload *id*.
    Waiting { id: String, file: Offer },
}

/// A prompt whose files are sent before it, in order.
pub struct Upload {
    prompt: PromptSubmit,
    parts: VecDeque<Part>,
    /// How much of the first waiting file the plugin has.
    offset: u64,
}

impl Upload {
    /// The next piece to send and the name of its file; `None` once every file
    /// is with the plugin.
    pub fn next_piece(&mut self) -> Option<(String, BlobPut)> {
        loop {
            match self.parts.pop_front()? {
                Part::Ready(attachment) => self.prompt.attachments.push(attachment),
                Part::Waiting { id, file } => {
                    let piece = BlobPut::piece(&id, file.mime, &file.bytes, self.offset);
                    let name = file.name.clone();
                    self.parts.push_front(Part::Waiting { id, file });
                    return Some((name, piece));
                }
            }
        }
    }

    /// The plugin's answer to the last piece, or why it cannot go on.
    pub fn arrived(&mut self, stored: BlobStored) -> Result<(), String> {
        match stored {
            BlobStored { blob: Some(blob), .. } => {
                self.offset = 0;
                if let Some(Part::Waiting { file, .. }) = self.parts.pop_front() {
                    let content = file.stored(blob);
                    self.prompt.attachments.push(agent_ui::Attachment { name: file.name, content });
                }
                Ok(())
            }
            BlobStored { received, .. } if received > self.offset => {
                self.offset = received;
                Ok(())
            }
            _ => Err("The file did not arrive.".into()),
        }
    }

    /// The prompt, with the files that arrived.
    pub fn prompt(self) -> PromptSubmit {
        self.prompt
    }
}

/// What the plugin stored, or what to tell the person.
pub fn taken(stored: Result<BlobStored, ClientError>) -> Result<BlobStored, String> {
    stored.map_err(|e| match e {
        ClientError::Rpc { code: -32601, .. } => "This agent's plugin takes no files.".into(),
        e => e.to_string(),
    })
}

fn pasted_name(bytes: &[u8]) -> String {
    format!("Pasted picture.{}", read_picture(bytes).map_or("png", |info| ending(info.mime)))
}

/// The usual file ending of *mime*.
fn ending(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        _ => "png",
    }
}

/// The file name to offer when *picture* is saved: its own without what a file
/// name cannot have, with the ending of what it really is.
pub fn save_name(picture: &Picture) -> String {
    let own = picture.name.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = own
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        .collect();
    let clean = clean.trim().trim_end_matches('.');
    let ending = ending(&picture.mime);
    let known =
        |e: &str| e.eq_ignore_ascii_case(ending) || (ending == "jpg" && e.eq_ignore_ascii_case("jpeg"));
    match clean.rsplit_once('.') {
        Some((stem, e)) if !stem.is_empty() && known(e) => clean.to_string(),
        _ if clean.is_empty() => format!("picture.{ending}"),
        _ => format!("{clean}.{ending}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_takes_pictures_and_text_and_says_why_not_the_rest() {
        let svg = Offer::new("a.svg", b"<svg width='4' height='3'/>".to_vec()).unwrap();
        assert_eq!((svg.mime, svg.detail.as_str()), ("image/svg+xml", "4 × 3 · 27 B"));
        assert_eq!(svg.inline(), None, "a picture is sent as one");
        let text = Offer::new("a.txt", "Grüße".into()).unwrap();
        assert_eq!(text.inline(), Some(Content::inline("Grüße")));
        assert_eq!(Offer::new("b.txt", vec![b'a'; INLINE_LIMIT + 1]).unwrap().inline(), None);
        for (bytes, why) in [
            (vec![0xff, 0xfe], "neither a picture"),
            (b"a\0b".to_vec(), "neither a picture"),
            (Vec::new(), "is empty"),
            (vec![b'a'; MAX_TEXT_BYTES + 1], "at most"),
        ] {
            let said = Offer::new("x", bytes).unwrap_err();
            assert!(said.contains(why), "{said}");
        }
        assert!(Offer::read(&std::env::temp_dir()).unwrap_err().contains("folder"));
    }

    #[test]
    fn a_pasted_bitmap_becomes_a_png() {
        let mut bmp = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(3, 2).write_to(&mut bmp, image::ImageFormat::Bmp).unwrap();
        let offer = Offer::pasted(&Image::from_bytes(ImageFormat::Bmp, bmp.into_inner())).unwrap();
        assert_eq!((offer.mime, offer.name.as_str()), ("image/png", "Pasted picture.png"));
        assert!(offer.detail.starts_with("3 × 2"));
        assert!(Offer::pasted(&Image::from_bytes(ImageFormat::Bmp, vec![1, 2])).is_err());
    }

    #[test]
    fn a_saved_picture_gets_a_name_a_file_can_have() {
        let name = |name: &str, mime: &str| {
            save_name(&Picture {
                key: "".into(),
                name: name.to_string().into(),
                mime: mime.to_string().into(),
                size: 0,
                width: 0,
                height: 0,
            })
        };
        assert_eq!(name("plot.png", "image/png"), "plot.png");
        assert_eq!(name("photo.JPEG", "image/jpeg"), "photo.JPEG");
        assert_eq!(name("run.exe", "image/png"), "run.exe.png");
        assert_eq!(name("../a/b: c?.svg", "image/svg+xml"), "b c.svg");
        assert_eq!(name("", "image/webp"), "picture.webp");
    }
}
