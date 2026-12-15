//! Loading and saving documents.
//!
//! Loading runs on a background thread: small files are read into memory,
//! large files are memory-mapped so only the pages actually viewed or
//! searched are brought into RAM by the OS. The thread then builds the sparse
//! line index while reporting progress, and can be cancelled.
//!
//! Saving writes a temporary file next to the target and renames it over the
//! target, so a failed save never destroys the original.

use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use memmap2::Mmap;
use usugami_core::encoding::{self, LineEnding, TextEncoding};
use usugami_core::text::{BlockLineIndex, PieceTable, StreamingIndexBuilder};
use usugami_core::{Document, Settings};

/// How much of a file is inspected to guess its encoding and line ending.
const SAMPLE_BYTES: usize = 1024 * 1024;
/// Index-building step between progress updates / cancellation checks.
const INDEX_STEP: usize = 8 * 1024 * 1024;

/// The bytes a document was loaded from.
pub enum FileSource {
    /// A memory-mapped file; `offset` skips a UTF-8 BOM.
    Mapped { map: Mmap, offset: usize },
    /// Bytes held in memory (small files, decoded non-UTF-8 files, new files).
    Memory(Vec<u8>),
}

impl AsRef<[u8]> for FileSource {
    fn as_ref(&self) -> &[u8] {
        match self {
            FileSource::Mapped { map, offset } => &map[*offset..],
            FileSource::Memory(bytes) => bytes,
        }
    }
}

impl FileSource {
    pub fn is_mapped(&self) -> bool {
        matches!(self, FileSource::Mapped { .. })
    }
}

/// The document type used throughout the application.
pub type AppDocument = Document<FileSource>;

/// A new, empty document.
pub fn new_document(settings: &Settings) -> AppDocument {
    Document::new(PieceTable::new(FileSource::Memory(Vec::new())), TextEncoding::Utf8, settings.default_line_ending)
}

#[derive(Debug, thiserror::Error)]
pub enum FileError {
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("{0} はフォルダです")]
    IsDirectory(PathBuf),
    #[error("読み込みを中止しました")]
    Cancelled,
    #[error("読み込みスレッドが異常終了しました")]
    WorkerLost,
}

fn io_err(path: &Path) -> impl FnOnce(io::Error) -> FileError + '_ {
    move |source| FileError::Io { path: path.to_path_buf(), source }
}

/// Options for [`LoadJob::spawn`].
#[derive(Debug, Clone, Copy)]
pub struct LoadOptions {
    pub mmap_threshold: u64,
    /// Overrides encoding detection ("reopen with encoding").
    pub encoding: Option<TextEncoding>,
}

impl LoadOptions {
    pub fn from_settings(settings: &Settings) -> Self {
        Self { mmap_threshold: settings.mmap_threshold_bytes(), encoding: None }
    }
}

/// Result of a successful load.
pub struct LoadedFile {
    pub source: FileSource,
    pub index: BlockLineIndex,
    pub encoding: TextEncoding,
    pub line_ending: Option<LineEnding>,
    /// Size of the file on disk.
    pub file_size: u64,
    /// Malformed bytes were replaced while decoding (saving will not restore them).
    pub lossy: bool,
}

impl LoadedFile {
    pub fn into_document(self, settings: &Settings) -> AppDocument {
        let mut doc = Document::new(
            PieceTable::with_index(self.source, self.index),
            self.encoding,
            self.line_ending.unwrap_or(settings.default_line_ending),
        );
        doc.read_only = self.file_size >= settings.read_only_threshold_bytes();
        doc
    }
}

/// A file being loaded on a background thread.
pub struct LoadJob {
    started: std::time::Instant,
    progress: Arc<AtomicU64>,
    total: u64,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Result<LoadedFile, FileError>>,
}

impl LoadJob {
    /// Starts loading `path`. `wake` is called from the worker whenever the
    /// UI should repaint (progress or completion).
    pub fn spawn<W>(path: PathBuf, options: LoadOptions, wake: W) -> Self
    where
        W: Fn() + Send + 'static,
    {
        let total = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let progress = Arc::new(AtomicU64::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let job =
            Self { started: std::time::Instant::now(), progress: Arc::clone(&progress), total, cancel: Arc::clone(&cancel), rx };
        std::thread::Builder::new()
            .name("usugami-load".into())
            .spawn(move || {
                let result = load(&path, options, &progress, &cancel, &wake);
                // The receiver is gone if the tab was closed meanwhile.
                let _ = tx.send(result);
                wake();
            })
            .expect("failed to spawn loader thread");
        job
    }

    /// Fraction of the work done, 0.0..=1.0.
    pub fn progress(&self) -> f32 {
        if self.total == 0 { 0.0 } else { (self.progress.load(Ordering::Relaxed) as f64 / self.total as f64).min(1.0) as f32 }
    }

    /// Time since loading started.
    pub fn elapsed(&self) -> std::time::Duration {
        self.started.elapsed()
    }

    pub fn total_bytes(&self) -> u64 {
        self.total
    }

    /// Returns the result once the worker has finished.
    pub fn poll(&self) -> Option<Result<LoadedFile, FileError>> {
        match self.rx.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(FileError::WorkerLost)),
        }
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Drop for LoadJob {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn load<W: Fn()>(
    path: &Path,
    options: LoadOptions,
    progress: &AtomicU64,
    cancel: &AtomicBool,
    wake: &W,
) -> Result<LoadedFile, FileError> {
    let file = File::open(path).map_err(io_err(path))?;
    let meta = file.metadata().map_err(io_err(path))?;
    if meta.is_dir() {
        return Err(FileError::IsDirectory(path.to_path_buf()));
    }
    let file_size = meta.len();

    let raw = if file_size > 0 && file_size >= options.mmap_threshold {
        FileSource::Mapped { map: map_file(&file).map_err(io_err(path))?, offset: 0 }
    } else {
        let mut bytes = Vec::with_capacity(file_size as usize);
        (&file).read_to_end(&mut bytes).map_err(io_err(path))?;
        FileSource::Memory(bytes)
    };

    let bytes = raw.as_ref();
    let encoding = options.encoding.unwrap_or_else(|| encoding::detect(&bytes[..bytes.len().min(SAMPLE_BYTES)]));
    let (source, lossy) = if encoding.is_utf8() {
        let bom = if bytes.starts_with(TextEncoding::Utf8Bom.bom()) { 3 } else { 0 };
        let source = match raw {
            FileSource::Mapped { map, .. } => FileSource::Mapped { map, offset: bom },
            FileSource::Memory(mut v) => {
                v.drain(..bom);
                FileSource::Memory(v)
            }
        };
        (source, false)
    } else {
        // Other encodings are converted to UTF-8 in memory once.
        let (text, lossy) = encoding::decode(bytes, encoding);
        (FileSource::Memory(text.into_bytes()), lossy)
    };

    let bytes = source.as_ref();
    let mut index = BlockLineIndex::new();
    let mut done = 0;
    while done < bytes.len() {
        if cancel.load(Ordering::Relaxed) {
            return Err(FileError::Cancelled);
        }
        let target = (done + INDEX_STEP).min(bytes.len());
        index.extend_to(bytes, target);
        done = target;
        progress.store(done as u64, Ordering::Relaxed);
        wake();
    }
    let line_ending = LineEnding::detect(&bytes[..bytes.len().min(SAMPLE_BYTES)]);
    Ok(LoadedFile { source, index, encoding, line_ending, file_size, lossy })
}

fn map_file(file: &File) -> io::Result<Mmap> {
    // SAFETY: the mapping is read-only. If another process truncates the
    // file while it is mapped, reads may fault (SIGBUS on Unix); Windows
    // prevents truncation of mapped files. This trade-off is what makes
    // opening multi-gigabyte files instant, and it is documented in the README.
    unsafe { Mmap::map(file) }
}

/// Information about a completed save.
#[derive(Debug, Clone, Copy, Default)]
pub struct SaveReport {
    /// Some characters could not be represented in the target encoding.
    pub unmappable_chars: bool,
}

/// Writes `doc` to `path` (in its current encoding) and marks it saved.
pub fn save_document(doc: &mut AppDocument, path: &Path) -> Result<SaveReport, FileError> {
    let tmp = temp_path_for(path);
    let result = write_temp(doc, path, &tmp);
    let (report, index) = match result {
        Ok(ok) => ok,
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
    };

    // A memory-mapped document must stop referencing the old file before it
    // is replaced (Windows refuses to replace a mapped file). Its content is
    // now identical to the temporary file, so map that one instead; the
    // mapping stays valid across the rename below.
    if doc.text().original().is_mapped() {
        match index {
            Some(index) => {
                let file = File::open(&tmp).map_err(io_err(&tmp))?;
                let map = map_file(&file).map_err(io_err(&tmp))?;
                let offset = doc.encoding.bom().len();
                doc.rebase(FileSource::Mapped { map, offset }, index);
            }
            None => {
                // Saved in another encoding: keep the UTF-8 content in memory.
                let bytes = doc.read(0..doc.len());
                let index = BlockLineIndex::build(&bytes);
                doc.rebase(FileSource::Memory(bytes), index);
            }
        }
    }

    fs::rename(&tmp, path).map_err(io_err(path))?;
    doc.mark_saved();
    Ok(report)
}

/// Writes the temp file. Returns the line index of the written UTF-8 content
/// (only for UTF-8 documents, where it is cheap to build while streaming).
fn write_temp(doc: &AppDocument, path: &Path, tmp: &Path) -> Result<(SaveReport, Option<BlockLineIndex>), FileError> {
    let file = File::create(tmp).map_err(io_err(tmp))?;
    let mut out = BufWriter::with_capacity(1024 * 1024, file);
    let mut report = SaveReport::default();
    let index = if doc.encoding.is_utf8() {
        out.write_all(doc.encoding.bom()).map_err(io_err(tmp))?;
        let mut builder = StreamingIndexBuilder::new();
        for chunk in doc.text().chunks(0..doc.len()) {
            out.write_all(chunk).map_err(io_err(tmp))?;
            builder.feed(chunk);
        }
        Some(builder.finish())
    } else {
        let text = doc.read(0..doc.len());
        let (bytes, unmappable) = encoding::encode(&String::from_utf8_lossy(&text), doc.encoding);
        report.unmappable_chars = unmappable;
        out.write_all(&bytes).map_err(io_err(tmp))?;
        None
    };
    let file = out.into_inner().map_err(|e| io_err(tmp)(e.into_error()))?;
    file.sync_all().map_err(io_err(tmp))?;
    drop(file);
    // Keep the permissions of the file being replaced (e.g. executable scripts).
    if let Ok(meta) = fs::metadata(path) {
        let _ = fs::set_permissions(tmp, meta.permissions());
    }
    Ok((report, index))
}

fn temp_path_for(path: &Path) -> PathBuf {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    path.with_file_name(format!(".{name}.usugami-tmp"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load_sync(path: &Path, threshold: u64) -> LoadedFile {
        let job = LoadJob::spawn(path.to_path_buf(), LoadOptions { mmap_threshold: threshold, encoding: None }, || {});
        loop {
            if let Some(result) = job.poll() {
                return result.unwrap();
            }
            std::thread::yield_now();
        }
    }

    #[test]
    fn load_edit_save_round_trip_memory_and_mapped() {
        let dir = tempfile::tempdir().unwrap();
        for threshold in [u64::MAX, 0] {
            let path = dir.path().join(format!("t{threshold}.txt"));
            fs::write(&path, b"\xEF\xBB\xBFline1\r\nline2\r\n").unwrap();
            let loaded = load_sync(&path, threshold);
            assert_eq!(loaded.source.is_mapped(), threshold == 0);
            assert_eq!(loaded.encoding, TextEncoding::Utf8Bom);
            assert_eq!(loaded.line_ending, Some(LineEnding::CrLf));
            let mut doc = loaded.into_document(&Settings::default());
            assert_eq!(doc.line_count(), 3);
            doc.set_caret(doc.len(), false);
            doc.insert_text("line3\n");
            save_document(&mut doc, &path).unwrap();
            assert!(!doc.is_modified());
            assert_eq!(fs::read(&path).unwrap(), b"\xEF\xBB\xBFline1\r\nline2\r\nline3\r\n");
            assert!(!temp_path_for(&path).exists());
            // The document still works after rebasing onto the saved file.
            assert_eq!(doc.line_count(), 4);
            doc.undo();
            assert_eq!(doc.text().to_vec(), b"line1\r\nline2\r\n");
            save_document(&mut doc, &path).unwrap();
            assert_eq!(fs::read(&path).unwrap(), b"\xEF\xBB\xBFline1\r\nline2\r\n");
        }
    }

    #[test]
    fn shift_jis_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sjis.txt");
        let (sjis, _) = encoding::encode("日本語のテキスト\n", TextEncoding::ShiftJis);
        fs::write(&path, &sjis).unwrap();
        let loaded = load_sync(&path, u64::MAX);
        assert_eq!(loaded.encoding, TextEncoding::ShiftJis);
        let mut doc = loaded.into_document(&Settings::default());
        assert_eq!(doc.text().to_vec(), "日本語のテキスト\n".as_bytes());
        doc.set_caret(0, false);
        doc.insert_text("新しい");
        let report = save_document(&mut doc, &path).unwrap();
        assert!(!report.unmappable_chars);
        let (expected, _) = encoding::encode("新しい日本語のテキスト\n", TextEncoding::ShiftJis);
        assert_eq!(fs::read(&path).unwrap(), expected);
    }

    #[test]
    fn large_files_open_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.log");
        fs::write(&path, vec![b'x'; 2 * 1024 * 1024]).unwrap();
        let settings = Settings { read_only_threshold_mb: 1, ..Settings::default() };
        let doc = load_sync(&path, 0).into_document(&settings);
        assert!(doc.read_only);
    }

    #[test]
    fn directories_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let job = LoadJob::spawn(dir.path().to_path_buf(), LoadOptions { mmap_threshold: 0, encoding: None }, || {});
        let result = loop {
            if let Some(r) = job.poll() {
                break r;
            }
        };
        assert!(matches!(result, Err(FileError::IsDirectory(_))));
    }
}
