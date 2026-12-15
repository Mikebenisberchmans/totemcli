//! Attachments live only in the line editor and in one worker request.
//! No image bytes, paths or pasteboard contents are written to the journal.
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use rustyline::{
    Cmd, ConditionalEventHandler, Event, EventContext, KeyCode, KeyEvent, Movement, RepeatCount,
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_COUNT: usize = 4;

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
        "Copy an image up to 8 MiB or press Ctrl+S to select a screen area."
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
        .context("Install wl-paste or xclip, or drop an image here.")?;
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
        "Copy a PNG up to 8 MiB or drop an image here."
    );
    Ok(bytes)
}

// Only recognize a local image dropped on its own line. Never interpret a
// filename mentioned in a question as permission to share a file.
pub fn dropped(line: &str) -> Option<PathBuf> {
    let name = line.trim().trim_matches(['\'', '"']);
    let (_, ext) = name.rsplit_once('.')?;
    if !matches!(ext.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg")
        || name.contains(char::is_control)
    {
        return None;
    }
    if name.starts_with("file:///") {
        return reqwest::Url::parse(name).ok()?.to_file_path().ok();
    }
    let first = name.split_whitespace().next()?;
    if !first.strip_prefix('/')?.contains('/') {
        return None;
    }
    Some(name.replace("\\ ", " ").into())
}

// Both macOS capture modes write one PNG in a private, short-lived directory.
// The interactive selector produces no file when the user presses Escape.
#[cfg(target_os = "macos")]
pub fn capture(command: &mut std::process::Command) -> Result<Option<Vec<u8>>> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let path = dir.path().join("capture.png");
    let result = command
        .args(["-x", "-o", "-t", "png"])
        .arg(&path)
        .stdin(std::process::Stdio::null())
        .output()
        .context("Could not start screen capture.")?;
    if !path.try_exists()? && result.stderr.is_empty() {
        return Ok(None);
    }
    ensure!(result.status.success(), "Could not capture the selection.");
    crate::journal::read_bounded(&path, MAX_BYTES as u64)
        .context("Select a smaller area. The image limit is 8 MiB.")
        .map(Some)
}

#[cfg(target_os = "macos")]
fn screenshot() -> Result<Option<Vec<u8>>> {
    ensure!(
        core_graphics::access::ScreenCaptureAccess.request(),
        "Allow Screen Recording for this terminal in System Settings, or paste with Ctrl+V."
    );
    capture(std::process::Command::new("/usr/sbin/screencapture").args(["-i", "-s"]))
}

#[derive(Clone, Default)]
pub struct Draft {
    items: Arc<Mutex<Vec<(String, Image)>>>,
    notice: Arc<Mutex<Option<String>>>,
    pasted: Arc<std::sync::atomic::AtomicBool>,
    prefix: Arc<std::sync::atomic::AtomicU32>,
}

impl Draft {
    pub fn take_prefix(&self) -> Option<char> {
        char::from_u32(self.prefix.swap(0, std::sync::atomic::Ordering::Relaxed))
            .filter(|c| *c != '\0')
    }

    fn clear(&self) {
        self.take_prefix();
        self.items.lock().unwrap().clear();
        self.take_paste();
    }

    pub fn take_paste(&self) -> bool {
        self.pasted
            .swap(false, std::sync::atomic::Ordering::Relaxed)
    }

    pub fn highlight<'a>(&self, line: &'a str) -> std::borrow::Cow<'a, str> {
        if !line.contains("[Image ") {
            return line.into();
        }
        let mut styled = line.to_owned();
        for (tag, _) in self.items.lock().unwrap().iter() {
            // Replace only the brackets, keeping the editor's cursor math exact.
            let title = &tag[1..tag.len() - 1];
            styled = styled.replace(tag, &format!("\x1b[7m {title} \x1b[0m"));
        }
        styled.into()
    }

    pub fn notice(&self) -> Option<String> {
        self.notice.lock().unwrap().take()
    }

    pub fn images_only(&self, line: &str) -> bool {
        let mut rest = line.trim();
        if !rest.starts_with("[Image ") {
            return false;
        }
        let items = self.items.lock().unwrap();
        while let Some(after) = items.iter().find_map(|(tag, _)| rest.strip_prefix(tag)) {
            rest = after.trim_start();
        }
        rest.is_empty()
    }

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
            !(line.contains("[Image ") && line.contains(" KiB]")),
            "Attachment missing or edited. Paste again with Ctrl+V."
        );
        Ok(images)
    }
}

// Unix readline can fold Esc Esc and the next printable key into
// one Alt chord. Stay in the editor so queued input is never flushed.
pub(crate) struct AfterEscape(pub Draft);

impl ConditionalEventHandler for AfterEscape {
    fn handle(&self, event: &Event, _: RepeatCount, _: bool, ctx: &EventContext) -> Option<Cmd> {
        use rustyline::Modifiers;
        let KeyEvent(KeyCode::Char(c), mods) = *event.get(0)? else {
            return None;
        };
        if c.is_control() {
            return None;
        }
        if mods == Modifiers::NONE {
            return self
                .0
                .take_prefix()
                .map(|first| Cmd::Insert(1, format!("{first}{c}")));
        }
        // Preserve readline's word editing and history shortcuts.
        if mods != Modifiers::ALT
            || (!ctx.line().is_empty() && "<>bcdfltuy".contains(c.to_ascii_lowercase()))
        {
            return None;
        }
        self.0.clear();
        if ctx.line().is_empty() {
            return Some(Cmd::Insert(1, c.to_string()));
        }
        // Kill the stale draft before inserting the prefix with the next
        // character or Enter. Cmd::Replace positions the cursor before it.
        self.0
            .prefix
            .store(c as u32, std::sync::atomic::Ordering::Relaxed);
        Some(Cmd::Kill(Movement::WholeBuffer))
    }
}

impl ConditionalEventHandler for Draft {
    fn handle(&self, event: &Event, _: RepeatCount, _: bool, ctx: &EventContext) -> Option<Cmd> {
        let KeyEvent(key, _) = *event.get(0)?;
        let line = ctx.line();
        match key {
            KeyCode::BracketedPasteStart => {
                self.pasted
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                return None;
            }
            KeyCode::Esc => {
                self.clear();
                return Some(Cmd::Kill(Movement::WholeBuffer));
            }
            KeyCode::Backspace if self.take_prefix().is_some() => return Some(Cmd::Repaint),
            KeyCode::Backspace => {
                let left = &line[..ctx.pos()];
                let text = left.strip_suffix(' ').unwrap_or(left);
                let items = self.items.lock().unwrap();
                items.iter().find(|(tag, _)| text.ends_with(tag))?;
                // Rustyline substitutes the key repeat count for a fixed
                // BackwardChar length. Stop at this label's opening bracket.
                return Some(Cmd::Kill(Movement::ViCharSearch(
                    1,
                    rustyline::CharSearch::Backward('['),
                )));
            }
            KeyCode::Enter | KeyCode::Char('J' | 'M') => {
                return self.images_only(line).then_some(Cmd::Repaint);
            }
            _ => {}
        }
        self.items
            .lock()
            .unwrap()
            .retain(|(tag, _)| line.contains(tag));
        let bytes = match key {
            #[cfg(target_os = "macos")]
            KeyCode::Char('S') => screenshot(),
            KeyCode::Char('V') => clipboard().map(Some),
            _ => return None,
        };
        match bytes.and_then(|data| data.map(|b| self.add(b)).transpose()) {
            Ok(Some(tag)) => Some(Cmd::Insert(1, tag)),
            Ok(None) => Some(Cmd::Repaint),
            Err(error) => {
                *self.notice.lock().unwrap() = Some(error.to_string());
                Some(Cmd::Repaint)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_drops_preserve_spaces_and_never_extract_paths_from_prompts() {
        let path = Some(PathBuf::from("/tmp/A B.png"));
        for name in ["'/tmp/A B.png' ", "/tmp/A\\ B.png", "file:///tmp/A%20B.png"] {
            assert_eq!(dropped(name), path);
        }
        for text in [
            "explain /tmp/A.png",
            "/open /tmp/A.png",
            "/edit use foo.png",
            "file://host/A.png",
            "https://site/image.jpg",
            "/tmp/x.png\n/tmp/y.png",
            "/tmp/note.md",
        ] {
            assert_eq!(dropped(text), None);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn region_capture_is_private_and_cancel_leaves_the_draft_intact() {
        use std::process::Command;
        let tmp = tempfile::tempdir().unwrap();
        let record = tmp.path().join("destination");
        let run = |script| {
            capture(
                Command::new("/bin/sh")
                    .args(["-c", script, "fixture"])
                    .env("RECORD", &record),
            )
        };
        let data = run(r#"for path; do :; done
            test "$(/usr/bin/stat -f '%Lp' "$(dirname "$path")")" = 700 || exit 1
            echo "$path" > "$RECORD"
            printf '\377\330\377\331' > "$path""#)
        .unwrap()
        .unwrap();
        assert!(!Path::new(std::fs::read_to_string(&record).unwrap().trim()).exists());
        let draft = Draft::default();
        let tag = draft.add(data).unwrap();
        assert!(run("exit 1").unwrap().is_none());
        assert!(draft.images_only(&tag));
        assert!(!draft.images_only(&format!("{tag}what changed?")));
        assert!(run("echo failure >&2; exit 1").is_err());
    }
}
