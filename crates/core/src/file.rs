use super::*;
pub(crate) mod publication;
use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
};

fn io_error(context: &str, error: std::io::Error) -> CalibrationError {
    fail(format!("{context}: {error}"))
}
fn open_source(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Match the C# workflow: allow readers while preventing cooperating writers/deletes.
        options.share_mode(0x00000001);
    }
    options
        .open(path)
        .map_err(|e| io_error("The source file could not be opened", e))
}
fn read_bounded(file: &mut File) -> Result<Vec<u8>> {
    if file
        .metadata()
        .map_err(|e| io_error("File metadata could not be read", e))?
        .len()
        > MAX_FILE_BYTES as u64
    {
        return Err(fail("File exceeds the 32 MiB size limit"));
    }
    let mut data = Vec::new();
    file.take((MAX_FILE_BYTES + 1) as u64)
        .read_to_end(&mut data)
        .map_err(|e| io_error("The file could not be read", e))?;
    if data.len() > MAX_FILE_BYTES {
        return Err(fail("File exceeds the 32 MiB size limit"));
    }
    Ok(data)
}
impl CalibrationDocument {
    pub fn load_file(path: impl AsRef<Path>) -> Result<Self> {
        let path = std::fs::canonicalize(path)
            .map_err(|e| io_error("The source path could not be resolved", e))?;
        let mut file = open_source(&path)?;
        let bytes = read_bounded(&mut file)?;
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let mut document = Self::load(&bytes, name)?;
        document.source_path = Some(path);
        Ok(document)
    }
}
impl CalibrationSession {
    pub fn export_file(&self, path: impl AsRef<Path>) -> Result<CalibrationExportReceipt> {
        let target = std::path::absolute(path)
            .map_err(|e| io_error("The export destination is invalid", e))?;
        let parent = target
            .parent()
            .ok_or_else(|| fail("Choose a new file destination"))?;
        let parent = std::fs::canonicalize(parent)
            .map_err(|e| io_error("The export directory could not be resolved", e))?;
        let name = target
            .file_name()
            .ok_or_else(|| fail("Choose a new file destination"))?;
        let target = parent.join(name);
        if let Some(source) = &self.document.source_path {
            #[cfg(windows)]
            let same = target
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&source.as_os_str().to_string_lossy());
            #[cfg(not(windows))]
            let same = target == *source;
            if same {
                return Err(fail(
                    "Choose a new destination path. The source file cannot be overwritten",
                ));
            }
        }
        // Includes dangling symlinks. The final publication primitive rechecks collisions atomically.
        if std::fs::symlink_metadata(&target).is_ok() {
            return Err(fail("Destination already exists. Choose a new file path"));
        }
        let bytes = self.build_export()?;
        let mut source = self
            .document
            .source_path
            .as_ref()
            .map(|p| open_source(p))
            .transpose()?;
        let mut check_source = || -> Result<()> {
            if let Some(file) = source.as_mut() {
                file.seek(SeekFrom::Start(0))
                    .map_err(|e| io_error("The source could not be checked", e))?;
                if parser::hash(&read_bounded(file)?) != self.document.source_hash {
                    return Err(fail(
                        "The original source file changed since loading. Reload before exporting",
                    ));
                }
                // Also check the current pathname on platforms where an open file can be replaced.
                let mut current = open_source(
                    self.document
                        .source_path
                        .as_ref()
                        .expect("file-backed source"),
                )?;
                if parser::hash(&read_bounded(&mut current)?) != self.document.source_hash {
                    return Err(fail(
                        "The original source file changed since loading. Reload before exporting",
                    ));
                }
            }
            Ok(())
        };
        check_source()?;
        let mut temporary = tempfile::Builder::new()
            .prefix(".ecuworkbench-")
            .suffix(".tmp")
            .disable_cleanup(true)
            .make_in(&parent, publication::create_stage)
            .map_err(|e| io_error("A sibling temporary export could not be created", e))?;
        let temporary_path = temporary.path().to_path_buf();
        let prepare = (|| -> Result<()> {
            temporary
                .write_all(&bytes)
                .map_err(|e| io_error("The temporary export could not be written", e))?;
            temporary
                .as_file_mut()
                .sync_all()
                .map_err(|e| io_error("The temporary export could not be flushed", e))?;
            temporary
                .as_file_mut()
                .seek(SeekFrom::Start(0))
                .map_err(|e| io_error("The temporary export could not be checked", e))?;
            let readback = read_bounded(temporary.as_file_mut())?;
            if bytes != readback {
                return Err(fail(
                    "Export disk readback did not match the prepared bytes",
                ));
            }
            self.verify_readback(&readback)?;
            check_source()?;
            Ok(())
        })();
        let detail = |error: CalibrationError| {
            fail(format!(
                "{error}. Final output was not published. Temporary file: {}",
                temporary_path.display()
            ))
        };
        prepare.map_err(detail)?;
        // Publish the verified open file, never a subsequently substituted staging pathname.
        // Automatic path cleanup is disabled so neither outcome deletes a replaced path.
        publication::publish(temporary.as_file(), &target)
            .map_err(|e| detail(io_error("Export publication was refused", e)))?;
        Ok(CalibrationExportReceipt {
            output_path: target,
            output_hash: parser::hash(&bytes),
            byte_count: bytes.len() as u64,
            change_count: self.staged.len(),
            readback_verified: true,
        })
    }
}
