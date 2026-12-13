//! Per-user state permissions and atomic replacement across desktop platforms.
#[cfg(unix)]
use std::fs::OpenOptions;
use std::{fs, io::Write, path::Path};
pub(crate) fn home_dir() -> Option<std::ffi::OsString> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
    }
    #[cfg(unix)]
    {
        std::env::var_os("HOME")
    }
}
pub(crate) fn private_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    let parent = path.parent().ok_or("state file has no parent")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        let directory = crate::windows::Directory::open(parent)?;
        crate::windows::secure_path(&directory.path)?;
        let name = format!(".muxflow-{}.partial", uuid::Uuid::new_v4());
        let mut file = directory.create(std::ffi::OsStr::new(&name))?;
        let result = (|| {
            file.write_all(data)
                .and_then(|_| file.sync_all())
                .map_err(|e| e.to_string())?;
            let destination = directory.leaf(path.file_name().ok_or("state file has no name")?)?;
            crate::windows::rename_file(&file, &destination, true)
        })();
        if result.is_err() {
            let _ = crate::windows::delete_file(&file);
        }
        result
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))
            .map_err(|e| e.to_string())?;
        let temporary = path.with_extension(format!("{}.partial", uuid::Uuid::new_v4()));
        let result = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temporary)
                .map_err(|e| e.to_string())?;
            file.write_all(data)
                .and_then(|_| file.sync_all())
                .map_err(|e| e.to_string())?;
            fs::rename(&temporary, path).map_err(|e| e.to_string())
        })();
        if result.is_err() {
            let _ = fs::remove_file(temporary);
        }
        result
    }
}
#[cfg(windows)]
pub(crate) fn secure_file(file: &std::fs::File) -> Result<(), String> {
    crate::windows::private_file(file)
}
