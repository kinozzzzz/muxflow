//! Windows kernel primitives shared by transport and local persistence.
use std::{
    ffi::{OsStr, OsString},
    fs::{File, OpenOptions},
    io,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Component, Path, PathBuf},
    sync::OnceLock,
};
use windows_sys::Win32::{
    Foundation::*,
    Storage::FileSystem::*,
    System::{JobObjects::*, Threading::*},
};

pub(crate) fn wide(value: &OsStr) -> Result<Vec<u16>, String> {
    let mut value: Vec<_> = value.encode_wide().collect();
    if value.contains(&0) {
        return Err("path contains NUL".into());
    }
    value.push(0);
    Ok(value)
}

/// Assign the application itself before spawning SSH: children inherit job
/// membership at creation, so ProxyJump descendants cannot escape a spawn /
/// AssignProcessToJobObject race. The non-inheritable handle lives until exit.
pub(crate) fn ensure_process_job() -> Result<(), String> {
    static JOB: OnceLock<Result<OwnedHandle, String>> = OnceLock::new();
    JOB.get_or_init(|| unsafe {
        let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if handle.is_null() {
            return Err(io::Error::last_os_error().to_string());
        }
        let handle = OwnedHandle::from_raw_handle(handle);
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
        if SetInformationJobObject(
            handle.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of_val(&limits) as u32,
        ) == 0
        {
            return Err(io::Error::last_os_error().to_string());
        }
        if AssignProcessToJobObject(handle.as_raw_handle(), GetCurrentProcess()) == 0 {
            return Err(format!(
                "cannot establish SSH process lifetime: {}",
                io::Error::last_os_error()
            ));
        }
        Ok(handle)
    })
    .as_ref()
    .map(|_| ())
    .map_err(Clone::clone)
}

#[derive(Debug)]
pub(crate) struct ProcessHandle(OwnedHandle, Option<ArcJob>);
impl ProcessHandle {
    pub(crate) fn open(pid: u32) -> Result<Self, String> {
        let h = unsafe {
            OpenProcess(
                PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                pid,
            )
        };
        if h.is_null() {
            return Err(io::Error::last_os_error().to_string());
        }
        Ok(Self(
            unsafe { OwnedHandle::from_raw_handle(h) },
            child_jobs().lock().unwrap().get(&pid).cloned(),
        ))
    }
    pub(crate) fn terminate(&self) {
        unsafe {
            if let Some(job) = &self.1 {
                TerminateJobObject(job.as_raw_handle(), 1);
            } else {
                TerminateProcess(self.0.as_raw_handle(), 1);
            }
        }
    }
}

pub(crate) fn validate_leaf(name: &OsStr) -> Result<(), String> {
    let name = name.to_str().ok_or("filename is not valid Unicode")?;
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.ends_with(['.', ' '])
        || name.chars().any(|c| c < ' ' || "<>:\"/\\|?*".contains(c))
        || name.encode_utf16().count() > 255
    {
        return Err("unsafe Windows filename".into());
    }
    let base = name.split('.').next().unwrap().trim_end().to_uppercase();
    if matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|p| {
        base.strip_prefix(p).is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    }) {
        return Err("reserved Windows device name".into());
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
pub(crate) struct FileIdentity {
    pub(crate) volume: u64,
    pub(crate) id: [u8; 16],
}
pub(crate) fn identity(file: &File) -> Result<FileIdentity, String> {
    let mut info: FILE_ID_INFO = unsafe { std::mem::zeroed() };
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&mut info as *mut FILE_ID_INFO).cast(),
            std::mem::size_of_val(&info) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().to_string());
    }
    Ok(FileIdentity {
        volume: info.VolumeSerialNumber,
        id: info.FileId.Identifier,
    })
}
fn checked(file: File, directory: bool) -> Result<File, String> {
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || metadata.is_dir() != directory
        || (!directory && !metadata.is_file())
    {
        return Err("reparse points and non-regular files are not allowed".into());
    }
    Ok(file)
}

/// Locks every ancestor against rename/delete while path-based Win32 calls
/// execute. No canonicalize-before-open race and no traversal of junctions.
pub(crate) struct Directory {
    pub(crate) path: PathBuf,
    handles: Vec<File>,
}
impl Directory {
    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        if !path.is_absolute() {
            return Err("directory must be absolute".into());
        }
        let mut current = PathBuf::new();
        let mut handles = Vec::new();
        for part in path.components() {
            match part {
                Component::Prefix(prefix) => {
                    use std::path::Prefix;
                    if !matches!(
                        prefix.kind(),
                        Prefix::Disk(_)
                            | Prefix::VerbatimDisk(_)
                            | Prefix::UNC(_, _)
                            | Prefix::VerbatimUNC(_, _)
                    ) {
                        return Err("unsupported Windows path namespace".into());
                    }
                    current.push(part.as_os_str());
                    continue;
                }
                Component::RootDir => current.push(part.as_os_str()),
                Component::Normal(leaf) => {
                    validate_leaf(leaf)?;
                    current.push(leaf);
                }
                _ => return Err("directory contains a traversal component".into()),
            }
            let file = OpenOptions::new()
                // Attribute-only handles do not participate in sharing checks.
                // Request directory access so omitting SHARE_DELETE pins it.
                .access_mode(FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&current)
                .map_err(|e| format!("cannot pin directory {}: {e}", current.display()))?;
            handles.push(checked(file, true)?);
        }
        if handles.is_empty() {
            return Err("directory has no root".into());
        }
        // Use the kernel's normalized, extended-length spelling (including UNC).
        let path = final_path(handles.last().unwrap())?;
        Ok(Self { path, handles })
    }
    pub(crate) fn identity(&self) -> Result<FileIdentity, String> {
        identity(self.handles.last().unwrap())
    }
    pub(crate) fn leaf(&self, name: &OsStr) -> Result<PathBuf, String> {
        validate_leaf(name)?;
        Ok(self.path.join(name))
    }
    pub(crate) fn create(&self, name: &OsStr) -> Result<File, String> {
        let path = wide(self.leaf(name)?.as_os_str())?;
        let security = private_security_descriptor()?;
        let attributes = windows_sys::Win32::Security::SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<windows_sys::Win32::Security::SECURITY_ATTRIBUTES>()
                as u32,
            lpSecurityDescriptor: security.0,
            bInheritHandle: 0,
        };
        // Install the DACL at creation: an inherited, readable ACL followed by
        // SetSecurityInfo would let another user retain a handle in between.
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE | DELETE | READ_CONTROL | WRITE_DAC,
                FILE_SHARE_READ,
                &attributes,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error().to_string());
        }
        checked(unsafe { File::from_raw_handle(handle) }, false)
    }
    pub(crate) fn open_file(&self, name: &OsStr, delete: bool) -> Result<File, String> {
        let access = GENERIC_READ | if delete { DELETE } else { 0 };
        let file = OpenOptions::new()
            .access_mode(access)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.leaf(name)?)
            .map_err(|e| e.to_string())?;
        checked(file, false)
    }
}
pub(crate) fn final_path(file: &File) -> Result<PathBuf, String> {
    let mut buffer = vec![0u16; 32768];
    let n = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            0,
        )
    } as usize;
    if n == 0 || n >= buffer.len() {
        return Err(io::Error::last_os_error().to_string());
    }
    Ok(PathBuf::from(OsString::from_wide(&buffer[..n])))
}

/// Rename the exact open file, never a path that could have been substituted.
pub(crate) fn rename_file(file: &File, destination: &Path, replace: bool) -> Result<(), String> {
    let name = wide(destination.as_os_str())?;
    let bytes = (name.len() - 1) * 2;
    let offset = std::mem::offset_of!(FILE_RENAME_INFO, FileName);
    // Keep a terminating NUL in the allocation even when the UTF-16 name ends
    // exactly on an allocation boundary. FileNameLength excludes that NUL.
    let size = offset + name.len() * 2;
    let mut storage = vec![0u64; size.div_ceil(8)];
    let info = storage.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    unsafe {
        (*info).Anonymous.ReplaceIfExists = replace;
        (*info).RootDirectory = std::ptr::null_mut();
        (*info).FileNameLength = bytes as u32;
        std::ptr::copy_nonoverlapping(name.as_ptr(), (*info).FileName.as_mut_ptr(), name.len());
        if SetFileInformationByHandle(
            file.as_raw_handle(),
            FileRenameInfo,
            info.cast(),
            size as u32,
        ) == 0
        {
            return Err(io::Error::last_os_error().to_string());
        }
    }
    Ok(())
}
pub(crate) fn delete_file(file: &File) -> Result<(), String> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&info as *const FILE_DISPOSITION_INFO).cast(),
            std::mem::size_of_val(&info) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().to_string());
    }
    Ok(())
}

/// Protected DACL granting the current user and SYSTEM full access. Construct
/// it from the process token, never from environment variables or a shell.
struct PrivateSecurity(*mut std::ffi::c_void);
impl Drop for PrivateSecurity {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.0);
        }
    }
}
fn private_security_descriptor() -> Result<PrivateSecurity, String> {
    use windows_sys::Win32::Security::{Authorization::*, *};
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error().to_string());
        }
        let token = OwnedHandle::from_raw_handle(token);
        let mut needed = 0;
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            std::ptr::null_mut(),
            0,
            &mut needed,
        );
        let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
        if GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            needed,
            &mut needed,
        ) == 0
        {
            return Err(io::Error::last_os_error().to_string());
        }
        let user = &*(buffer.as_ptr().cast::<TOKEN_USER>());
        let mut sid_text = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut sid_text) == 0 {
            return Err(io::Error::last_os_error().to_string());
        }
        let mut length = 0;
        while *sid_text.add(length) != 0 {
            length += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(sid_text, length));
        LocalFree(sid_text.cast());
        let sddl = wide(OsStr::new(&format!(
            "O:{sid}D:P(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)"
        )))?;
        let mut sd = std::ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut sd,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error().to_string());
        }
        Ok(PrivateSecurity(sd))
    }
}
pub(crate) fn private_file(file: &File) -> Result<(), String> {
    use windows_sys::Win32::Security::{Authorization::*, *};
    let security = private_security_descriptor()?;
    unsafe {
        let sd = security.0;
        let mut present = 0;
        let mut defaulted = 0;
        let mut acl = std::ptr::null_mut();
        let got = GetSecurityDescriptorDacl(sd, &mut present, &mut acl, &mut defaulted);
        let result = if got != 0 {
            SetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                acl,
                std::ptr::null_mut(),
            )
        } else {
            GetLastError()
        };
        if result != 0 {
            return Err(io::Error::from_raw_os_error(result as i32).to_string());
        }
    }
    Ok(())
}
pub(crate) fn secure_path(path: &Path) -> Result<(), String> {
    let file = OpenOptions::new()
        .access_mode(READ_CONTROL | WRITE_DAC)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|e| e.to_string())?;
    if file
        .metadata()
        .map_err(|e| e.to_string())?
        .file_attributes()
        & FILE_ATTRIBUTE_REPARSE_POINT
        != 0
    {
        return Err("refusing to secure a reparse point".into());
    }
    private_file(&file)
}

pub(crate) fn owned_by_current_user(file: &File) -> Result<bool, String> {
    use windows_sys::Win32::Security::{Authorization::*, *};
    let expected = private_security_descriptor()?;
    unsafe {
        let mut current_owner = std::ptr::null_mut();
        let mut defaulted = 0;
        if GetSecurityDescriptorOwner(expected.0, &mut current_owner, &mut defaulted) == 0 {
            return Err(io::Error::last_os_error().to_string());
        }
        let mut owner = std::ptr::null_mut();
        let mut descriptor = std::ptr::null_mut();
        let result = GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut descriptor,
        );
        if result != 0 {
            return Err(io::Error::from_raw_os_error(result as i32).to_string());
        }
        let descriptor = PrivateSecurity(descriptor);
        let owned = !owner.is_null() && EqualSid(owner, current_owner) != 0;
        drop(descriptor);
        Ok(owned)
    }
}
pub fn boot_time() -> std::time::Duration {
    std::time::Duration::from_millis(unsafe {
        windows_sys::Win32::System::SystemInformation::GetTickCount64()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_owner_fixture() {
        let Some(path) = std::env::var_os("MUXFLOW_TEST_JOB_OWNER_PID_FILE") else {
            return;
        };
        let mut command = std::process::Command::new("cmd.exe");
        command.args(["/D", "/C", "ping -n 60 127.0.0.1 >NUL"]);
        let mut child = spawn_child(&mut command).unwrap();
        std::fs::write(path, child.id().to_string()).unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn abnormal_owner_exit_terminates_its_ssh_job() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("child.pid");
        let mut owner = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "windows::tests::job_owner_fixture",
                "--nocapture",
            ])
            .env("MUXFLOW_TEST_JOB_OWNER_PID_FILE", &path)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let pid = loop {
            if let Ok(pid) = std::fs::read_to_string(&path)
                .and_then(|s| s.parse::<u32>().map_err(io::Error::other))
            {
                break Some(pid);
            }
            if std::time::Instant::now() >= deadline || owner.try_wait().unwrap().is_some() {
                break None;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        let process =
            pid.map(|pid| unsafe { OpenProcess(SYNCHRONIZE | PROCESS_TERMINATE, 0, pid) });
        let _ = owner.kill();
        let _ = owner.wait();
        let process = process.expect("job owner did not start its child");
        assert!(
            !process.is_null(),
            "job child disappeared before owner termination"
        );
        let process = unsafe { OwnedHandle::from_raw_handle(process) };
        let result = unsafe { WaitForSingleObject(process.as_raw_handle(), 5000) };
        if result != WAIT_OBJECT_0 {
            unsafe {
                TerminateProcess(process.as_raw_handle(), 1);
            }
        }
        assert_eq!(
            result, WAIT_OBJECT_0,
            "SSH process survived abrupt application exit"
        );
    }
    #[test]
    fn rejects_devices_ads_and_aliases() {
        for name in [
            "CON", "nul.txt", "Com1.log", "LPT²", "a:b", "a.", "a ", "../a", "a\\b",
        ] {
            assert!(validate_leaf(OsStr::new(name)).is_err(), "{name}");
        }
        assert!(validate_leaf(OsStr::new("中文 文件.txt")).is_ok());
    }
    #[test]
    fn rename_names_cover_utf16_allocation_boundaries() {
        let root = tempfile::tempdir().unwrap();
        let directory = Directory::open(root.path()).unwrap();
        for length in 1..=8 {
            let file = directory.create(OsStr::new("partial")).unwrap();
            let destination = directory.path.join(format!("中文{}", "x".repeat(length)));
            rename_file(&file, &destination, false).unwrap();
            assert!(destination.exists());
            delete_file(&file).unwrap();
            drop(file);
            assert!(!destination.exists());
        }
    }

    #[test]
    fn pinned_directory_and_exact_file_rename() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("parent");
        std::fs::create_dir(&parent).unwrap();
        let directory = Directory::open(&parent).unwrap();
        assert!(std::fs::rename(&parent, root.path().join("moved")).is_err());
        let file = directory.create(OsStr::new("partial")).unwrap();
        assert!(owned_by_current_user(&file).unwrap());
        let id = identity(&file).unwrap();
        rename_file(&file, &directory.path.join("final"), false).unwrap();
        assert_eq!(identity(&file).unwrap(), id);
        delete_file(&file).unwrap();
        drop(file);
        assert!(!directory.path.join("final").exists());
    }
}

fn shell_open_native(target: &OsStr) -> Result<(), String> {
    let target = wide(target)?;
    let verb = wide(OsStr::new("open"))?;
    let result = unsafe {
        windows_sys::Win32::UI::Shell::ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
        )
    } as isize;
    if result <= 32 {
        return Err(format!("Windows could not open the target ({result})"));
    }
    Ok(())
}
fn reveal_file_native(path: &Path) -> Result<(), String> {
    use windows_sys::Win32::{System::Com::*, UI::Shell::*};
    let path = wide(path.as_os_str())?;
    unsafe {
        let initialized = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) >= 0;
        let mut pidl = std::ptr::null_mut();
        let parsed = SHParseDisplayName(
            path.as_ptr(),
            std::ptr::null_mut(),
            &mut pidl,
            0,
            std::ptr::null_mut(),
        );
        let result = if parsed >= 0 {
            SHOpenFolderAndSelectItems(pidl, 0, std::ptr::null(), 0)
        } else {
            parsed
        };
        if !pidl.is_null() {
            CoTaskMemFree(pidl.cast());
        }
        if initialized {
            CoUninitialize();
        }
        if result < 0 {
            return Err(format!(
                "Explorer could not select the download (0x{:08x})",
                result as u32
            ));
        }
    }
    Ok(())
}
pub fn network_online() -> bool {
    use windows_sys::Win32::{
        NetworkManagement::{IpHelper::*, Ndis::IfOperStatusUp},
        Networking::WinSock::AF_UNSPEC,
    };
    let mut size = 16384;
    for _ in 0..3 {
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        let head = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        let result = unsafe {
            GetAdaptersAddresses(
                AF_UNSPEC as u32,
                GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER,
                std::ptr::null(),
                head,
                &mut size,
            )
        };
        if result == ERROR_BUFFER_OVERFLOW {
            continue;
        }
        if result == ERROR_NO_DATA {
            return false;
        }
        if result != 0 {
            return true;
        }
        let mut cursor = head;
        while !cursor.is_null() {
            let entry = unsafe { &*cursor };
            if entry.OperStatus == IfOperStatusUp
                && entry.IfType != IF_TYPE_SOFTWARE_LOOPBACK
                && !entry.FirstUnicastAddress.is_null()
            {
                return true;
            }
            cursor = entry.Next;
        }
        return false;
    }
    true
}

/// A nested job owns one SSH tree. Start suspended so a ProxyCommand cannot
/// run before assignment; the outer application job covers this setup window.
fn child_jobs() -> &'static std::sync::Mutex<std::collections::HashMap<u32, ArcJob>> {
    static JOBS: OnceLock<std::sync::Mutex<std::collections::HashMap<u32, ArcJob>>> =
        OnceLock::new();
    JOBS.get_or_init(Default::default)
}
type ArcJob = std::sync::Arc<OwnedHandle>;
pub(crate) fn spawn_child(command: &mut std::process::Command) -> io::Result<std::process::Child> {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    ensure_process_job().map_err(io::Error::other)?;
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = std::sync::Arc::new(OwnedHandle::from_raw_handle(job));
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of_val(&limits) as u32,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
        let mut child = command.spawn()?;
        let setup = (|| {
            if AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) == 0 {
                return Err(io::Error::last_os_error());
            }
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            let snapshot = OwnedHandle::from_raw_handle(snapshot);
            let mut entry: THREADENTRY32 = std::mem::zeroed();
            entry.dwSize = std::mem::size_of_val(&entry) as u32;
            let mut found = Thread32First(snapshot.as_raw_handle(), &mut entry) != 0;
            while found {
                if entry.th32OwnerProcessID == child.id() {
                    let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                    if thread.is_null() {
                        return Err(io::Error::last_os_error());
                    }
                    let thread = OwnedHandle::from_raw_handle(thread);
                    if ResumeThread(thread.as_raw_handle()) == u32::MAX {
                        return Err(io::Error::last_os_error());
                    }
                    return Ok(());
                }
                found = Thread32Next(snapshot.as_raw_handle(), &mut entry) != 0;
            }
            Err(io::Error::other("suspended SSH main thread not found"))
        })();
        if let Err(error) = setup {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        let pid = child.id();
        let process = child.as_handle().try_clone_to_owned()?;
        child_jobs().lock().unwrap().insert(pid, job.clone());
        let monitor = job.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("windows-ssh-tree".into())
            .spawn(move || {
                WaitForSingleObject(process.as_raw_handle(), INFINITE);
                TerminateJobObject(monitor.as_raw_handle(), 1);
                let mut jobs = child_jobs().lock().unwrap();
                if jobs
                    .get(&pid)
                    .is_some_and(|current| std::sync::Arc::ptr_eq(current, &monitor))
                {
                    jobs.remove(&pid);
                }
            })
        {
            TerminateJobObject(job.as_raw_handle(), 1);
            let _ = child.wait();
            child_jobs().lock().unwrap().remove(&pid);
            return Err(error);
        }
        Ok(child)
    }
}

/// External applications must outlive Muxflow's SSH job. A short-lived copy of
/// this executable leaves that job before invoking Shell APIs; argv stays
/// structured and no shell interprets a URL or filename.
fn launch_opener(mode: &str, target: &OsStr) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let mut command =
        std::process::Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
    command
        .args(["--muxflow-open-request", mode])
        .arg(target)
        .creation_flags(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB);
    let status = command
        .status()
        .map_err(|e| format!("could not start Windows opener: {e}"))?;
    if !status.success() {
        return Err("Windows could not open the requested target".into());
    }
    Ok(())
}
pub(crate) fn shell_open(target: &OsStr) -> Result<(), String> {
    launch_opener("open", target)
}
pub(crate) fn reveal_file(path: &Path) -> Result<(), String> {
    launch_opener("reveal", path.as_os_str())
}
pub fn run_open_request() -> Option<Result<(), String>> {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(OsStr::new("--muxflow-open-request")) {
        return None;
    }
    let mode = args.next();
    let target = args.next();
    Some(match (mode.as_deref(), target, args.next()) {
        (Some(mode), Some(target), None) if mode == OsStr::new("open") => {
            shell_open_native(&target)
        }
        (Some(mode), Some(target), None) if mode == OsStr::new("reveal") => {
            reveal_file_native(Path::new(&target))
        }
        _ => Err("invalid Windows opener arguments".into()),
    })
}
