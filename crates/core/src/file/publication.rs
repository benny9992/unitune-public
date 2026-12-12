//! Handle-bound publication: verified bytes and the published file are the same open object.
use std::{
    fs::{File, OpenOptions},
    io,
    path::Path,
};

pub(crate) fn create_stage(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            DELETE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
        };
        // DELETE permits rename through this held handle. No other handle may open it for
        // reading, writing or deletion while validation and publication are in progress.
        options
            .access_mode(FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE)
            .share_mode(0);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

#[cfg(windows)]
pub(crate) fn publish(file: &File, target: &Path) -> io::Result<()> {
    use std::{
        mem::{align_of, offset_of, size_of},
        os::windows::{ffi::OsStrExt, io::AsRawHandle},
        ptr,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_RENAME_INFO, FileRenameInfo, SetFileInformationByHandle,
    };
    let wide: Vec<u16> = target
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    if wide[..wide.len() - 1].contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Destination contains a NUL",
        ));
    }
    let name_bytes = (wide.len() - 1)
        .checked_mul(size_of::<u16>())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Destination is too long"))?;
    let buffer_bytes = (offset_of!(FILE_RENAME_INFO, FileName) + wide.len() * size_of::<u16>())
        .max(size_of::<FILE_RENAME_INFO>());
    let buffer_size: u32 = buffer_bytes
        .try_into()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Destination is too long"))?;
    // usize storage provides the native pointer alignment required by FILE_RENAME_INFO
    // on both Windows architectures; the flexible UTF-16 tail is included in the allocation.
    assert!(align_of::<usize>() >= align_of::<FILE_RENAME_INFO>());
    let mut storage = vec![0usize; buffer_bytes.div_ceil(size_of::<usize>())];
    let info = storage.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: storage is aligned, zeroed and large enough for the struct plus the entire
    // UTF-16 tail. The valid File handle and backing buffer remain alive for this
    // synchronous call. ReplaceIfExists=false makes a destination collision an error.
    let succeeded = unsafe {
        ptr::write(info, FILE_RENAME_INFO::default());
        (*info).Anonymous.ReplaceIfExists = false;
        (*info).RootDirectory = ptr::null_mut();
        (*info).FileNameLength = name_bytes as u32;
        ptr::copy_nonoverlapping(
            wide.as_ptr(),
            ptr::addr_of_mut!((*info).FileName).cast::<u16>(),
            wide.len(),
        );
        SetFileInformationByHandle(
            file.as_raw_handle().cast(),
            FileRenameInfo,
            info.cast(),
            buffer_size,
        )
    };
    if succeeded == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn publish(file: &File, target: &Path) -> io::Result<()> {
    use std::{
        ffi::CString,
        os::{fd::AsRawFd, unix::ffi::OsStrExt},
    };
    // Following this procfs descriptor symlink binds the link to the held verified file,
    // even if its staging pathname was renamed/replaced. If the original was unlinked
    // (link count zero), procfs is absent, or hard links are unsupported, fail closed.
    let descriptor =
        CString::new(format!("/proc/self/fd/{}", file.as_raw_fd())).expect("numeric fd path");
    let target = CString::new(target.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Destination contains a NUL"))?;
    // SAFETY: both paths are live NUL-terminated strings, descriptors/constants are
    // valid, and linkat does not retain the pointers. linkat never replaces a newpath.
    let result = unsafe {
        libc::linkat(
            libc::AT_FDCWD,
            descriptor.as_ptr(),
            libc::AT_FDCWD,
            target.as_ptr(),
            libc::AT_SYMLINK_FOLLOW,
        )
    };
    // Keep the staging name on Linux. A path-based unlink could delete somebody else's
    // replacement between an identity check and cleanup. No cleanup has that authority.
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) fn publish(_file: &File, _target: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Handle-bound no-overwrite export is implemented for Windows and Linux only",
    ))
}
