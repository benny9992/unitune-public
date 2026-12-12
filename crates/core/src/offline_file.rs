//! Immutable local inputs and exclusive, verified publication for offline ECU formats.
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
};

#[derive(Debug, Clone)]
pub struct SourceFile {
    pub path: PathBuf,
    pub sha256: String,
    /// Captured input bytes for the in-memory constructors. Explicitly empty for a streamed source.
    pub bytes: Vec<u8>,
    maximum: usize,
    identity: Option<(u64, u64)>,
    captured_path: PathBuf,
    byte_len: usize,
    streamed: bool,
}
fn identity(file: &File) -> Result<Option<(u64, u64)>, String> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the owned file handle and correctly initialized output live throughout this synchronous call.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle().cast(), &mut info) } == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(Some((
            u64::from(info.dwVolumeSerialNumber),
            (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        )))
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata().map_err(|e| e.to_string())?;
        Ok(Some((metadata.dev(), metadata.ino())))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = file;
        Ok(None)
    }
}
pub fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub fn ordinary_path(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    if path.components().any(|component|matches!(component,Component::Normal(name) if device_name(&name.to_string_lossy()))){return Err("Device names are not offline input or output files.".into());}
    if !path.is_absolute()
        || path.as_os_str().to_string_lossy().len() > 32768
        || path
            .as_os_str()
            .to_string_lossy()
            .replace('\\', "/")
            .starts_with("//")
        || path.as_os_str().to_string_lossy().contains('\0')
        || path
            .components()
            .any(|c| matches!(c,Component::Normal(s) if s.to_string_lossy().contains(':')))
    {
        return Err("Choose an absolute ordinary local filename.".into());
    }
    Ok(())
}
#[cfg(windows)]
fn device_name(value: &str) -> bool {
    let name = value
        .trim_end_matches([' ', '.'])
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    if matches!(
        name.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CLOCK$" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    for prefix in ["COM", "LPT"] {
        if let Some(suffix) = name.strip_prefix(prefix)
            && !suffix.is_empty()
            && (suffix.bytes().all(|b| b.is_ascii_digit()) || matches!(suffix, "¹" | "²" | "³"))
        {
            return true;
        }
    }
    false
}
fn locked(path: &Path) -> Result<File, String> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1);
    }
    let file = options
        .open(path)
        .map_err(|e| format!("Cannot open source {}: {e}", path.display()))?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("A source must be a regular file.".into());
    }
    Ok(file)
}
fn canonical_ordinary(path: &Path) -> Result<PathBuf, String> {
    let path = path.canonicalize().map_err(|e| e.to_string())?;
    #[cfg(windows)]
    let path = {
        let text = path.to_string_lossy();
        if let Some(normal) = text.strip_prefix(r"\\?\") {
            PathBuf::from(normal)
        } else {
            path
        }
    };
    ordinary_path(&path)?;
    Ok(path)
}
fn check_cancel(cancelled: &dyn Fn() -> bool) -> Result<(), String> {
    if cancelled() {
        Err("Offline operation cancelled before publication.".into())
    } else {
        Ok(())
    }
}
fn bounded(
    file: &mut File,
    maximum: usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<u8>, String> {
    check_cancel(cancelled)?;
    if file.metadata().map_err(|e| e.to_string())?.len() > maximum as u64 {
        return Err(format!("Source exceeds its {maximum}-byte format limit."));
    }
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 64 * 1024];
    loop {
        check_cancel(cancelled)?;
        let remaining = (maximum - bytes.len()).saturating_add(1).min(chunk.len());
        let count = file
            .read(&mut chunk[..remaining])
            .map_err(|e| e.to_string())?;
        if count == 0 {
            break;
        }
        if count > maximum - bytes.len() {
            return Err("Source grew beyond its format limit.".into());
        }
        bytes.extend_from_slice(&chunk[..count]);
    }
    if bytes.len() > maximum {
        return Err("Source grew beyond its format limit.".into());
    }
    Ok(bytes)
}
/// Hash every byte, retaining only one fixed-size read buffer. Check both the initial
/// length and the observed EOF: a growing/truncated input is not a trusted snapshot.
fn streamed_hash(
    file: &mut File,
    maximum: usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<(usize, String), String> {
    check_cancel(cancelled)?;
    let expected = file.metadata().map_err(|e| e.to_string())?.len();
    if expected > maximum as u64 {
        return Err(format!("Source exceeds its {maximum}-byte format limit."));
    }
    let mut digest = Sha256::new();
    let mut byte_len = 0_usize;
    let mut chunk = [0_u8; 64 * 1024];
    loop {
        check_cancel(cancelled)?;
        let count = file.read(&mut chunk).map_err(|e| e.to_string())?;
        if count == 0 {
            break;
        }
        byte_len = byte_len
            .checked_add(count)
            .filter(|length| *length <= maximum)
            .ok_or("Source grew beyond its format limit.")?;
        digest.update(&chunk[..count]);
    }
    check_cancel(cancelled)?;
    if byte_len as u64 != expected || file.metadata().map_err(|e| e.to_string())?.len() != expected
    {
        return Err("Source length changed while reading; reload before continuing.".into());
    }
    Ok((byte_len, format!("{:x}", digest.finalize())))
}
impl SourceFile {
    pub fn open(path: &Path, maximum: usize) -> Result<Self, String> {
        Self::open_with(path, maximum, &|| false)
    }
    pub fn open_with(
        path: &Path,
        maximum: usize,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, String> {
        check_cancel(cancelled)?;
        ordinary_path(path)?;
        let path = canonical_ordinary(path)?;
        let mut file = locked(&path)?;
        let identity = identity(&file)?;
        let bytes = bounded(&mut file, maximum, cancelled)?;
        Ok(Self {
            captured_path: path.clone(),
            path,
            sha256: hash(&bytes),
            byte_len: bytes.len(),
            bytes,
            maximum,
            identity,
            streamed: false,
        })
    }
    /// Snapshot a complete ordinary local input without retaining its contents in memory.
    /// The parser must use `reader_with`, which rechecks and holds the source read lock.
    pub fn open_streamed_with(
        path: &Path,
        maximum: usize,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, String> {
        check_cancel(cancelled)?;
        ordinary_path(path)?;
        let path = canonical_ordinary(path)?;
        let mut file = locked(&path)?;
        let identity = identity(&file)?;
        let (byte_len, sha256) = streamed_hash(&mut file, maximum, cancelled)?;
        Ok(Self {
            captured_path: path.clone(),
            path,
            sha256,
            bytes: Vec::new(),
            maximum,
            identity,
            byte_len,
            streamed: true,
        })
    }
    /// Exact captured file length, including when `bytes` is intentionally empty.
    pub fn byte_len(&self) -> usize {
        self.byte_len
    }
    pub fn is_streamed(&self) -> bool {
        self.streamed
    }
    /// Verify the complete source and return its locked handle at byte zero.
    pub fn reader_with(&self, cancelled: &dyn Fn() -> bool) -> Result<File, String> {
        self.checked_handle(cancelled)
    }
    fn checked_handle(&self, cancelled: &dyn Fn() -> bool) -> Result<File, String> {
        check_cancel(cancelled)?;
        ordinary_path(&self.path)?;
        if self.path != self.captured_path || canonical_ordinary(&self.path)? != self.captured_path
        {
            return Err("Original source path changed; reload before continuing.".into());
        }
        let mut file = locked(&self.path)?;
        let changed = || {
            format!(
                "Original source changed; reload before continuing: {}",
                self.path.display()
            )
        };
        if identity(&file)? != self.identity {
            return Err(changed());
        }
        let (byte_len, sha256) = streamed_hash(&mut file, self.maximum, cancelled)?;
        if byte_len != self.byte_len || sha256 != self.sha256 {
            return Err(changed());
        }
        file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        check_cancel(cancelled)?;
        if canonical_ordinary(&self.path)? != self.captured_path {
            return Err(format!(
                "Original source path changed; reload before continuing: {}",
                self.path.display()
            ));
        }
        Ok(file)
    }
    pub fn check(&self) -> Result<(), String> {
        self.check_with(&|| false)
    }
    pub fn check_with(&self, cancelled: &dyn Fn() -> bool) -> Result<(), String> {
        self.checked_handle(cancelled).map(drop)
    }
    pub fn same_identity(&self, other: &Self) -> bool {
        self.identity.is_some() && self.identity == other.identity
    }
}
#[derive(Debug, Clone)]
pub struct Receipt {
    pub path: PathBuf,
    pub sha256: String,
    pub bytes: usize,
    pub readback_verified: bool,
}
pub fn publish_new(path: &Path, bytes: &[u8], sources: &[SourceFile]) -> Result<Receipt, String> {
    publish_new_with(path, bytes, sources, &|| false)
}
pub fn publish_new_with(
    path: &Path,
    bytes: &[u8],
    sources: &[SourceFile],
    cancelled: &dyn Fn() -> bool,
) -> Result<Receipt, String> {
    check_cancel(cancelled)?;
    ordinary_path(path)?;
    if bytes.len() > 64 * 1024 * 1024 {
        return Err("Prepared output exceeds 64 MiB.".into());
    }
    let parent = canonical_ordinary(path.parent().ok_or("Choose a new output filename.")?)?;
    let target = parent.join(path.file_name().ok_or("Choose a filename.")?);
    ordinary_path(&target)?;
    if std::fs::symlink_metadata(&target).is_ok() {
        return Err("Destination already exists; choose a new filename.".into());
    }
    let held: Vec<File> = sources
        .iter()
        .map(|source| source.checked_handle(cancelled))
        .collect::<Result<_, _>>()?;
    let mut stage = tempfile::Builder::new()
        .prefix(".ecuworkbench-")
        .suffix(".tmp")
        .disable_cleanup(true)
        .make_in(&parent, crate::file::publication::create_stage)
        .map_err(|e| e.to_string())?;
    let staging_path = stage.path().to_path_buf();
    let detail = |e: String| {
        format!(
            "{e}; final output not published. Inspect staging file {}",
            staging_path.display()
        )
    };
    let preparation = (|| {
        stage
            .write_all(bytes)
            .and_then(|()| stage.as_file_mut().sync_all())
            .map_err(|e| e.to_string())?;
        stage
            .as_file_mut()
            .seek(SeekFrom::Start(0))
            .map_err(|e| e.to_string())?;
        if bounded(stage.as_file_mut(), 64 * 1024 * 1024, cancelled)? != bytes {
            return Err("Staging byte readback differs.".into());
        }
        for source in sources {
            source.check_with(cancelled)?;
        }
        Ok::<_, String>(())
    })();
    preparation.map_err(detail)?;
    check_cancel(cancelled)?;
    crate::file::publication::publish(stage.as_file(), &target).map_err(|e| {
        format!(
            "Publication refused: {e}; staging file {}",
            stage.path().display()
        )
    })?;
    drop(held);
    #[cfg(windows)]
    let target = {
        let text = target.to_string_lossy();
        if let Some(normal) = text.strip_prefix(r"\\?\") {
            PathBuf::from(normal)
        } else {
            target
        }
    };
    Ok(Receipt {
        path: target,
        sha256: hash(bytes),
        bytes: bytes.len(),
        readback_verified: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn verified_source_handle_starts_at_zero() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("SYNTHETIC-reader.bin");
        std::fs::write(&input, b"complete source").unwrap();
        let source = SourceFile::open(&input, 1024).unwrap();
        let mut reader = source.checked_handle(&|| false).unwrap();
        assert_eq!(reader.stream_position().unwrap(), 0);
        let mut readback = Vec::new();
        reader.read_to_end(&mut readback).unwrap();
        assert_eq!(readback, b"complete source");
    }
    #[test]
    fn cancellation_prevents_publication_before_the_commit_gate() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("SYNTHETIC-cancelled.txt");
        assert!(publish_new_with(&output, b"never publish", &[], &|| true).is_err());
        assert!(!output.exists());
    }
    #[test]
    fn cancellation_during_readback_prevents_final_output() {
        use std::cell::Cell;
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("SYNTHETIC-cancel-stage.txt");
        let checks = Cell::new(0);
        let cancelled = || {
            let next = checks.get() + 1;
            checks.set(next);
            next >= 4
        };
        assert!(publish_new_with(&output, b"candidate bytes", &[], &cancelled).is_err());
        assert!(!output.exists());
    }
    #[test]
    fn bounded_source_reads_observe_cancellation_between_chunks() {
        use std::cell::Cell;
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("SYNTHETIC-large.bin");
        let bytes = vec![17_u8; 512 * 1024];
        std::fs::write(&input, &bytes).unwrap();
        let checks = Cell::new(0);
        let cancelled = || {
            let next = checks.get() + 1;
            checks.set(next);
            next >= 4
        };
        assert!(SourceFile::open_with(&input, 1024 * 1024, &cancelled).is_err());
        assert_eq!(checks.get(), 4);
        assert_eq!(std::fs::read(input).unwrap(), bytes);
    }
    #[test]
    #[cfg(windows)]
    fn forward_slash_unc_is_rejected_before_filesystem_access() {
        assert!(ordinary_path(Path::new("//server/share/file.txt")).is_err());
        assert!(ordinary_path(Path::new("C:/source.txt\0hidden")).is_err());
    }
    #[test]
    #[cfg(windows)]
    fn dos_devices_are_rejected_lexically_without_opening_a_port() {
        for path in [
            "C:/COM1",
            "C:/folder/COM1.log",
            "C:/CONIN$",
            "C:/AUX.txt",
            "C:/LPT9.csv",
            "C:/COM¹.log",
        ] {
            assert!(
                ordinary_path(Path::new(path)).is_err(),
                "Device path accepted: {path}"
            );
        }
    }
    #[test]
    fn changed_sources_and_existing_outputs_never_publish() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("SYNTHETIC-source.txt");
        std::fs::write(&input, b"original").unwrap();
        let source = SourceFile::open(&input, 1024).unwrap();
        let target = dir.path().join("new.txt");
        std::fs::write(&input, b"changed").unwrap();
        assert!(publish_new(&target, b"candidate", std::slice::from_ref(&source)).is_err());
        assert!(!target.exists());
        std::fs::write(&input, b"original").unwrap();
        let receipt = publish_new(&target, b"candidate", std::slice::from_ref(&source)).unwrap();
        assert!(receipt.readback_verified);
        assert_eq!(std::fs::read(&target).unwrap(), b"candidate");
        assert!(publish_new(&target, b"replace", &[source]).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"candidate");
        assert_eq!(std::fs::read(&input).unwrap(), b"original");
    }
    #[test]
    fn source_bounds_and_nonordinary_paths_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("SYNTHETIC.bin");
        std::fs::write(&input, b"12345").unwrap();
        assert!(SourceFile::open(&input, 4).is_err());
        assert!(ordinary_path(Path::new("relative.txt")).is_err());
        #[cfg(windows)]
        assert!(ordinary_path(Path::new(r"C:\input.txt:stream")).is_err());
    }
}

#[cfg(test)]
#[path = "offline_file/streamed_tests.rs"]
mod streamed_tests;
