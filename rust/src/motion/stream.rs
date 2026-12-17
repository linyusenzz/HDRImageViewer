//! Each clone owns an independent cursor. Only the OS sees absolute file
//! offsets, so a media decoder cannot read the still image or trailing data.
use super::Span;
use std::{path::Path, sync::Mutex};
use windows::{
    Foundation::{IClosable, IClosable_Impl},
    Media::Core::MediaSource,
    Storage::{FileAccessMode, StorageFile, Streams::*},
    Win32::Foundation::{E_ACCESSDENIED, E_INVALIDARG, RO_E_CLOSED},
    core::{AgileReference, HSTRING, Interface, Ref, Result, implement},
};
use windows_future::{IAsyncOperation, IAsyncOperationWithProgress};

pub(super) fn source(path: &Path, range: Option<Span>) -> Result<MediaSource> {
    let path = HSTRING::from(path);
    if let Some(span) = range {
        let stream = bounded(&path, span)?;
        MediaSource::CreateFromStream(&stream, &HSTRING::from("video/mp4"))
    } else {
        let file = StorageFile::GetFileFromPathAsync(&path)?.join()?;
        MediaSource::CreateFromStorageFile(&file)
    }
}

fn bounded(path: &HSTRING, span: Span) -> Result<IRandomAccessStream> {
    let inner = FileRandomAccessStream::OpenAsync(path, FileAccessMode::Read)?.join()?;
    let len = inner.Size()?;
    if span.len == 0 || !span.end().is_some_and(|end| end <= len) {
        return Err(E_INVALIDARG.into());
    }
    Ok(Slice {
        file: AgileReference::new(&inner)?,
        span,
        pos: Mutex::new(Some(0)),
    }
    .into())
}

#[implement(IRandomAccessStream, IInputStream, IOutputStream, IClosable)]
struct Slice {
    file: AgileReference<IRandomAccessStream>,
    span: Span,
    pos: Mutex<Option<u64>>,
}

impl Slice_Impl {
    fn at(&self, pos: u64) -> Result<IRandomAccessStream> {
        self.Position()?;
        Ok(Slice {
            file: self.file.clone(),
            span: self.span,
            pos: Mutex::new(Some(pos)),
        }
        .into())
    }
}

impl IClosable_Impl for Slice_Impl {
    fn Close(&self) -> Result<()> {
        *self.pos.lock().unwrap() = None;
        Ok(())
    }
}

impl IRandomAccessStream_Impl for Slice_Impl {
    fn Size(&self) -> Result<u64> {
        self.Position()?;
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
        self.pos.lock().unwrap().ok_or(RO_E_CLOSED.into())
    }
    fn Seek(&self, pos: u64) -> Result<()> {
        *self.pos.lock().unwrap().as_mut().ok_or(RO_E_CLOSED)? = pos;
        Ok(())
    }
    fn CloneStream(&self) -> Result<IRandomAccessStream> {
        self.at(0)
    }
    fn CanRead(&self) -> Result<bool> {
        Ok(self.pos.lock().unwrap().is_some())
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
        _: InputStreamOptions,
    ) -> Result<IAsyncOperationWithProgress<IBuffer, u32>> {
        let buffer = buffer.ok()?;
        if count > buffer.Capacity()? {
            return Err(E_INVALIDARG.into());
        }
        let file = self.file.resolve()?;
        let mut cursor = self.pos.lock().unwrap();
        let pos = cursor.as_mut().ok_or(RO_E_CLOSED)?;
        let offset = (*pos).min(self.span.len);
        let n = (self.span.len - offset).min(u64::from(count));
        // None asks the native file stream to fill the requested range.
        // Even at EOF use the native asynchronous operation with count zero.
        let input = file.GetInputStreamAt(self.span.start + offset)?;
        let op = input.ReadAsync(buffer, n as u32, InputStreamOptions::None)?;
        *pos += n;
        Ok(op)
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
        file.Close().unwrap();
        assert!(file.Position().is_err());
        cloned.Seek(3).unwrap();
        assert_eq!(read(&cloned.cast().unwrap(), 8), b"IE");
    }
    std::fs::remove_file(path).unwrap();
}
