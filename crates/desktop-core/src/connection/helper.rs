use super::transport::SpawnOwned;
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

use serde::Serialize;
use sha2::{Digest, Sha256};

use super::{
    ConnectionSpec, SshLease, acquire_control_master, helper_release, host_helper_path,
    validate_ssh_target,
};

pub async fn probe_remote_helper(connection: ConnectionSpec) -> Result<serde_json::Value, String> {
    // SSH and artifact hashing must not block the native UI event loop.
    crate::platform::spawn_blocking(move || probe_remote_helper_inner(connection))
        .await
        .map_err(|error| format!("helper check task failed: {error}"))?
}

fn probe_remote_helper_inner(connection: ConnectionSpec) -> Result<serde_json::Value, String> {
    let ConnectionSpec::Ssh {
        profile_id,
        target,
        config_path,
    } = connection
    else {
        return Err("remote helper probing requires an SSH profile".into());
    };
    let mut probe = run_remote_probe(&profile_id, &target, config_path.as_deref())?;
    compare_installed_artifact(&mut probe)?;
    Ok(probe)
}

/// Match the installed executable against the helper this desktop installs.
/// With nothing installed there is nothing to match, and no reason to reach the
/// release for a digest.
fn compare_installed_artifact(probe: &mut serde_json::Value) -> Result<(), String> {
    // Resolved even with nothing installed: an unsupported host fails here.
    let source = helper_source(probe)?;
    let installed = probe
        .get("digest")
        .and_then(serde_json::Value::as_str)
        .filter(|_| probe.get("installed") == Some(&serde_json::Value::Bool(true)))
        .map(str::to_owned);
    let matches = match installed {
        Some(installed) => {
            installed
                == match source {
                    HelperSource::File(path) => sha256_file(&path)?,
                    HelperSource::Release(target) => helper_release::released_digest(&target)?,
                }
        }
        None => false,
    };
    probe
        .as_object_mut()
        .ok_or("remote helper probe is not an object")?
        .insert("compatible".into(), serde_json::Value::Bool(matches));
    Ok(())
}

pub async fn install_remote_helper(
    connection: ConnectionSpec,
    allow_upgrade: bool,
) -> HelperInstallReport {
    // Keep the progress dialog paintable while the helper process uploads,
    // verifies and restarts. The worker retains the SSH lease for the operation.
    let result = crate::platform::spawn_blocking(move || {
        install_remote_helper_inner(connection, allow_upgrade)
    })
    .await
    .unwrap_or_else(|error| Err(format!("helper installation task failed: {error}")));
    helper_install_report(result)
}

fn helper_install_report(result: Result<String, String>) -> HelperInstallReport {
    match result {
        Ok(message) => HelperInstallReport {
            ok: true,
            message,
            rollback: HelperRollback::NotNeeded,
        },
        Err(message) => HelperInstallReport {
            ok: false,
            rollback: if message.contains("[rollback=restored]") {
                HelperRollback::Restored
            } else if message.contains("[rollback=failed]") {
                HelperRollback::Failed
            } else {
                HelperRollback::NotNeeded
            },
            message: message
                .replace(" [rollback=restored]", "")
                .replace(" [rollback=failed]", ""),
        },
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HelperInstallReport {
    pub ok: bool,
    pub message: String,
    pub rollback: HelperRollback,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum HelperRollback {
    NotNeeded,
    Restored,
    Failed,
}

fn install_remote_helper_inner(
    connection: ConnectionSpec,
    allow_upgrade: bool,
) -> Result<String, String> {
    let lease = acquire_control_master(&connection)?
        .ok_or("remote helper installation requires an SSH profile")?;
    let ConnectionSpec::Ssh {
        profile_id: _,
        target,
        config_path,
    } = connection
    else {
        return Err("remote helper installation requires an SSH profile".into());
    };
    validate_ssh_target(&target)?;
    let probe = run_remote_probe_with_lease(&target, config_path.as_deref(), &lease)?;
    let remote_arch = probe
        .get("architecture")
        .and_then(serde_json::Value::as_str)
        .ok_or("remote helper probe omitted architecture")?;
    let artifact = match helper_source(&probe)? {
        HelperSource::File(path) => path,
        HelperSource::Release(target) => helper_release::released_helper(&target)?,
    };
    let digest = sha256_file(&artifact)?;
    let transport = HelperTransport {
        target: &target,
        config: config_path.as_deref(),
        lease: &lease,
    };
    remote_helper::install(
        &transport,
        &remote_helper::Options {
            target: target.clone(),
            config: config_path.as_ref().map(PathBuf::from),
            remote_path: "$HOME/.local/bin/muxflow-host".into(),
            artifact: Some(artifact),
            digest: Some(digest),
            expected_arch: Some(normalize_architecture(remote_arch).into()),
            allow_upgrade,
            control_socket: None,
            test_fail_after_shutdown: false,
        },
    )
    .map_err(|e| format!("{e:#}"))
}

fn run_remote_probe(
    profile_id: &str,
    target: &str,
    config: Option<&str>,
) -> Result<serde_json::Value, String> {
    validate_ssh_target(target)?;
    let connection = ConnectionSpec::Ssh {
        profile_id: profile_id.into(),
        target: target.into(),
        config_path: config.map(str::to_owned),
    };
    let lease = acquire_control_master(&connection)?.ok_or("SSH profile required")?;
    run_remote_probe_with_lease(target, config, &lease)
}
fn run_remote_probe_with_lease(
    target: &str,
    config: Option<&str>,
    lease: &SshLease,
) -> Result<serde_json::Value, String> {
    let transport = HelperTransport {
        target,
        config,
        lease,
    };
    let report = remote_helper::probe(&transport, "$HOME/.local/bin/muxflow-host")
        .map_err(|e| format!("{e:#}"))?;
    serde_json::to_value(report).map_err(|e| e.to_string())
}
struct HelperTransport<'a> {
    target: &'a str,
    config: Option<&'a str>,
    lease: &'a SshLease,
}
impl remote_helper::Transport for HelperTransport<'_> {
    fn command(&self, script: &str) -> anyhow::Result<Vec<u8>> {
        let mut command = super::transport::ssh_base(self.config);
        self.lease
            .configure(&mut command, self.target, self.config)
            .map_err(anyhow::Error::msg)?;
        command.arg("-T").arg(self.target).arg(script);
        run_helper_ssh(command, None)
    }
    fn upload_independent(&self, source: &Path, destination: &str) -> anyhow::Result<()> {
        let file = File::open(source)?;
        let mut command = super::transport::ssh_base(self.config);
        command
            .args(["-T", "-o", "ControlMaster=no", "-o", "ControlPath=none"])
            .arg(self.target)
            .arg(format!("cat > {destination}"));
        run_helper_ssh(command, Some(file)).map(|_| ())
    }
}

/// Bound both execution time and diagnostic memory. Kill/reap before joining
/// pipe workers on every failure, including failure to read the local artifact.
fn run_helper_ssh(
    mut command: std::process::Command,
    input: Option<File>,
) -> anyhow::Result<Vec<u8>> {
    use std::{
        io::Write,
        process::Stdio,
        thread,
        time::{Duration, Instant},
    };
    #[cfg(windows)]
    crate::windows::ensure_process_job().map_err(anyhow::Error::msg)?;
    let mut child = command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn_owned()?;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let stopped = Arc::new(AtomicBool::new(false));
    let setup = (|| -> Result<(), String> {
        crate::pipe::nonblocking(crate::pipe::handle(child.stdout.as_ref().unwrap()))?;
        crate::pipe::nonblocking(crate::pipe::handle(child.stderr.as_ref().unwrap()))?;
        if let Some(stdin) = &child.stdin {
            crate::pipe::nonblocking(crate::pipe::handle(stdin))?;
        }
        Ok(())
    })();
    if let Err(error) = setup {
        let _ = child.kill();
        let _ = child.wait();
        return Err(anyhow::Error::msg(error));
    }
    let drain = |mut pipe: Box<dyn Read + Send>| {
        let stopped = Arc::clone(&stopped);
        thread::spawn(move || -> std::io::Result<Vec<u8>> {
            let mut kept = Vec::new();
            let mut bytes = [0u8; 8192];
            let mut oversized = false;
            loop {
                let n = match pipe.read(&mut bytes) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if crate::pipe::would_block(&e) => {
                        if stopped.load(Ordering::Acquire) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(10));
                        continue;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e),
                };
                let room = (64usize * 1024).saturating_sub(kept.len());
                kept.extend_from_slice(&bytes[..n.min(room)]);
                oversized |= n > room;
            }
            if oversized {
                return Err(std::io::Error::other("SSH response exceeded 64 KiB"));
            }
            Ok(kept)
        })
    };
    let stdout = drain(Box::new(child.stdout.take().unwrap()));
    let stderr = drain(Box::new(child.stderr.take().unwrap()));
    let upload = input.map(|mut file| {
        let mut stdin = child.stdin.take().unwrap();
        let stopped = Arc::clone(&stopped);
        thread::spawn(move || -> std::io::Result<()> {
            let mut bytes = [0u8; 64 * 1024];
            loop {
                if stopped.load(Ordering::Acquire) {
                    return Err(std::io::Error::other("helper upload was interrupted"));
                }
                let n = file.read(&mut bytes)?;
                if n == 0 {
                    return stdin.flush();
                }
                let mut offset = 0;
                while offset < n {
                    if stopped.load(Ordering::Acquire) {
                        return Err(std::io::Error::other("helper upload was interrupted"));
                    }
                    match stdin.write(&bytes[offset..n]) {
                        #[cfg(windows)]
                        Ok(0) => thread::sleep(Duration::from_millis(10)),
                        #[cfg(unix)]
                        Ok(0) => return Err(std::io::ErrorKind::WriteZero.into()),
                        Ok(written) => offset += written,
                        Err(e) if crate::pipe::would_block(&e) => {
                            thread::sleep(Duration::from_millis(10))
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(e) => return Err(e),
                    }
                }
            }
        })
    });
    let deadline = Instant::now() + Duration::from_secs(120);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Err(error) => break Err(anyhow::Error::from(error)),
            _ => {}
        }
        if Instant::now() >= deadline {
            break Err(anyhow::anyhow!("remote helper operation timed out"));
        }
        thread::sleep(Duration::from_millis(20));
    };
    if status.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    stopped.store(true, Ordering::Release);
    // Completed SSH owns all three pipe endpoints; bounded drains never block
    // the child by leaving a full output pipe unread.
    let out = stdout
        .join()
        .map_err(|_| anyhow::anyhow!("SSH stdout reader panicked"))?;
    let err = stderr
        .join()
        .map_err(|_| anyhow::anyhow!("SSH stderr reader panicked"))?;
    let uploaded = upload
        .map(|w| {
            w.join()
                .map_err(|_| anyhow::anyhow!("SSH upload writer panicked"))
        })
        .transpose()?;
    let status = status?;
    let err = err?;
    if !status.success() {
        anyhow::bail!(
            "remote command failed ({status}): {}",
            String::from_utf8_lossy(&err).trim()
        );
    }
    if let Some(result) = uploaded {
        result?;
    }
    Ok(out?)
}

/// Where the helper for a host comes from.
#[derive(Debug, PartialEq, Eq)]
enum HelperSource {
    File(PathBuf),
    /// This desktop's release publishes it for the target, e.g. `linux-x86_64`.
    Release(String),
}

/// The helper this desktop uploads to a host whose probe reported `uname -s`
/// and `uname -m`.
fn helper_source(probe: &serde_json::Value) -> Result<HelperSource, String> {
    let os = probe
        .get("operatingSystem")
        .and_then(serde_json::Value::as_str)
        .ok_or("remote helper probe omitted the operating system")?;
    let architecture = probe
        .get("architecture")
        .and_then(serde_json::Value::as_str)
        .ok_or("remote helper probe omitted architecture")?;
    let target = helper_target(os, architecture)?;
    if let Some(path) = std::env::var_os(override_variable(&target)) {
        return Ok(HelperSource::File(path.into()));
    }
    // The desktop's own helper is the right upload only for a host of the same
    // OS and architecture: a Mach-O must never reach a Linux host, nor an ELF
    // a Mac. A Mac uploading its own signed sidecar also keeps both machines
    // on one build, so they share the Mac's daemon instead of replacing it.
    if helper_target(DESKTOP_OS, std::env::consts::ARCH).as_ref() == Ok(&target) {
        return host_helper_path().map(HelperSource::File);
    }
    if cfg!(all(windows, debug_assertions)) {
        return Err(format!(
            "development helper required: set {} to a helper built from this source revision",
            override_variable(&target)
        ));
    }
    Ok(HelperSource::Release(target))
}

/// Names a helper file to upload to `target` hosts instead of the release's.
pub(super) fn override_variable(target: &str) -> String {
    format!(
        "ADE_HOST_HELPER_{}_PATH",
        target.to_ascii_uppercase().replace('-', "_")
    )
}

/// This desktop's `uname -s`.
const DESKTOP_OS: &str = if cfg!(target_os = "macos") {
    "Darwin"
} else if cfg!(target_os = "linux") {
    "Linux"
} else {
    "Windows"
};

/// The helper build a host needs, e.g. `macos-aarch64`, or why that host is
/// unsupported.
pub(super) fn helper_target(os: &str, architecture: &str) -> Result<String, String> {
    let architecture = normalize_architecture(architecture);
    let platform = match (os, architecture) {
        ("Linux", "x86_64" | "aarch64") => "linux",
        ("Darwin", "aarch64") => "macos",
        ("Darwin", _) => return Err("Intel Macs aren't supported as SSH hosts".into()),
        _ => return Err(format!("{os} {architecture} hosts aren't supported")),
    };
    Ok(format!("{platform}-{architecture}"))
}

fn normalize_architecture(value: &str) -> &str {
    match value {
        "amd64" | "x86_64" => "x86_64",
        "arm64" | "aarch64" => "aarch64",
        other => other,
    }
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|error| error.to_string())?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let length = file.read(&mut buffer).map_err(|error| error.to_string())?;
        if length == 0 {
            break;
        }
        hasher.update(&buffer[..length]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_host_gets_the_helper_built_for_its_os_and_architecture() {
        assert_eq!(helper_target("Linux", "x86_64"), Ok("linux-x86_64".into()));
        assert_eq!(helper_target("Linux", "arm64"), Ok("linux-aarch64".into()));
        assert_eq!(helper_target("Darwin", "arm64"), Ok("macos-aarch64".into()));
        assert_eq!(
            helper_target("Darwin", "x86_64"),
            Err("Intel Macs aren't supported as SSH hosts".into())
        );
        assert_eq!(
            helper_target("FreeBSD", "amd64"),
            Err("FreeBSD x86_64 hosts aren't supported".into())
        );
    }

    #[test]
    fn a_probe_without_an_operating_system_is_refused() {
        let probe = serde_json::json!({ "architecture": "x86_64" });
        assert_eq!(
            helper_source(&probe),
            Err("remote helper probe omitted the operating system".into())
        );
    }

    #[test]
    #[cfg(not(all(windows, debug_assertions)))]
    fn a_host_of_another_kind_gets_the_helper_this_release_publishes() {
        let (os, architecture, target) = if cfg!(target_os = "macos") {
            ("Linux", "x86_64", "linux-x86_64")
        } else {
            ("Darwin", "arm64", "macos-aarch64")
        };
        let probe = serde_json::json!({ "operatingSystem": os, "architecture": architecture });
        assert_eq!(
            helper_source(&probe),
            Ok(HelperSource::Release(target.into()))
        );
    }

    #[test]
    fn helper_install_result_exposes_typed_rollback_without_ui_message_parsing() {
        assert_eq!(
            helper_install_report(Err("handshake failed [rollback=restored]".into())),
            HelperInstallReport {
                ok: false,
                message: "handshake failed".into(),
                rollback: HelperRollback::Restored,
            }
        );
        assert_eq!(
            helper_install_report(Err("replacement failed [rollback=failed]: disk".into()))
                .rollback,
            HelperRollback::Failed
        );
        assert_eq!(
            helper_install_report(Ok("installed".into())),
            HelperInstallReport {
                ok: true,
                message: "installed".into(),
                rollback: HelperRollback::NotNeeded,
            }
        );
    }
}
