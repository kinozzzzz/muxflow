use crate::windows::{self, Directory};
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    path::{Path, PathBuf},
};
pub(super) struct LocalOwnedDirectory {
    directory: Directory,
}
pub(super) struct EntryMetadata {
    pub(super) regular: bool,
    pub(super) symlink: bool,
    pub(super) owned: bool,
    pub(super) device: u64,
    pub(super) inode: u128,
}
pub(super) fn file_identity(file: &File) -> Result<(u64, u128), String> {
    let id = windows::identity(file)?;
    Ok((id.volume, u128::from_le_bytes(id.id)))
}
pub(super) fn clipboard_cache_path(home: &Path) -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("AppData/Local"))
        .join("dev.muxflow.desktop/clipboard")
}
impl LocalOwnedDirectory {
    pub(super) fn open_clipboard_cache(home: &Path) -> Result<Self, String> {
        let path = clipboard_cache_path(home);
        let parent = path.parent().unwrap();
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let _parent = Directory::open(parent)?;
        windows::secure_path(parent)?;
        match std::fs::create_dir(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.to_string()),
        }
        let directory = Directory::open(&path)?;
        windows::secure_path(&directory.path)?;
        Ok(Self { directory })
    }
    pub(super) fn current_namespace_matches(&self) -> bool {
        self.directory.identity().is_ok()
    }
    pub(super) fn create_private(&self, name: &OsStr) -> Result<File, String> {
        self.directory.create(name)
    }
    pub(super) fn open_readonly(&self, name: &OsStr) -> Result<File, String> {
        self.directory.open_file(name, true)
    }
    pub(super) fn entries(&self) -> Result<Vec<(OsString, EntryMetadata)>, String> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(&self.directory.path).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name();
            let Ok(file) = self.directory.open_file(&name, false) else {
                continue;
            };
            let (device, inode) = file_identity(&file)?;
            out.push((
                name,
                EntryMetadata {
                    regular: true,
                    symlink: false,
                    owned: windows::owned_by_current_user(&file)?,
                    device,
                    inode,
                },
            ));
        }
        Ok(out)
    }
    pub(super) fn unlink(&self, name: &OsStr) -> Result<(), String> {
        windows::delete_file(&self.directory.open_file(name, true)?)
    }
    pub(super) fn quarantine_and_delete(&self, _name: &OsStr, file: &File) -> Result<bool, String> {
        windows::delete_file(file)?;
        Ok(true)
    }
}
pub(super) fn lock_file(file: &File, exclusive: bool) -> Result<(), String> {
    if exclusive {
        file.try_lock()
    } else {
        file.try_lock_shared()
    }
    .map_err(|e| e.to_string())
}
pub(super) fn try_lock_file_exclusive(file: &File) -> Result<bool, String> {
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(std::fs::TryLockError::WouldBlock) => Ok(false),
        Err(std::fs::TryLockError::Error(e)) => Err(e.to_string()),
    }
}
