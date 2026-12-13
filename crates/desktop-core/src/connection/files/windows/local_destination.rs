//! Windows publication uses pinned directory and file handles. An overwrite
//! keeps its previous inode under a journalled backup until the new complete
//! file is published; recovery never removes a name based only on spelling.
use super::download_manager::DownloadCollisionPolicy;
use crate::windows::{self, Directory, FileIdentity};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    ffi::OsStr,
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tmux_agent_protocol::{PublicationOutcome, PublishFailure, PublishResult, Published};
use uuid::Uuid;

#[derive(Default)]
pub(super) struct DestinationReservations {
    entries: Mutex<HashMap<(FileIdentity, String), PathBuf>>,
}
impl DestinationReservations {
    pub(super) fn contains_display_path(&self, path: &Path) -> bool {
        let path = path.to_string_lossy().to_uppercase();
        self.entries
            .lock()
            .unwrap()
            .values()
            .any(|v| v.to_string_lossy().to_uppercase() == path)
    }
    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.lock().unwrap().len()
    }
}
pub(super) struct ReservedDestination {
    directory: Directory,
    final_name: String,
    final_display: PathBuf,
    original: Option<File>,
    original_id: Option<FileIdentity>,
    reservations: Arc<DestinationReservations>,
    key: (FileIdentity, String),
}
impl Drop for ReservedDestination {
    fn drop(&mut self) {
        self.reservations.entries.lock().unwrap().remove(&self.key);
    }
}
impl ReservedDestination {
    pub(super) fn reserve(
        path: &Path,
        collision: DownloadCollisionPolicy,
        reservations: Arc<DestinationReservations>,
    ) -> Result<Self, String> {
        let parent = path.parent().ok_or("download has no parent")?;
        let directory = Directory::open(parent)?;
        recover(&directory)?;
        let requested = path.file_name().ok_or("download has no filename")?;
        windows::validate_leaf(requested)?;
        let parent_id = directory.identity()?;
        let mut entries = reservations.entries.lock().unwrap();
        let key_for = |name: &OsStr| (parent_id, name.to_string_lossy().to_uppercase());
        let occupied = |name: &OsStr| -> Result<bool, String> {
            if entries.contains_key(&key_for(name)) {
                return Ok(true);
            }
            match std::fs::symlink_metadata(directory.leaf(name)?) {
                Ok(_) => Ok(true),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
                Err(e) => Err(e.to_string()),
            }
        };
        let name = match collision {
            DownloadCollisionPolicy::Rename => {
                super::download_naming::first_free_name(requested, 255, occupied)?
            }
            DownloadCollisionPolicy::Fail if occupied(requested)? => {
                return Err("destination already exists or is reserved".into());
            }
            _ => requested.to_owned(),
        };
        let key = key_for(&name);
        if entries.contains_key(&key) {
            return Err("destination is reserved by another download".into());
        }
        let final_path = directory.leaf(&name)?;
        let original = match std::fs::symlink_metadata(&final_path) {
            Ok(_) if matches!(collision, DownloadCollisionPolicy::OverwriteConfirmed) => {
                Some(directory.open_file(&name, true)?)
            }
            Ok(_) => return Err("destination already exists".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.to_string()),
        };
        let original_id = original.as_ref().map(windows::identity).transpose()?;
        entries.insert(key.clone(), parent.join(&name));
        drop(entries);
        Ok(Self {
            directory,
            final_name: name.to_str().ok_or("invalid filename")?.into(),
            final_display: parent.join(name),
            original,
            original_id,
            reservations,
            key,
        })
    }
}
pub(super) struct PreparedDestination {
    reserved: Arc<ReservedDestination>,
    id: Uuid,
    partial: Mutex<Option<File>>,
}
#[derive(Serialize, Deserialize)]
struct Journal {
    id: Uuid,
    final_name: String,
    new_id: FileIdentity,
    old_id: Option<FileIdentity>,
}
fn partial_name(id: Uuid) -> String {
    format!(".tmux-agent-download-{id}.partial")
}
fn backup_name(id: Uuid) -> String {
    format!(".tmux-agent-download-{id}.previous")
}
fn journal_name(id: Uuid) -> String {
    format!(".tmux-agent-download-transaction-{id}.json")
}
fn failure(message: String, outcome: PublicationOutcome) -> PublishFailure {
    PublishFailure { message, outcome }
}
fn not_published(message: String) -> PublishFailure {
    failure(message, PublicationOutcome::NotPublished)
}
impl PreparedDestination {
    #[cfg(test)]
    pub(super) fn open(path: &Path, collision: DownloadCollisionPolicy) -> Result<Self, String> {
        Self::prepare(Arc::new(ReservedDestination::reserve(
            path,
            collision,
            Arc::default(),
        )?))
    }
    pub(super) fn prepare(reserved: Arc<ReservedDestination>) -> Result<Self, String> {
        Ok(Self {
            reserved,
            id: Uuid::new_v4(),
            partial: Mutex::new(None),
        })
    }
    pub(super) fn final_path(&self) -> &Path {
        &self.reserved.final_display
    }
    pub(super) fn ensure_available(&self, required: u64) -> Result<(), String> {
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let path = windows::wide(self.reserved.directory.path.as_os_str())?;
        let mut available = 0;
        if unsafe {
            GetDiskFreeSpaceExW(
                path.as_ptr(),
                &mut available,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error().to_string());
        }
        if available < required {
            return Err("insufficient disk space for download".into());
        }
        Ok(())
    }
    pub(super) fn create_partial(&self) -> Result<File, String> {
        let mut slot = self.partial.lock().unwrap();
        if slot.is_some() {
            return Err("download partial already exists".into());
        }
        let file = self
            .reserved
            .directory
            .create(OsStr::new(&partial_name(self.id)))?;
        let output = file.try_clone().map_err(|e| e.to_string())?;
        *slot = Some(file);
        Ok(output)
    }
    pub(super) fn cleanup_partial(&self) -> Result<(), String> {
        // Only the original open handle can be deleted. A successful publish
        // takes it out of this slot before callers can attempt cleanup.
        if let Some(file) = self.partial.lock().unwrap().take() {
            windows::delete_file(&file)?;
        }
        Ok(())
    }
    pub(super) fn publish(&self) -> PublishResult<()> {
        let directory = &self.reserved.directory;
        let mut slot = self.partial.lock().unwrap();
        let file = slot
            .as_ref()
            .ok_or_else(|| not_published("download partial is unavailable".into()))?;
        file.sync_all().map_err(|e| not_published(e.to_string()))?;
        let record = Journal {
            id: self.id,
            final_name: self.reserved.final_name.clone(),
            new_id: windows::identity(file).map_err(not_published)?,
            old_id: self.reserved.original_id,
        };
        let mut journal = directory
            .create(OsStr::new(&journal_name(self.id)))
            .map_err(not_published)?;
        let bytes = serde_json::to_vec(&record).map_err(|e| not_published(e.to_string()))?;
        journal
            .write_all(&bytes)
            .and_then(|_| journal.sync_all())
            .map_err(|e| not_published(e.to_string()))?;
        let backup = directory.path.join(backup_name(self.id));
        if let Some(original) = &self.reserved.original {
            if let Err(error) = windows::rename_file(original, &backup, false) {
                let _ = windows::delete_file(&journal);
                return Err(not_published(error));
            }
        }
        let final_path = directory.path.join(&record.final_name);
        if let Err(error) = windows::rename_file(file, &final_path, false) {
            if let Some(original) = &self.reserved.original {
                if let Err(restore) = windows::rename_file(original, &final_path, false) {
                    // Preserve all handles/files and the durable journal for
                    // recovery; cleanup must not delete an uncertain result.
                    slot.take();
                    return Err(failure(
                        format!(
                            "{error}; previous file retained at {}: {restore}",
                            backup.display()
                        ),
                        PublicationOutcome::Unknown,
                    ));
                }
            }
            let _ = windows::delete_file(&journal);
            return Err(not_published(error));
        }
        slot.take();
        let mut errors = Vec::new();
        if let Some(original) = &self.reserved.original {
            if let Err(e) = windows::delete_file(original) {
                errors.push(e);
            }
        }
        if errors.is_empty() {
            if let Err(e) = windows::delete_file(&journal) {
                errors.push(e);
            }
        }
        Ok(Published {
            value: (),
            cleanup_error: (!errors.is_empty()).then(|| errors.join("; ")),
        })
    }
}

fn open_identity(
    directory: &Directory,
    name: &str,
) -> Result<Option<(File, FileIdentity)>, String> {
    match std::fs::symlink_metadata(directory.leaf(OsStr::new(name))?) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
        Ok(_) => {
            let file = directory.open_file(OsStr::new(name), true)?;
            let id = windows::identity(&file)?;
            Ok(Some((file, id)))
        }
    }
}
fn recover(directory: &Directory) -> Result<(), String> {
    for entry in std::fs::read_dir(&directory.path).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        let text = name.to_string_lossy();
        let Some(id) = text
            .strip_prefix(".tmux-agent-download-transaction-")
            .and_then(|s| s.strip_suffix(".json"))
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            continue;
        };
        // An active transaction denies DELETE sharing. Skip it rather than
        // racing its writer; stale journals can be opened after process exit.
        let Ok(mut journal) = directory.open_file(&name, true) else {
            continue;
        };
        let mut bytes = Vec::new();
        (&mut journal)
            .take(16385)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() > 16384 {
            return Err("oversized download recovery journal".into());
        }
        let record: Journal = serde_json::from_slice(&bytes)
            .map_err(|e| format!("invalid download recovery journal: {e}"))?;
        if record.id != id {
            return Err("download journal identity mismatch".into());
        }
        windows::validate_leaf(OsStr::new(&record.final_name))?;
        let final_entry = open_identity(directory, &record.final_name)?;
        let partial = open_identity(directory, &partial_name(id))?;
        let backup = open_identity(directory, &backup_name(id))?;
        // Check every owned inode before changing any entry.
        if partial.as_ref().is_some_and(|(_, id)| *id != record.new_id)
            || backup
                .as_ref()
                .is_some_and(|(_, id)| Some(*id) != record.old_id)
        {
            return Err(
                "download recovery found a substituted file; retained for inspection".into(),
            );
        }
        match final_entry.as_ref().map(|(_, id)| *id) {
            Some(actual) if actual == record.new_id => {
                if let Some((file, _)) = backup {
                    windows::delete_file(&file)?;
                }
            }
            None => {
                if let Some((file, _)) = backup {
                    windows::rename_file(&file, &directory.path.join(&record.final_name), false)?;
                }
            }
            Some(actual) if Some(actual) == record.old_id && backup.is_none() => {}
            _ => {
                return Err(
                    "download recovery destination changed; original and journal retained".into(),
                );
            }
        }
        if let Some((file, _)) = partial {
            windows::delete_file(&file)?;
        }
        windows::delete_file(&journal)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn publish_collision_and_overwrite_preserve_complete_bytes() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("中文.txt");
        std::fs::write(&path, b"old").unwrap();
        assert!(PreparedDestination::open(&path, DownloadCollisionPolicy::Fail).is_err());
        let d =
            PreparedDestination::open(&path, DownloadCollisionPolicy::OverwriteConfirmed).unwrap();
        let mut file = d.create_partial().unwrap();
        file.write_all(b"complete new").unwrap();
        drop(file);
        d.publish().unwrap();
        d.cleanup_partial().unwrap();
        drop(d);
        assert_eq!(std::fs::read(path).unwrap(), b"complete new");
    }
    #[test]
    fn case_alias_reservations_and_cancellation() {
        let root = tempfile::tempdir().unwrap();
        let reservations = Arc::default();
        let first = ReservedDestination::reserve(
            &root.path().join("File.txt"),
            DownloadCollisionPolicy::Fail,
            Arc::clone(&reservations),
        )
        .unwrap();
        assert!(
            ReservedDestination::reserve(
                &root.path().join("file.txt"),
                DownloadCollisionPolicy::Fail,
                Arc::clone(&reservations)
            )
            .is_err()
        );
        let d = PreparedDestination::prepare(Arc::new(first)).unwrap();
        drop(d.create_partial().unwrap());
        d.cleanup_partial().unwrap();
        assert!(!root.path().join("File.txt").exists());
        drop(d);
        assert_eq!(reservations.len(), 0);
    }

    #[test]
    fn renamed_destination_is_reserved_under_its_selected_name() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("report.txt");
        std::fs::write(&path, b"existing").unwrap();
        let reservations = Arc::default();
        let reserved = ReservedDestination::reserve(
            &path,
            DownloadCollisionPolicy::Rename,
            Arc::clone(&reservations),
        )
        .unwrap();
        assert_ne!(reserved.final_display, path);
        assert!(reservations.contains_display_path(&reserved.final_display));
        assert!(!reservations.contains_display_path(&path));
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;
    #[test]
    fn interrupted_overwrite_restores_original_from_pinned_backup() {
        let root = tempfile::tempdir().unwrap();
        let directory = Directory::open(root.path()).unwrap();
        let id = Uuid::new_v4();
        let mut old = directory.create(OsStr::new("final.txt")).unwrap();
        old.write_all(b"old").unwrap();
        let partial = directory.create(OsStr::new(&partial_name(id))).unwrap();
        let record = Journal {
            id,
            final_name: "final.txt".into(),
            new_id: windows::identity(&partial).unwrap(),
            old_id: Some(windows::identity(&old).unwrap()),
        };
        let mut journal = directory.create(OsStr::new(&journal_name(id))).unwrap();
        journal
            .write_all(&serde_json::to_vec(&record).unwrap())
            .unwrap();
        journal.sync_all().unwrap();
        windows::rename_file(&old, &directory.path.join(backup_name(id)), false).unwrap();
        drop((old, partial, journal));
        recover(&directory).unwrap();
        assert_eq!(
            std::fs::read(root.path().join("final.txt")).unwrap(),
            b"old"
        );
        assert!(!root.path().join(journal_name(id)).exists());
    }
    #[test]
    fn foreign_destination_during_recovery_is_never_overwritten() {
        let root = tempfile::tempdir().unwrap();
        let directory = Directory::open(root.path()).unwrap();
        let id = Uuid::new_v4();
        let old = directory.create(OsStr::new(&backup_name(id))).unwrap();
        let partial = directory.create(OsStr::new(&partial_name(id))).unwrap();
        let record = Journal {
            id,
            final_name: "final.txt".into(),
            new_id: windows::identity(&partial).unwrap(),
            old_id: Some(windows::identity(&old).unwrap()),
        };
        let mut journal = directory.create(OsStr::new(&journal_name(id))).unwrap();
        journal
            .write_all(&serde_json::to_vec(&record).unwrap())
            .unwrap();
        drop((old, partial, journal));
        std::fs::write(root.path().join("final.txt"), b"foreign").unwrap();
        assert!(recover(&directory).is_err());
        assert_eq!(
            std::fs::read(root.path().join("final.txt")).unwrap(),
            b"foreign"
        );
        assert!(root.path().join(backup_name(id)).exists());
    }
}

impl Drop for PreparedDestination {
    fn drop(&mut self) {
        let _ = self.cleanup_partial();
    }
}
