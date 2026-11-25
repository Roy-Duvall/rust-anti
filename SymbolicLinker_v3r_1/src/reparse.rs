//! Telling symbolic links apart from other reparse points.
//!
//! v3r_1 classified a destination with `file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT`
//! and deleted anything that matched when overwrite was enabled. That bit is also set on
//! junctions, volume mount points, OneDrive/cloud placeholders, WSL sockets and
//! AppExecLink stubs, so "overwrite existing symbolic links" could remove a mount point.
//!
//! Rust's own `FileType::is_symlink()` is no help here: std treats both
//! `IO_REPARSE_TAG_SYMLINK` and `IO_REPARSE_TAG_MOUNT_POINT` as symlinks, so a junction
//! reports `is_symlink() == true`. The reparse *tag* is the only reliable discriminator.

use std::path::Path;

/// A real symbolic link, the only reparse point this application may remove.
pub const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;
/// A junction or volume mount point. Never removed.
pub const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;

/// What kind of item sits at a path, without following links.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemKind {
    /// Nothing is there.
    Vacant,
    /// A real symbolic link (`IO_REPARSE_TAG_SYMLINK`).
    Symlink,
    /// A junction, mount point, cloud placeholder or other reparse point.
    ForeignReparsePoint {
        tag: u32,
    },
    RegularFile,
    Directory,
}

impl ItemKind {
    pub fn is_vacant(&self) -> bool {
        matches!(self, ItemKind::Vacant)
    }

    /// Only a confirmed symbolic link may ever be replaced.
    pub fn is_replaceable(&self) -> bool {
        matches!(self, ItemKind::Symlink)
    }

    pub fn describe(&self) -> String {
        match self {
            ItemKind::Vacant => "nothing".to_string(),
            ItemKind::Symlink => "a symbolic link".to_string(),
            ItemKind::ForeignReparsePoint { tag } if *tag == IO_REPARSE_TAG_MOUNT_POINT => {
                "a junction or volume mount point".to_string()
            }
            ItemKind::ForeignReparsePoint { tag } => {
                format!("a reparse point (tag {tag:#010x})")
            }
            ItemKind::RegularFile => "a regular file".to_string(),
            ItemKind::Directory => "a directory".to_string(),
        }
    }
}

/// Classifies `path` without following links.
///
/// A missing item is [`ItemKind::Vacant`]; any other I/O error is returned so the caller can
/// report it rather than mistaking an unreadable destination for an empty one.
pub fn classify(path: &Path) -> std::io::Result<ItemKind> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(ItemKind::Vacant),
        Err(err) => return Err(err),
    };

    if is_reparse_point(&metadata) {
        return Ok(match reparse_tag(path)? {
            Some(IO_REPARSE_TAG_SYMLINK) => ItemKind::Symlink,
            Some(tag) => ItemKind::ForeignReparsePoint { tag },
            // The attribute says reparse point but no tag could be read. Treat it as
            // foreign: refusing to touch an unknown item is always the safe default.
            None => ItemKind::ForeignReparsePoint { tag: 0 },
        });
    }

    Ok(if metadata.is_dir() {
        ItemKind::Directory
    } else {
        ItemKind::RegularFile
    })
}

#[cfg(windows)]
fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    metadata.is_symlink()
}

/// Reads the reparse tag of `path`, or `None` if it is not a reparse point.
///
/// Uses `FindFirstFileW`, which reports the tag in `dwReserved0` without opening a handle
/// to the item, so it cannot accidentally traverse the link or trigger a cloud-file
/// rehydration.
#[cfg(windows)]
pub fn reparse_tag(path: &Path) -> std::io::Result<Option<u32>> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        FindClose, FindFirstFileW, FILE_ATTRIBUTE_REPARSE_POINT, WIN32_FIND_DATAW,
    };

    // FindFirstFileW interprets these as wildcards, which would report a sibling's tag.
    if path
        .as_os_str()
        .encode_wide()
        .any(|c| c == b'*' as u16 || c == b'?' as u16)
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("path contains a wildcard character: {}", path.display()),
        ));
    }

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let mut data: WIN32_FIND_DATAW = std::mem::zeroed();
        let handle = FindFirstFileW(wide.as_ptr(), &mut data);
        if handle == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }
        FindClose(handle);

        Ok(
            if data.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
                None
            } else {
                Some(data.dwReserved0)
            },
        )
    }
}

#[cfg(not(windows))]
pub fn reparse_tag(path: &Path) -> std::io::Result<Option<u32>> {
    Ok(if path.symlink_metadata()?.is_symlink() {
        Some(IO_REPARSE_TAG_SYMLINK)
    } else {
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{create_junction, symlinks_available, tempdir};

    #[test]
    fn vacant_path_is_vacant() {
        let dir = tempdir();
        assert_eq!(
            classify(&dir.path().join("nope")).unwrap(),
            ItemKind::Vacant
        );
    }

    #[test]
    fn regular_file_and_directory_are_classified() {
        let dir = tempdir();
        let file = dir.path().join("file.txt");
        std::fs::write(&file, "x").unwrap();
        let subdir = dir.path().join("sub");
        std::fs::create_dir(&subdir).unwrap();

        assert_eq!(classify(&file).unwrap(), ItemKind::RegularFile);
        assert_eq!(classify(&subdir).unwrap(), ItemKind::Directory);
        assert!(!classify(&file).unwrap().is_replaceable());
        assert!(!classify(&subdir).unwrap().is_replaceable());
    }

    #[test]
    fn symlink_is_classified_as_symlink() {
        if !symlinks_available() {
            return;
        }
        let dir = tempdir();
        let target = dir.path().join("target.txt");
        std::fs::write(&target, "x").unwrap();
        let link = dir.path().join("link.txt");
        std::os::windows::fs::symlink_file(&target, &link).unwrap();

        assert_eq!(classify(&link).unwrap(), ItemKind::Symlink);
        assert!(classify(&link).unwrap().is_replaceable());
        assert_eq!(reparse_tag(&link).unwrap(), Some(IO_REPARSE_TAG_SYMLINK));
    }

    #[test]
    fn junction_is_not_a_symlink() {
        let dir = tempdir();
        let target = dir.path().join("target");
        std::fs::create_dir(&target).unwrap();
        let junction = dir.path().join("junction");
        if !create_junction(&junction, &target) {
            return;
        }

        // std cannot tell these apart; this is exactly the bug the module exists to fix.
        assert!(
            std::fs::symlink_metadata(&junction).unwrap().is_symlink(),
            "precondition: std reports a junction as a symlink"
        );

        let kind = classify(&junction).unwrap();
        assert_eq!(
            kind,
            ItemKind::ForeignReparsePoint {
                tag: IO_REPARSE_TAG_MOUNT_POINT
            }
        );
        assert!(
            !kind.is_replaceable(),
            "a junction must never be replaceable"
        );
        assert!(kind.describe().contains("junction"));
    }

    #[test]
    fn wildcards_are_rejected_rather_than_matching_a_sibling() {
        let dir = tempdir();
        std::fs::write(dir.path().join("real.txt"), "x").unwrap();
        assert!(reparse_tag(&dir.path().join("*.txt")).is_err());
    }
}
