//! Image attachments for the composer (S10): clipboard access behind a trait
//! (`wl-paste` on Wayland), pasted image paths, and downscaling to a size
//! the daemon and the agent runtime accept.

use std::io::{self, Cursor, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat, ImageReader};
use orchestrator_protocol::ImageAttachment;

/// Most images sent with one message: 4 x 1.5 MiB, base64-encoded, stays well
/// under the 16 MiB WebSocket frame limit and matches the daemon normalizer.
pub const MAX_ATTACHMENTS: usize = 4;

/// Clipboard access; the real one shells out to `wl-paste`, tests use a fake.
pub trait Clipboard: Send + Sync {
    /// MIME types currently offered (empty when the clipboard is empty).
    fn types(&self) -> io::Result<Vec<String>>;
    /// The clipboard content as `mime`.
    fn read(&self, mime: &str) -> io::Result<Vec<u8>>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardContent {
    Image { mime_type: String, bytes: Vec<u8> },
    Text(String),
    Empty,
}

/// Size limits applied by [`prepare_with`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Larger inputs are refused before decoding.
    pub max_input_bytes: usize,
    /// Longest side after downscaling.
    pub max_dimension: u32,
    /// Largest encoded image sent to the daemon.
    pub max_encoded_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_input_bytes: 25 * 1024 * 1024,
            max_dimension: 1568,
            max_encoded_bytes: 1_500_000,
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum AttachError {
    #[error("at most {MAX_ATTACHMENTS} images per message")]
    TooMany,
    #[error("{0} is too large to attach")]
    TooLarge(String),
    #[error("{0} is not a png, jpeg or webp image")]
    Unsupported(String),
    #[error("{0}")]
    Io(String),
}

/// An image ready to send: already within [`Limits`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    pub name: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

impl Attachment {
    pub fn to_protocol(&self) -> ImageAttachment {
        ImageAttachment {
            mime_type: self.mime_type.clone(),
            data_base64: base64::engine::general_purpose::STANDARD.encode(&self.bytes),
        }
    }

    /// `820 B`, `12 KB`, `1.2 MB`.
    pub fn size_label(&self) -> String {
        const KB: usize = 1024;
        let n = self.bytes.len();
        if n < KB {
            format!("{n} B")
        } else if n < KB * KB {
            format!("{} KB", (n as f64 / KB as f64).round() as usize)
        } else {
            format!("{:.1} MB", n as f64 / (KB * KB) as f64)
        }
    }

    /// Chip text: `name · size`.
    pub fn label(&self) -> String {
        format!("{} · {}", self.name, self.size_label())
    }
}

/// Image types taken from the clipboard, in order of preference.
const IMAGE_TYPES: [&str; 3] = ["image/png", "image/jpeg", "image/webp"];
/// Text types pasted as text, in order of preference (`text/uri-list` last:
/// a file copied in a file manager arrives as its `file://` URI).
const TEXT_TYPES: [&str; 6] = [
    "text/plain;charset=utf-8",
    "text/plain",
    "UTF8_STRING",
    "STRING",
    "TEXT",
    "text/uri-list",
];

/// Reads the clipboard: a png/jpeg/webp image wins over text.
pub fn read_clipboard(clipboard: &dyn Clipboard) -> io::Result<ClipboardContent> {
    let types = clipboard.types()?;
    let offered = |wanted: &str| types.iter().any(|t| t.eq_ignore_ascii_case(wanted));
    if let Some(mime) = IMAGE_TYPES.into_iter().find(|m| offered(m)) {
        return Ok(ClipboardContent::Image {
            mime_type: mime.to_string(),
            bytes: clipboard.read(mime)?,
        });
    }
    if let Some(mime) = TEXT_TYPES.into_iter().find(|m| offered(m)) {
        let bytes = clipboard.read(mime)?;
        return Ok(ClipboardContent::Text(
            String::from_utf8_lossy(&bytes).into_owned(),
        ));
    }
    Ok(ClipboardContent::Empty)
}

/// The Wayland clipboard through `wl-paste` (wl-clipboard).
#[derive(Debug, Clone, Copy, Default)]
pub struct WlPaste;

/// A clipboard owner that never answers must not freeze the TUI.
const WL_PASTE_TIMEOUT: Duration = Duration::from_secs(2);

impl WlPaste {
    /// Runs `wl-paste` with a timeout and an output cap; `None` on a
    /// non-zero exit (e.g. "No selection").
    fn run(args: &[&str]) -> io::Result<Option<Vec<u8>>> {
        let mut child = Command::new("wl-paste")
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| {
                if err.kind() == io::ErrorKind::NotFound {
                    io::Error::new(
                        err.kind(),
                        "wl-paste not found: image paste needs wl-clipboard (Wayland)",
                    )
                } else {
                    err
                }
            })?;
        let cap = Limits::default().max_input_bytes as u64 + 1;
        let stdout = child.stdout.take().expect("piped stdout");
        let reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            stdout.take(cap).read_to_end(&mut buf).map(|_| buf)
        });
        let deadline = Instant::now() + WL_PASTE_TIMEOUT;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break Some(status);
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let buf = reader
            .join()
            .map_err(|_| io::Error::other("wl-paste reader panicked"))??;
        if buf.len() as u64 >= cap {
            return Err(io::Error::other("clipboard content is too large"));
        }
        match status {
            None => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "wl-paste timed out reading the clipboard",
            )),
            Some(status) if status.success() => Ok(Some(buf)),
            Some(_) => Ok(None),
        }
    }
}

impl Clipboard for WlPaste {
    fn types(&self) -> io::Result<Vec<String>> {
        let out = Self::run(&["--list-types"])?.unwrap_or_default();
        Ok(String::from_utf8_lossy(&out)
            .lines()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .collect())
    }

    fn read(&self, mime: &str) -> io::Result<Vec<u8>> {
        Self::run(&["--no-newline", "--type", mime])?
            .ok_or_else(|| io::Error::other(format!("clipboard has no {mime}")))
    }
}

pub fn prepare(name: impl Into<String>, raw: &[u8]) -> Result<Attachment, AttachError> {
    prepare_with(name, raw, &Limits::default())
}

/// Smallest longest side tried while shrinking an image to fit the byte cap.
const MIN_DIMENSION: u32 = 64;

/// Validates an image and brings it within `limits`: kept byte-for-byte when
/// it already fits, else downscaled and re-encoded (PNG, then JPEG, then
/// smaller sizes).
pub fn prepare_with(
    name: impl Into<String>,
    raw: &[u8],
    limits: &Limits,
) -> Result<Attachment, AttachError> {
    let name = name.into();
    if raw.len() > limits.max_input_bytes {
        return Err(AttachError::TooLarge(name));
    }
    let mime_type = match image::guess_format(raw) {
        Ok(ImageFormat::Png) => "image/png",
        Ok(ImageFormat::Jpeg) => "image/jpeg",
        Ok(ImageFormat::WebP) => "image/webp",
        _ => return Err(AttachError::Unsupported(name)),
    };
    let unreadable = |err: image::ImageError| AttachError::Io(format!("{name}: {err}"));
    let (width, height) = ImageReader::new(Cursor::new(raw))
        .with_guessed_format()
        .map_err(|err| AttachError::Io(format!("{name}: {err}")))?
        .into_dimensions()
        .map_err(unreadable)?;
    let longest = width.max(height);
    if longest <= limits.max_dimension && raw.len() <= limits.max_encoded_bytes {
        return Ok(Attachment {
            name,
            mime_type: mime_type.into(),
            bytes: raw.to_vec(),
        });
    }

    let image = image::load_from_memory(raw).map_err(unreadable)?;
    let mut side = longest.min(limits.max_dimension).max(1);
    loop {
        let scaled = if longest > side {
            image.resize(side, side, FilterType::Triangle)
        } else {
            image.clone()
        };
        for (mime_type, bytes) in [
            ("image/png", encode_png(&scaled)),
            ("image/jpeg", encode_jpeg(&scaled)),
        ] {
            if let Some(bytes) = bytes.filter(|b| b.len() <= limits.max_encoded_bytes) {
                return Ok(Attachment {
                    name,
                    mime_type: mime_type.into(),
                    bytes,
                });
            }
        }
        if side <= MIN_DIMENSION {
            return Err(AttachError::TooLarge(name));
        }
        side = (side * 3 / 4).max(MIN_DIMENSION);
    }
}

fn encode_png(image: &DynamicImage) -> Option<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

fn encode_jpeg(image: &DynamicImage) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let rgb = DynamicImage::ImageRgb8(image.to_rgb8());
    rgb.write_with_encoder(JpegEncoder::new_with_quality(&mut out, 85))
        .ok()?;
    Some(out)
}

/// Pasted text that names image files: every token must be an existing
/// png/jpg/jpeg/webp file. Accepts quotes, `file://` URIs, backslash-escaped
/// spaces, `~/`, and several paths split by newlines or spaces; a single line
/// that is itself an existing path may contain raw spaces.
pub fn image_paths(text: &str) -> Option<Vec<PathBuf>> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let mut paths = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let whole = to_path(line);
        if is_image_file(&whole) {
            paths.push(whole);
            continue;
        }
        for token in split_unescaped(line) {
            let path = to_path(&token);
            if !is_image_file(&path) {
                return None;
            }
            paths.push(path);
        }
    }
    (!paths.is_empty()).then_some(paths)
}

fn is_image_file(path: &Path) -> bool {
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    matches!(extension.as_deref(), Some("png" | "jpg" | "jpeg" | "webp")) && path.is_file()
}

/// Splits on whitespace outside quotes and not escaped by `\`; tokens keep
/// their quotes and escapes for [`to_path`].
fn split_unescaped(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' if quote != Some('\'') => {
                current.push(c);
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            '\'' | '"' if quote.is_none() => {
                quote = Some(c);
                current.push(c);
            }
            c if Some(c) == quote => {
                quote = None;
                current.push(c);
            }
            c if c.is_whitespace() && quote.is_none() => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

/// One pasted path: unquoted or unescaped, `file://` decoded, `~/` expanded.
fn to_path(raw: &str) -> PathBuf {
    let raw = raw.trim();
    let quoted = raw.len() >= 2
        && ((raw.starts_with('\'') && raw.ends_with('\''))
            || (raw.starts_with('"') && raw.ends_with('"')));
    let mut text = if quoted {
        raw[1..raw.len() - 1].to_string()
    } else {
        let mut out = String::new();
        let mut chars = raw.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            } else {
                out.push(c);
            }
        }
        out
    };
    if let Some(rest) = text.strip_prefix("file://") {
        text = percent_decode(rest);
    }
    if let Some(rest) = text.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(text)
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'%'
            && let Some(hex) = text.get(idx + 1..idx + 3)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            out.push(byte);
            idx += 3;
            continue;
        }
        out.push(bytes[idx]);
        idx += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use base64::Engine;
    use image::{ImageFormat, RgbImage};
    use std::collections::HashMap;
    use std::io::Cursor;

    /// Fake clipboard: offered types and their bytes, or a read failure.
    #[derive(Default)]
    pub(crate) struct FakeClipboard {
        pub(crate) contents: Vec<(String, Vec<u8>)>,
        pub(crate) fail: Option<String>,
    }

    impl FakeClipboard {
        pub(crate) fn with(mime: &str, bytes: &[u8]) -> Self {
            Self {
                contents: vec![(mime.into(), bytes.to_vec())],
                fail: None,
            }
        }
    }

    impl Clipboard for FakeClipboard {
        fn types(&self) -> io::Result<Vec<String>> {
            if let Some(message) = &self.fail {
                return Err(io::Error::other(message.clone()));
            }
            Ok(self.contents.iter().map(|(m, _)| m.clone()).collect())
        }

        fn read(&self, mime: &str) -> io::Result<Vec<u8>> {
            let map: HashMap<_, _> = self.contents.iter().cloned().collect();
            map.get(mime)
                .cloned()
                .ok_or_else(|| io::Error::other(format!("no {mime}")))
        }
    }

    pub(crate) fn encoded(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
        let img = RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([
                (x * 7 % 256) as u8,
                (y * 13 % 256) as u8,
                ((x ^ y) % 256) as u8,
            ])
        });
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    pub(crate) fn png(width: u32, height: u32) -> Vec<u8> {
        encoded(width, height, ImageFormat::Png)
    }

    /// Incompressible pixels, so PNG cannot meet a small byte cap.
    fn noise_png(width: u32, height: u32) -> Vec<u8> {
        let mut seed: u32 = 0x9e37_79b9;
        let img = RgbImage::from_fn(width, height, |_, _| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [a, b, c, _] = seed.to_le_bytes();
            image::Rgb([a, b, c])
        });
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn dims(bytes: &[u8]) -> (u32, u32) {
        let img = image::load_from_memory(bytes).unwrap();
        (img.width(), img.height())
    }

    #[test]
    fn small_images_are_kept_as_they_are() {
        let raw = png(8, 4);
        let attachment = prepare("shot.png", &raw).unwrap();
        assert_eq!(
            attachment,
            Attachment {
                name: "shot.png".into(),
                mime_type: "image/png".into(),
                bytes: raw,
            }
        );
        let jpeg = encoded(8, 4, ImageFormat::Jpeg);
        assert_eq!(prepare("a.jpg", &jpeg).unwrap().mime_type, "image/jpeg");
    }

    #[test]
    fn large_dimensions_are_downscaled_keeping_the_aspect_ratio() {
        let limits = Limits {
            max_dimension: 64,
            ..Limits::default()
        };
        let attachment = prepare_with("wide.png", &png(256, 32), &limits).unwrap();
        assert_eq!(attachment.mime_type, "image/png");
        assert_eq!(dims(&attachment.bytes), (64, 8));
    }

    #[test]
    fn falls_back_to_jpeg_and_smaller_sizes_to_fit_the_byte_cap() {
        let limits = Limits {
            max_input_bytes: 10 * 1024 * 1024,
            max_dimension: 512,
            max_encoded_bytes: 6 * 1024,
        };
        let noise = noise_png(300, 300);
        let attachment = prepare_with("noise.png", &noise, &limits).unwrap();
        assert!(attachment.bytes.len() <= 6 * 1024);
        assert_eq!(attachment.mime_type, "image/jpeg");
        assert_eq!(
            image::guess_format(&attachment.bytes).unwrap(),
            ImageFormat::Jpeg
        );

        let impossible = Limits {
            max_encoded_bytes: 10,
            ..limits
        };
        assert_eq!(
            prepare_with("noise.png", &noise, &impossible),
            Err(AttachError::TooLarge("noise.png".into()))
        );
    }

    #[test]
    fn rejects_unsupported_and_oversized_input() {
        assert_eq!(
            prepare("anim.gif", b"GIF89a\x01\x00\x01\x00"),
            Err(AttachError::Unsupported("anim.gif".into()))
        );
        assert_eq!(
            prepare("notes.txt", b"hello"),
            Err(AttachError::Unsupported("notes.txt".into()))
        );
        let limits = Limits {
            max_input_bytes: 16,
            ..Limits::default()
        };
        assert_eq!(
            prepare_with("big.png", &png(8, 8), &limits),
            Err(AttachError::TooLarge("big.png".into()))
        );
    }

    #[test]
    fn protocol_form_is_base64_and_sizes_are_human_readable() {
        let attachment = Attachment {
            name: "a.png".into(),
            mime_type: "image/png".into(),
            bytes: vec![1, 2, 3, 250],
        };
        let wire = attachment.to_protocol();
        assert_eq!(wire.mime_type, "image/png");
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(&wire.data_base64)
                .unwrap(),
            [1, 2, 3, 250]
        );
        let sized = |n: usize| Attachment {
            bytes: vec![0; n],
            ..attachment.clone()
        };
        assert_eq!(sized(820).size_label(), "820 B");
        assert_eq!(sized(12 * 1024).size_label(), "12 KB");
        assert_eq!(sized(1_258_291).size_label(), "1.2 MB");
        assert_eq!(sized(820).label(), "a.png · 820 B");
    }

    #[test]
    fn clipboard_prefers_images_then_text() {
        let raw = png(2, 2);
        let both = FakeClipboard {
            contents: vec![
                ("text/plain".into(), b"hi".to_vec()),
                ("image/jpeg".into(), b"jpeg".to_vec()),
                ("image/png".into(), raw.clone()),
            ],
            fail: None,
        };
        assert_eq!(
            read_clipboard(&both).unwrap(),
            ClipboardContent::Image {
                mime_type: "image/png".into(),
                bytes: raw,
            }
        );
        let text = FakeClipboard::with("text/plain;charset=utf-8", "héllo".as_bytes());
        assert_eq!(
            read_clipboard(&text).unwrap(),
            ClipboardContent::Text("héllo".into())
        );
        let uris = FakeClipboard::with("text/uri-list", b"file:///tmp/a.png\r\n");
        assert_eq!(
            read_clipboard(&uris).unwrap(),
            ClipboardContent::Text("file:///tmp/a.png\r\n".into())
        );
        assert_eq!(
            read_clipboard(&FakeClipboard::default()).unwrap(),
            ClipboardContent::Empty
        );
        let other = FakeClipboard::with("application/x-thing", b"x");
        assert_eq!(read_clipboard(&other).unwrap(), ClipboardContent::Empty);
        let broken = FakeClipboard {
            fail: Some("wl-paste not found".into()),
            ..FakeClipboard::default()
        };
        assert!(read_clipboard(&broken).is_err());
    }

    #[test]
    fn image_paths_accepts_existing_image_files_in_pasted_forms() {
        let dir = tempfile::tempdir().unwrap();
        let shot = dir.path().join("shot.png");
        let spaced = dir.path().join("My Shot.JPG");
        let notes = dir.path().join("notes.txt");
        for path in [&shot, &spaced, &notes] {
            std::fs::write(path, b"x").unwrap();
        }
        let s = shot.display().to_string();
        let sp = spaced.display().to_string();

        assert_eq!(image_paths(&s), Some(vec![shot.clone()]));
        assert_eq!(image_paths(&format!("  '{s}'\n")), Some(vec![shot.clone()]));
        assert_eq!(
            image_paths(&format!("\"{sp}\"")),
            Some(vec![spaced.clone()])
        );
        assert_eq!(image_paths(&sp), Some(vec![spaced.clone()]), "raw spaces");
        assert_eq!(
            image_paths(&sp.replace(' ', "\\ ")),
            Some(vec![spaced.clone()])
        );
        assert_eq!(
            image_paths(&format!("file://{}", sp.replace(' ', "%20"))),
            Some(vec![spaced.clone()])
        );
        assert_eq!(
            image_paths(&format!("{s}\n{}\n", sp.replace(' ', "\\ "))),
            Some(vec![shot.clone(), spaced.clone()])
        );
        assert_eq!(
            image_paths(&format!("{s} {}", sp.replace(' ', "\\ "))),
            Some(vec![shot.clone(), spaced.clone()])
        );

        assert_eq!(image_paths(&notes.display().to_string()), None);
        assert_eq!(image_paths(&format!("{s}\n{}", notes.display())), None);
        assert_eq!(
            image_paths(&dir.path().join("gone.png").display().to_string()),
            None
        );
        assert_eq!(image_paths("look at shot.png please"), None);
        assert_eq!(image_paths(""), None);
    }
}
