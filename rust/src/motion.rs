//! Probe only the displayed image. Seek over compressed payloads and keep
//! the embedded movie as a byte range in the original file.
pub mod metadata;
mod stream;
#[cfg(test)]
mod tests;

use crate::{cache::Key, decode::Container, files};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};
use windows::Media::Core::MediaSource;

use crate::bmff::{Span, atom};

impl Span {
    fn from_tail(size: u64, len: u64, pad: u64) -> Option<Self> {
        Some(Self {
            start: size.checked_sub(pad)?.checked_sub(len)?,
            len,
        })
    }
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

fn parse_int(value: &str) -> Option<i64> {
    value.trim().parse::<i64>().ok()
}

// LivePhotoProbe tries container items first, then the signaled camera
// offset from the same XMP packet if none of them point at a movie.
fn packet_ranges(data: &[u8], size: u64) -> Vec<Span> {
    let text = String::from_utf8_lossy(data);
    let (begin, close) = if let Some(start) = text.find("<x:xmpmeta") {
        (start, "</x:xmpmeta>")
    } else if let Some(start) = text.find("<rdf:RDF") {
        (start, "</rdf:RDF>")
    } else {
        return Vec::new();
    };
    let xml = &text[begin..];
    let xml = xml
        .find(close)
        .map_or_else(|| xml.trim_end_matches('\0'), |i| &xml[..i + close.len()]);
    let Ok(doc) = roxmltree::Document::parse(xml) else {
        return Vec::new();
    };
    let mut ranges = Vec::new();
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
            && let Some(len) = attribute("Length")
                .and_then(parse_int)
                .filter(|&n| n >= 16)
                .map(|n| n as u64)
            && let Some(pad) = match attribute("Padding").filter(|v| !v.is_empty()) {
                None => Some(0),
                Some(v) => parse_int(v).and_then(|n| u64::try_from(n).ok()),
            }
            && let Some(span) = Span::from_tail(size, len, pad)
            && !ranges.contains(&span)
        {
            ranges.push(span);
        }
        for a in element.attributes() {
            match a.name() {
                "MotionPhoto" | "MicroVideo" => {
                    signaled |= a.value() == "1" || a.value().eq_ignore_ascii_case("true")
                }
                "MicroVideoOffset" | "MotionPhotoVideoOffset" if offset.is_none() => {
                    // Match LivePhotoProbe's invariant NumberStyles.Integer.
                    offset = parse_int(a.value());
                }
                _ => {}
            }
        }
    }
    if let Some(span) = offset
        .filter(|&len| signaled && len > 0)
        .and_then(|len| Span::from_tail(size, len as u64, 0))
        && !ranges.contains(&span)
    {
        ranges.push(span);
    }
    ranges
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
        let ranges = packet_ranges(&data, size);
        if !ranges.is_empty() {
            let resume = input.stream_position().ok()?;
            for span in ranges {
                if span.start >= resume && looks_like_movie(input, span) {
                    return Some(span);
                }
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
    pub fn source_label(&self) -> String {
        let source = if let Some(range) = self.embedded {
            format!("{} · {}", self.kind, tr!(EmbeddedClip, range.len))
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
            format!("{source}\n{}", tr!(CloudClip))
        } else {
            source
        }
    }
    pub fn summary(&self) -> String {
        let source = self.source_label();
        if let Some(v) = &self.video {
            format!("{source}\n{}", v.summary())
        } else {
            source
        }
    }
    fn inspect_sidecar(&mut self, cancelled: &dyn Fn() -> bool) {
        if !cancelled()
            && let Ok(file) = File::open(&self.file.path)
        {
            self.video = metadata::probe(
                &mut files::MetadataReader::new(file, cancelled),
                Span {
                    start: 0,
                    len: self.file.length,
                },
            );
        }
    }

    #[cfg(test)]
    pub fn open(self) -> Result<(Self, MediaSource), String> {
        self.open_cancellable(|| false)
    }

    pub fn open_cancellable(
        mut self,
        cancelled: impl Fn() -> bool,
    ) -> Result<(Self, MediaSource), String> {
        if cancelled() {
            return Err(tr!(LoadingCancelled).into());
        }
        let _apt = crate::files::actions::Apartment::enter().map_err(|e| e.to_string())?;
        let path = &self.file.path;
        if Key::read(path.clone())? != self.file {
            return Err(tr!(FileChanged).into());
        }
        let source = stream::source(path, self.embedded, &cancelled).map_err(|e| e.to_string())?;
        if self.offline {
            self.offline = false;
            self.inspect_sidecar(&cancelled);
        }
        if cancelled() {
            _ = source.Close();
            return Err(tr!(LoadingCancelled).into());
        }
        Ok((self, source))
    }
}

#[allow(dead_code)]
pub fn find(image: &Key, kind: Container, cancelled: impl Fn() -> bool) -> Option<Clip> {
    find_with_cloud_policy(image, kind, true, cancelled)
}

pub fn find_with_cloud_policy(
    image: &Key,
    kind: Container,
    skip_cloud: bool,
    cancelled: impl Fn() -> bool,
) -> Option<Clip> {
    locate(
        image,
        kind,
        skip_cloud,
        files::can_read_background,
        cancelled,
    )
}

fn locate(
    image: &Key,
    kind: Container,
    skip_cloud: bool,
    local: impl Fn(&Path) -> bool,
    cancelled: impl Fn() -> bool,
) -> Option<Clip> {
    let path = &image.path;
    let is_jpeg = kind == Container::Jpeg;
    let is_heif = matches!(kind, Container::Heif | Container::Avif);
    if cancelled() {
        return None;
    }
    // Always scan embedded motion data on the already-opened image;
    // skip_cloud only gates reading sidecar video files.
    if (is_jpeg || is_heif)
        && let Ok(file) = File::open(path)
    {
        let mut file = files::MetadataReader::new(file, &cancelled);
        let range = if is_jpeg {
            jpeg(&mut file, image.length)
        } else {
            heif(&mut file, image.length)
        };
        if let Some(span) = range
            && !cancelled()
        {
            let clip = Clip {
                file: image.clone(),
                embedded: Some(span),
                kind: if is_jpeg {
                    "Motion Photo · JPEG"
                } else {
                    "Motion Photo · mpvd"
                },
                video: metadata::probe(&mut file, span),
                offline: false,
            };
            return (!cancelled()).then_some(clip);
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
        let offline = skip_cloud && !local(&file.path);
        let mut clip = Clip {
            file,
            embedded: None,
            kind: if suffix == "mov" && (is_jpeg || is_heif) {
                "Apple Live Photo"
            } else {
                tr!(CompanionClip)
            },
            video: None,
            offline,
        };
        if !offline {
            clip.inspect_sidecar(&cancelled);
        }
        return (!cancelled()).then_some(clip);
    }
    None
}
