//! WSLg draws the Linux app on Windows, whose browser and file manager should
//! receive links and completed downloads. Keep argv boundaries: never pass a
//! URL or filename through cmd.exe, PowerShell, or a shell command string.

use std::{
    ffi::OsStr,
    path::Path,
    process::{Command, Stdio},
};

fn in_wsl() -> bool {
    std::env::var_os("WSL_DISTRO_NAME").is_some()
}

fn command(wsl: bool, target: &OsStr) -> Command {
    let mut command = Command::new(if wsl { "explorer.exe" } else { "xdg-open" });
    command.arg(target);
    command
}

pub(crate) fn open_url(url: &str) -> Result<(), String> {
    spawn(command(in_wsl(), OsStr::new(url))).map(|_| ())
}

pub(crate) fn open_path(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err("the download is no longer where it was saved".into());
    }
    let wsl = in_wsl();
    let target = if wsl {
        let output = Command::new("wslpath")
            .arg("-w")
            .arg(path)
            .stdin(Stdio::null())
            .output()
            .map_err(|error| {
                format!("could not translate the download path for Windows: {error}")
            })?;
        windows_path(output.status.success(), &output.stdout)?
    } else {
        path.as_os_str().to_owned()
    };
    spawn(command(wsl, &target)).map(|_| ())
}

fn windows_path(success: bool, output: &[u8]) -> Result<std::ffi::OsString, String> {
    if !success {
        return Err("wslpath could not translate the download path for Windows".into());
    }
    let text =
        std::str::from_utf8(output).map_err(|_| "wslpath returned a path that is not UTF-8")?;
    // Strip only the output record separator, not spaces in the filename.
    let text = text.strip_suffix('\n').unwrap_or(text);
    let text = text.strip_suffix('\r').unwrap_or(text);
    let bytes = text.as_bytes();
    let drive_absolute =
        bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1..3] == *b":\\";
    let unc_absolute = text.starts_with(r"\\") && text.len() > 2;
    if !(drive_absolute || unc_absolute) || text.chars().any(char::is_control) {
        return Err("wslpath returned an invalid Windows path".into());
    }
    Ok(text.into())
}

fn spawn(mut command: Command) -> Result<u32, String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("could not open with the system application: {error}"))?;
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_opener_that_exits_is_reaped() {
        let pid = spawn(Command::new("true")).unwrap();
        let entry = std::path::PathBuf::from(format!("/proc/{pid}"));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while entry.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(!entry.exists(), "the exited opener was left a zombie");
    }

    #[test]
    fn links_and_filenames_remain_single_arguments() {
        for target in [
            "https://example.com/?a=1&b=$(touch%20oops)",
            r"C:\Users\Test User\Downloads\报告 & notes.pdf",
            r"\\wsl.localhost\Ubuntu-24.04\home\user\report.pdf",
        ] {
            for wsl in [false, true] {
                let command = command(wsl, OsStr::new(target));
                assert_eq!(command.get_args().collect::<Vec<_>>(), [OsStr::new(target)]);
                assert_eq!(
                    command.get_program(),
                    if wsl { "explorer.exe" } else { "xdg-open" }
                );
            }
        }
    }

    #[test]
    fn path_conversion_checks_failure_and_preserves_filename_spaces() {
        assert!(windows_path(false, b"C:\\partial").is_err());
        for output in [
            b"\n".as_slice(),
            b"C:\\one\nC:\\two\n",
            b"\xff\n",
            b"C:\\bad\0\n",
            b"/home/user/report.pdf\n",
            b"C:report.pdf\n",
        ] {
            assert!(windows_path(true, output).is_err());
        }
        assert_eq!(
            windows_path(true, b"C:\\a file \r\n").unwrap(),
            OsStr::new("C:\\a file ")
        );
        assert_eq!(
            windows_path(
                true,
                "\\\\wsl.localhost\\Ubuntu\\home\\user\\报告.pdf\n".as_bytes()
            )
            .unwrap(),
            OsStr::new(r"\\wsl.localhost\Ubuntu\home\user\报告.pdf")
        );
    }
}
