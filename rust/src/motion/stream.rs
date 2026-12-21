//! Each clone owns an independent cursor. Only the OS sees absolute file
//! offsets, so a media decoder cannot read the still image or trailing data.
use super::Span;
use std::{
    path::Path,
    sync::{Mutex, MutexGuard},
};
use windows::{
    Foundation::{IClosable, IClosable_Impl},
    Media::Core::MediaSource,
    Storage::{FileAccessMode, StorageFile, Streams::*},
    Win32::Foundation::{E_ABORT, E_ACCESSDENIED, E_FAIL, E_INVALIDARG, RO_E_CLOSED},
    core::{AgileReference, HSTRING, Interface, Ref, Result, implement},
};
use windows_future::{IAsyncOperation, IAsyncOperationWithProgress};

pub(super) fn source(
    path: &Path,
    range: Option<Span>,
    cancelled: &dyn Fn() -> bool,
) -> Result<MediaSource> {
    if cancelled() {
        return Err(E_ABORT.into());
    }
    let path = HSTRING::from(path);
    if let Some(span) = range {
        let stream = bounded(&path, span)?;
        if cancelled() {
            return Err(E_ABORT.into());
        }
        MediaSource::CreateFromStream(&stream, &HSTRING::from("video/mp4"))
    } else {
        let file = StorageFile::GetFileFromPathAsync(&path)?.join()?;
        if cancelled() {
            return Err(E_ABORT.into());
        }
        MediaSource::CreateFromStorageFile(&file)
    }
}

fn bounded(path: &HSTRING, span: Span) -> Result<IRandomAccessStream> {
    let inner = FileRandomAccessStream::OpenAsync(path, FileAccessMode::Read)?.join()?;
    let len = inner.Size()?;
    if span.len == 0 || !span.end().is_some_and(|end| end <= len) {
        return Err(E_INVALIDARG.into());
    }
    slice(&inner, span, 0)
}

fn slice(file: &IRandomAccessStream, span: Span, pos: u64) -> Result<IRandomAccessStream> {
    file.Seek(span.start + pos.min(span.len))?;
    Ok(Slice {
        span,
        cursor: Mutex::new(Some(Cursor {
            file: AgileReference::new(file)?,
            past_end: (pos > span.len).then_some(pos),
        })),
    }
    .into())
}

struct Cursor {
    file: AgileReference<IRandomAccessStream>,
    // Preserve out-of-range logical seeks without overflowing span.start + pos.
    past_end: Option<u64>,
}

#[implement(IRandomAccessStream, IInputStream, IOutputStream, IClosable)]
struct Slice {
    span: Span,
    cursor: Mutex<Option<Cursor>>,
}

impl Slice_Impl {
    fn lock(&self) -> Result<MutexGuard<'_, Option<Cursor>>> {
        self.cursor.lock().map_err(|_| E_FAIL.into())
    }

    fn at(&self, pos: u64) -> Result<IRandomAccessStream> {
        let file = self.lock()?.as_ref().ok_or(RO_E_CLOSED)?.file.clone();
        slice(&file.resolve()?.CloneStream()?, self.span, pos)
    }
}

impl IClosable_Impl for Slice_Impl {
    fn Close(&self) -> Result<()> {
        let cursor = self.lock()?.take();
        drop(cursor);
        Ok(())
    }
}

impl IRandomAccessStream_Impl for Slice_Impl {
    fn Size(&self) -> Result<u64> {
        self.lock()?.as_ref().ok_or(RO_E_CLOSED)?;
        Ok(self.span.len)
    }
    fn SetSize(&self, _: u64) -> Result<()> {
        Err(E_ACCESSDENIED.into())
    }
    fn GetInputStreamAt(&self, pos: u64) -> Result<IInputStream> {
        self.at(pos)?.cast()
    }
    fn GetOutputStreamAt(&self, _: u64) -> Result<IOutputStream> {
        Err(E_ACCESSDENIED.into())
    }
    fn Position(&self) -> Result<u64> {
        let guard = self.lock()?;
        let cursor = guard.as_ref().ok_or(RO_E_CLOSED)?;
        if let Some(pos) = cursor.past_end {
            return Ok(pos);
        }
        cursor
            .file
            .resolve()?
            .Position()?
            .checked_sub(self.span.start)
            .ok_or(E_FAIL.into())
    }
    fn Seek(&self, pos: u64) -> Result<()> {
        let mut guard = self.lock()?;
        let cursor = guard.as_mut().ok_or(RO_E_CLOSED)?;
        cursor
            .file
            .resolve()?
            .Seek(self.span.start + pos.min(self.span.len))?;
        cursor.past_end = (pos > self.span.len).then_some(pos);
        Ok(())
    }
    fn CloneStream(&self) -> Result<IRandomAccessStream> {
        self.at(0)
    }
    fn CanRead(&self) -> Result<bool> {
        Ok(self.lock()?.is_some())
    }
    fn CanWrite(&self) -> Result<bool> {
        Ok(false)
    }
}

impl IInputStream_Impl for Slice_Impl {
    fn ReadAsync(
        &self,
        buffer: Ref<IBuffer>,
        count: u32,
        options: InputStreamOptions,
    ) -> Result<IAsyncOperationWithProgress<IBuffer, u32>> {
        let buffer = buffer.ok()?;
        if count > buffer.Capacity()? {
            return Err(E_INVALIDARG.into());
        }
        let guard = self.lock()?;
        let file = guard.as_ref().ok_or(RO_E_CLOSED)?.file.resolve()?;
        // Partial reads may return fewer bytes than requested. Each slice's
        // native cursor advances by the actual byte count, including at EOF.
        let offset = file
            .Position()?
            .checked_sub(self.span.start)
            .ok_or(E_FAIL)?;
        let remaining = self.span.len.saturating_sub(offset);
        file.ReadAsync(buffer, remaining.min(u64::from(count)) as u32, options)
    }
}

impl IOutputStream_Impl for Slice_Impl {
    fn WriteAsync(&self, _: Ref<IBuffer>) -> Result<IAsyncOperationWithProgress<u32, u32>> {
        Err(E_ACCESSDENIED.into())
    }
    fn FlushAsync(&self) -> Result<IAsyncOperation<bool>> {
        Err(E_ACCESSDENIED.into())
    }
}

#[test]
fn poisoned_cursor_returns_failure_across_com() {
    let cursor = Mutex::new(None);
    // Poison the mutex on the Rust side before exposing it through COM.
    let _ = std::panic::catch_unwind(|| {
        let _guard = cursor.lock().unwrap();
        panic!("poison the stream cursor");
    });
    let stream: IRandomAccessStream = Slice {
        span: Span { start: 0, len: 1 },
        cursor,
    }
    .into();
    assert_eq!(stream.Position().unwrap_err().code(), E_FAIL);
    assert_eq!(stream.Close().unwrap_err().code(), E_FAIL);
}

#[test]
fn bounded_file_stream_is_read_only_and_clones_have_independent_offsets() {
    let _apt = crate::files::actions::Apartment::enter().unwrap();
    let path = std::env::temp_dir().join(format!("hdr-slice-{}.bin", std::process::id()));
    {
        use std::io::Write;
        std::fs::File::create_new(&path)
            .unwrap()
            .write_all(b"stillMOVIEpadding")
            .unwrap();
    }
    let name = HSTRING::from(path.as_path());
    let read = |stream: &IInputStream, count| {
        let buffer = Buffer::Create(count).unwrap();
        let bytes = stream
            .ReadAsync(&buffer, count, InputStreamOptions::None)
            .unwrap()
            .join()
            .unwrap();
        let mut data = vec![0; bytes.Length().unwrap() as usize];
        if !data.is_empty() {
            DataReader::FromBuffer(&bytes)
                .unwrap()
                .ReadBytes(&mut data)
                .unwrap();
        }
        data
    };
    {
        assert!(
            bounded(
                &name,
                Span {
                    start: 5,
                    len: u64::MAX
                }
            )
            .is_err()
        );
        let file = bounded(&name, Span { start: 5, len: 5 }).unwrap();
        assert_eq!(file.Size().unwrap(), 5);
        assert!(!file.CanWrite().unwrap());
        assert!(file.SetSize(7).is_err());
        let input = file.cast().unwrap();
        assert_eq!(read(&input, 3), b"MOV");
        let cloned = file.CloneStream().unwrap();
        assert_eq!(read(&cloned.cast().unwrap(), 8), b"MOVIE");
        assert_eq!(read(&file.GetInputStreamAt(1).unwrap(), 16), b"OVIE");
        assert_eq!(read(&input, 8), b"IE");
        file.Seek(u64::MAX).unwrap();
        assert!(read(&input, 8).is_empty());
        assert_eq!(file.Position().unwrap(), u64::MAX);
        file.Close().unwrap();
        file.Close().unwrap();
        assert!(!file.CanRead().unwrap());
        assert_eq!(file.Position().unwrap_err().code(), RO_E_CLOSED);
        assert_eq!(file.CloneStream().unwrap_err().code(), RO_E_CLOSED);
        assert!(
            file.cast_object_ref::<Slice>()
                .unwrap()
                .lock()
                .unwrap()
                .is_none()
        );
        cloned.Seek(0).unwrap();
        let partial = cloned
            .ReadAsync(
                &Buffer::Create(10).unwrap(),
                10,
                InputStreamOptions::Partial,
            )
            .unwrap()
            .join()
            .unwrap();
        let bytes = u64::from(partial.Length().unwrap());
        assert!((1..=5).contains(&bytes));
        assert_eq!(cloned.Position().unwrap(), bytes);
        cloned.Seek(3).unwrap();
        assert_eq!(read(&cloned.cast().unwrap(), 8), b"IE");
    }
    std::fs::remove_file(path).unwrap();
}
