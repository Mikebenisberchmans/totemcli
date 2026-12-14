//! Attachments live only in the line editor and in one worker request.
//! No image bytes, paths or pasteboard contents are written to the journal.
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use rustyline::{Cmd, ConditionalEventHandler, Event, EventContext, Movement, RepeatCount};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_COUNT: usize = 4;
const FAILED: &str = "[No image · use /image PATH]";

pub struct Image {
    pub bytes: Vec<u8>,
    pub format: &'static str,
}

impl Image {
    pub fn url(&self) -> Value {
        let url = format!(
            "data:image/{};base64,{}",
            self.format,
            STANDARD.encode(&self.bytes)
        );
        json!({"type":"image_url","image_url":{"url":url}})
    }
}

// Read only image representations, never strings, file URLs or filenames.
// macOS frequently supplies screenshots as TIFF.
#[cfg(target_os = "macos")]
fn clipboard() -> Result<Vec<u8>> {
    let result = std::process::Command::new("/usr/bin/osascript")
        .args([
            "-l",
            "JavaScript",
            "-e",
            r#"
ObjC.import('AppKit')
const board = $.NSPasteboard.generalPasteboard
let data = board.dataForType($.NSPasteboardTypePNG)
if (!data || !data.js) {
    const tiff = board.dataForType($.NSPasteboardTypeTIFF)
    if (!tiff || !tiff.js) throw Error('No image')
    const bitmap = $.NSBitmapImageRep.imageRepWithData(tiff)
    data = bitmap.representationUsingTypeProperties($.NSBitmapImageFileTypePNG, $({}))
}
if (!data || !data.length || data.length > 8388608) throw Error('Invalid size')
$.NSFileHandle.fileHandleWithStandardOutput.writeData(data)
"#,
        ])
        .output()?;
    ensure!(
        result.status.success(),
        "Copy a PNG or screenshot up to 8 MiB, or use /image PATH."
    );
    Ok(result.stdout)
}

#[cfg(not(target_os = "macos"))]
fn clipboard() -> Result<Vec<u8>> {
    use std::{
        io::Read,
        process::{Command, Stdio},
    };
    let mut cmd = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        let mut cmd = Command::new("wl-paste");
        cmd.args(["--no-newline", "--type", "image/png"]);
        cmd
    } else {
        let mut cmd = Command::new("xclip");
        cmd.args(["-selection", "clipboard", "-t", "image/png", "-o"]);
        cmd
    };
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("Install wl-paste or xclip, or use /image PATH.")?;
    let mut bytes = Vec::new();
    let result = child
        .stdout
        .take()
        .unwrap()
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes);
    if result.is_err() || bytes.len() > MAX_BYTES {
        let _ = child.kill();
    }
    let status = child.wait()?;
    result?;
    ensure!(
        status.success(),
        "Copy a PNG up to 8 MiB, or use /image PATH."
    );
    Ok(bytes)
}

#[derive(Clone, Default)]
pub struct Draft {
    items: Arc<Mutex<Vec<(String, Image)>>>,
}

impl Draft {
    pub fn attach(&self, path: Option<&Path>) -> Result<String> {
        let bytes = if let Some(path) = path {
            crate::journal::read_bounded(path, MAX_BYTES as u64)
                .context("Choose a regular PNG or JPEG file up to 8 MiB.")?
        } else {
            clipboard()?
        };
        self.add(bytes)
    }

    pub fn add(&self, bytes: Vec<u8>) -> Result<String> {
        let mut items = self.items.lock().unwrap();
        ensure!(items.len() < MAX_COUNT, "Use up to four images.");
        let total = items.iter().map(|(_, i)| i.bytes.len()).sum::<usize>() + bytes.len();
        ensure!(total <= MAX_BYTES, "Images exceed 8 MiB in total.");
        let format = if bytes.starts_with(b"\x89PNG\r\n\x1a\n")
            && bytes.len() >= 33
            && &bytes[12..16] == b"IHDR"
        {
            "png"
        } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) && bytes.ends_with(&[0xff, 0xd9]) {
            "jpeg"
        } else {
            bail!("Choose a PNG or JPEG image.");
        };
        let id = (1..=MAX_COUNT)
            .find(|id| {
                !items
                    .iter()
                    .any(|(tag, _)| tag.starts_with(&format!("[Image {id} ")))
            })
            .unwrap();
        let tag = format!(
            "[Image {} · {} · {} KiB]",
            id,
            format.to_ascii_uppercase(),
            bytes.len().div_ceil(1024)
        );
        items.push((tag.clone(), Image { bytes, format }));
        Ok(format!("{tag} "))
    }

    pub fn take(&self, line: &mut String) -> Result<Vec<Image>> {
        let mut images = Vec::new();
        for (tag, image) in self.items.lock().unwrap().drain(..) {
            if line.contains(&tag) {
                *line = line.replace(&tag, "");
                images.push(image);
            }
        }
        ensure!(
            !line.contains(FAILED) && !(line.contains("[Image ") && line.contains(" KiB]")),
            "Attachment missing or edited. Paste again or use /image PATH."
        );
        Ok(images)
    }
}

pub enum Key {
    Clear(Draft),
    Paste(Draft),
}

impl ConditionalEventHandler for Key {
    fn handle(&self, _: &Event, _: RepeatCount, _: bool, ctx: &EventContext) -> Option<Cmd> {
        match self {
            Self::Clear(draft) => {
                draft.items.lock().unwrap().clear();
                Some(Cmd::Kill(Movement::WholeBuffer))
            }
            Self::Paste(draft) => {
                draft
                    .items
                    .lock()
                    .unwrap()
                    .retain(|(tag, _)| ctx.line().contains(tag));
                let text = draft.attach(None).unwrap_or_else(|_| format!("{FAILED} "));
                Some(Cmd::Insert(1, text))
            }
        }
    }
}
