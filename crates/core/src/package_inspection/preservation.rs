//! Exact original-byte custody. This is not a modified native package serializer.
use super::{PackageInspection, framing};
use crate::{
    Result, fail,
    offline_file::{Receipt, SourceFile, publish_new_with},
};
use std::path::Path;

#[derive(Clone, Debug)]
pub struct PreservedPackage {
    source: SourceFile,
    inspection: PackageInspection,
}
impl PreservedPackage {
    pub fn load_file(path: impl AsRef<Path>) -> Result<Self> {
        Self::load_file_with(path, &|| false)
    }
    pub fn load_file_with(path: impl AsRef<Path>, cancelled: &dyn Fn() -> bool) -> Result<Self> {
        let source =
            SourceFile::open_with(path.as_ref(), framing::MAX_BYTES, cancelled).map_err(fail)?;
        let inspection = PackageInspection::from_bytes_with(
            &source.bytes,
            source
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy(),
            cancelled,
        )?;
        source.check_with(cancelled).map_err(fail)?;
        Ok(Self { source, inspection })
    }
    pub fn inspection(&self) -> &PackageInspection {
        &self.inspection
    }
    pub fn source_bytes(&self) -> &[u8] {
        &self.source.bytes
    }
    pub fn source_path(&self) -> &Path {
        &self.source.path
    }
    pub fn check_source_with(&self, cancelled: &dyn Fn() -> bool) -> Result<()> {
        self.source.check_with(cancelled).map_err(fail)
    }
    /// Publishes the entire original representation unchanged, exclusively to a new file.
    /// Retains compression, unknown records, padding and metadata without reconstruction.
    pub fn export_unchanged_with(
        &self,
        path: &Path,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Receipt> {
        publish_new_with(
            path,
            &self.source.bytes,
            std::slice::from_ref(&self.source),
            cancelled,
        )
        .map_err(fail)
    }
}
