//! Probe only the displayed image. Seek over compressed payloads and keep
//! the embedded movie as a byte range in the original file.
mod metadata;
mod stream;
#[cfg(test)]
mod tests;

use crate::{cache::Key, files};
use std::{
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom},
    path::Path,
};
use windows::Media::Core::MediaSource;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Span {
    pub start: u64,
    pub len: u64,
}

impl Span {
    fn end(self) -> Option<u64> {
        self.start.checked_add(self.len)
    }
    fn from_tail(size: u64, len: u64, pad: u64) -> Option<Self> {
        Some(Self {
            start: size.checked_sub(pad)?.checked_sub(len)?,
            len,
        })
    }
}

// A zero-sized atom is valid only when a movie explicitly extends to EOF.
// HEIF Motion Photo forbids it on mpvd.
fn atom(
    input: &mut (impl Read + Seek),
    at: u64,
    end: u64,
    allow_zero: bool,
) -> Option<([u8; 4], Span)> {
    let remaining = end.checked_sub(at)?;
    if remaining < 8 {
        return None;
    }
    let mut header = [0; 8];
    input.seek(SeekFrom::Start(at)).ok()?;
    input.read_exact(&mut header).ok()?;
    let kind = header[4..].try_into().ok()?;
    let size = u32::from_be_bytes(header[..4].try_into().ok()?);
    let (size, n) = match size {
        0 if allow_zero => (remaining, 8),
        1 if remaining >= 16 => {
            input.read_exact(&mut header).ok()?;
            (u64::from_be_bytes(header), 16)
        }
        n => (u64::from(n), 8),
    };
    if size < n || size > remaining {
        return None;
    }
    Some((
        kind,
        Span {
            start: at + n,
            len: size - n,
        },
    ))
}

fn looks_like_movie(input: &mut (impl Read + Seek), span: Span) -> bool {
    span.end()
        .and_then(|end| atom(input, span.start, end, false))
        .is_some_and(|(kind, brand)| &kind == b"ftyp" && brand.len >= 8)
}

fn heif(input: &mut (impl Read + Seek), end: u64) -> Option<Span> {
    let mut pos = 0;
    for _ in 0..16384 {
        let (kind, body) = atom(input, pos, end, false)?;
        pos = body.end()?;
        if &kind == b"mpvd" {
            return (pos == end && looks_like_movie(input, body)).then_some(body);
        }
    }
    None
}

fn packet(data: &[u8], size: u64) -> Option<Span> {
    let text = std::str::from_utf8(data).ok()?;
    let (begin, close) = if let Some(start) = text.find("<x:xmpmeta") {
        (start, "</x:xmpmeta>")
    } else {
        (text.find("<rdf:RDF")?, "</rdf:RDF>")
    };
    let xml = &text[begin..];
    let xml = xml
        .find(close)
        .map_or_else(|| xml.trim_end_matches('\0'), |i| &xml[..i + close.len()]);
    let doc = roxmltree::Document::parse(xml).ok()?;
    let mut signaled = false;
    let mut offset = None;
    for element in doc.descendants().filter(|e| e.is_element()) {
        let attribute = |name: &str| {
            element
                .attributes()
                .find(|attr| attr.name() == name)
                .map(|attr| attr.value().trim())
        };
        if element.tag_name().name() == "Item"
            && (attribute("Semantic").is_some_and(|v| {
                v.eq_ignore_ascii_case("MotionPhoto") || v.eq_ignore_ascii_case("MotionPhotoVideo")
            }) || attribute("Mime")
                .and_then(|v| v.get(..6))
                .is_some_and(|v| v.eq_ignore_ascii_case("video/")))
            && let Some(len) = attribute("Length").and_then(|v| v.parse::<u64>().ok())
            && len >= 16
            && let Ok(pad) = attribute("Padding").unwrap_or("0").parse::<u64>()
            && let Some(span) = Span::from_tail(size, len, pad)
        {
            return Some(span);
        }
        for a in element.attributes() {
            match a.name() {
                "MotionPhoto" | "MicroVideo" => {
                    signaled |= a.value() == "1" || a.value().eq_ignore_ascii_case("true")
                }
                "MicroVideoOffset" | "MotionPhotoVideoOffset" if offset.is_none() => {
                    offset = a.value().parse::<u64>().ok()
                }
                _ => {}
            }
        }
    }
    if signaled {
        Span::from_tail(size, offset?, 0)
    } else {
        None
    }
}

fn jpeg(input: &mut (impl Read + Seek), size: u64) -> Option<Span> {
    let mut buf = [0; 2];
    input.read_exact(&mut buf).ok()?;
    if buf != [255, 216] {
        return None;
    }
    let mut data = Vec::new();
    for _ in 0..1024 {
        input.read_exact(&mut buf).ok()?;
        if buf[0] != 255 {
            return None;
        }
        let mut fill = 0;
        while buf[1] == 255 {
            fill += 1;
            if fill > 4096 {
                return None;
            }
            input.read_exact(&mut buf[1..]).ok()?;
        }
        let marker = buf[1];
        match marker {
            0 | 0xda | 0xd9 => return None,
            1 | 0xd0..=0xd8 => continue,
            _ => {}
        }
        input.read_exact(&mut buf).ok()?;
        let n = u16::from_be_bytes(buf).checked_sub(2)?;
        if marker != 0xe1 {
            input.seek(SeekFrom::Current(i64::from(n))).ok()?;
            continue;
        }
        data.resize(n as usize, 0);
        input.read_exact(&mut data).ok()?;
        if let Some(span) = packet(&data, size) {
            let resume = input.stream_position().ok()?;
            if span.start >= resume && looks_like_movie(input, span) {
                return Some(span);
            }
            input.seek(SeekFrom::Start(resume)).ok()?;
        }
    }
    None
}

#[derive(Clone, Debug)]
pub struct Clip {
    pub file: Key,
    pub embedded: Option<Span>,
    pub kind: &'static str,
    pub video: Option<metadata::Video>,
    pub offline: bool,
}

impl Clip {
    pub fn summary(&self) -> String {
        let source = if let Some(range) = self.embedded {
            format!("{} · 内嵌视频，{} 字节", self.kind, range.len)
        } else {
            format!(
                "{} · {}",
                self.kind,
                self.file
                    .path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
            )
        };
        if self.offline {
            format!("{source}\n播放时下载云端视频")
        } else if let Some(v) = &self.video {
            format!("{source}\n{}", v.summary())
        } else {
            source
        }
    }
    fn inspect(&mut self) {
        self.video = File::open(&self.file.path).ok().and_then(|mut file| {
            metadata::probe(
                &mut file,
                self.embedded.unwrap_or(Span {
                    start: 0,
                    len: self.file.length,
                }),
            )
        });
    }

    pub fn open(mut self) -> Result<(Self, MediaSource), String> {
        let _apt = crate::files::actions::Apartment::enter().map_err(|e| e.to_string())?;
        let path = &self.file.path;
        if Key::read(path.clone())? != self.file {
            return Err("动态照片文件已更改，请刷新后重试".into());
        }
        let source = stream::source(path, self.embedded).map_err(|e| e.to_string())?;
        if self.offline {
            self.offline = false;
            self.inspect();
        }
        Ok((self, source))
    }
}

pub fn find(image: &Key, cancelled: impl Fn() -> bool) -> Option<Clip> {
    locate(image, files::can_read_background, cancelled)
}

fn locate(
    image: &Key,
    local: impl Fn(&Path) -> bool,
    cancelled: impl Fn() -> bool,
) -> Option<Clip> {
    let path = &image.path;
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let is_jpeg = matches!(ext.as_str(), "jpg" | "jpeg" | "jpe");
    let is_heif = matches!(ext.as_str(), "heif" | "heic" | "avif");
    if cancelled() {
        return None;
    }
    if (is_jpeg || is_heif)
        && local(path)
        && let Ok(mut file) = File::open(path)
    {
        let range = if is_jpeg {
            jpeg(&mut BufReader::new(file), image.length)
        } else {
            heif(&mut file, image.length)
        };
        if let Some(span) = range
            && !cancelled()
        {
            let mut clip = Clip {
                file: image.clone(),
                embedded: Some(span),
                kind: if is_jpeg {
                    "Motion Photo · JPEG"
                } else {
                    "Motion Photo · mpvd"
                },
                video: None,
                offline: false,
            };
            clip.inspect();
            return Some(clip);
        }
    }
    for suffix in ["mov", "mp4", "m4v"] {
        if cancelled() {
            return None;
        }
        let video = path.with_extension(suffix);
        if !video.is_file() {
            continue;
        }
        let Ok(file) = Key::read(video) else { continue };
        let offline = !local(&file.path);
        let mut clip = Clip {
            file,
            embedded: None,
            kind: if suffix == "mov" && (is_jpeg || is_heif) {
                "Apple Live Photo"
            } else {
                "同名视频"
            },
            video: None,
            offline,
        };
        if !offline && !cancelled() {
            clip.inspect();
        }
        return Some(clip);
    }
    None
}
