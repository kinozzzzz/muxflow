//! Remote Unix helper installation, independent of the desktop's operating system.
use anyhow::{Context, bail};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub trait Transport {
    fn command(&self, script: &str) -> anyhow::Result<Vec<u8>>;
    fn upload_independent(&self, source: &Path, destination: &str) -> anyhow::Result<()>;
}

const DEFAULT_REMOTE_PATH: &str = "$HOME/.local/bin/muxflow-host";

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeReport {
    pub operating_system: String,
    pub architecture: String,
    pub tmux_version: String,
    pub git_version: String,
    pub installed: bool,
    pub helper_version: Option<String>,
    pub digest: Option<String>,
    pub remote_path: String,
}

#[derive(Debug)]
pub struct Options {
    pub target: String,
    pub config: Option<PathBuf>,
    pub remote_path: String,
    pub artifact: Option<PathBuf>,
    pub digest: Option<String>,
    pub allow_upgrade: bool,
    pub expected_arch: Option<String>,
    pub control_socket: Option<PathBuf>,
    pub test_fail_after_shutdown: bool,
}

pub fn parse_options(arguments: &[String]) -> anyhow::Result<Options> {
    let target = arguments
        .first()
        .context("helper action requires an SSH target")?
        .clone();
    validate_target(&target)?;
    let mut options = Options {
        target,
        config: None,
        remote_path: DEFAULT_REMOTE_PATH.into(),
        artifact: None,
        digest: None,
        allow_upgrade: false,
        expected_arch: None,
        control_socket: None,
        test_fail_after_shutdown: false,
    };
    let mut index = 1;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "--config" | "--remote-path" | "--artifact" | "--digest" | "--expected-arch"
            | "--control-socket" => {
                let flag = arguments[index].as_str();
                let value = arguments
                    .get(index + 1)
                    .with_context(|| format!("{flag} requires a value"))?
                    .clone();
                match flag {
                    "--config" => options.config = Some(value.into()),
                    "--remote-path" => options.remote_path = value,
                    "--artifact" => options.artifact = Some(value.into()),
                    "--digest" => options.digest = Some(value),
                    "--expected-arch" => options.expected_arch = Some(value),
                    "--control-socket" => options.control_socket = Some(value.into()),
                    _ => unreachable!(),
                }
                index += 2;
            }
            "--allow-upgrade" => {
                options.allow_upgrade = true;
                index += 1;
            }
            "--test-fail-after-shutdown" => {
                if std::env::var_os("ADE_PHASE1_TESTING").is_none() {
                    bail!("test fault injection requires ADE_PHASE1_TESTING");
                }
                options.test_fail_after_shutdown = true;
                index += 1;
            }
            other => bail!("unknown helper option {other}"),
        }
    }
    validate_remote_path(&options.remote_path)?;
    Ok(options)
}

pub fn probe(connection: &dyn Transport, remote_path: &str) -> anyhow::Result<ProbeReport> {
    validate_remote_path(remote_path)?;
    let path = expand_remote_path(remote_path);
    let script = format!(
        "set -eu; os=$(uname -s); arch=$(uname -m); printf '%s\\n%s\\n' \"$os\" \"$arch\"; {}; if git_version=$(git --version 2>/dev/null); then printf '%s\\n' \"$git_version\"; else printf 'unavailable\\n'; fi; if [ -x {path} ]; then printf 'installed\\n'; if version=$({path} version 2>/dev/null); then printf '%s\\n' \"$version\"; else printf '\\n'; fi; {}; else printf 'absent\\n\\n\\n'; fi",
        remote_tmux_version_command(),
        remote_sha256(&path),
    );
    let output = connection.command(&script)?;
    let text = String::from_utf8(output)?;
    let mut lines = text.lines().map(ToOwned::to_owned);
    let operating_system = lines.next().context("remote probe omitted OS")?;
    let architecture = lines.next().context("remote probe omitted architecture")?;
    let tmux_version = lines.next().context("remote probe omitted tmux version")?;
    let git_version = lines.next().context("remote probe omitted Git version")?;
    let status = lines
        .next()
        .context("remote probe omitted install status")?;
    let version_line = lines.next().unwrap_or_default();
    let digest = lines.next().filter(|value| !value.is_empty());
    let helper_version = serde_json::from_str::<serde_json::Value>(&version_line)
        .ok()
        .and_then(|value| value.get("helperVersion")?.as_str().map(ToOwned::to_owned));
    Ok(ProbeReport {
        operating_system,
        architecture,
        tmux_version,
        git_version,
        installed: status == "installed",
        helper_version,
        digest,
        remote_path: remote_path.into(),
    })
}

/// Prints a remote file's SHA-256. GNU coreutils has `sha256sum`; macOS before
/// 14 has only `shasum`. Both print `digest  path`.
fn remote_sha256(path: &str) -> String {
    format!(
        "{{ if command -v sha256sum >/dev/null 2>&1; then sha256sum {path}; else shasum -a 256 {path}; fi; }} | cut -d' ' -f1"
    )
}

/// Finds tmux in the non-interactive SSH environment without sourcing a shell
/// profile. Kept in step with `tmux-control`'s Linux and macOS candidates: this
/// probe runs before a helper is necessarily installed, so it cannot delegate
/// yet. macOS `sshd` runs commands with no Homebrew or MacPorts on PATH.
fn remote_tmux_version_command() -> &'static str {
    r#"tmux_bin=''; if [ "${MUXFLOW_TMUX_PATH+x}" = x ]; then case "$MUXFLOW_TMUX_PATH" in /*) ;; *) echo 'MUXFLOW_TMUX_PATH must be absolute' >&2; exit 1;; esac; [ -f "$MUXFLOW_TMUX_PATH" ] && [ -x "$MUXFLOW_TMUX_PATH" ] || { echo 'MUXFLOW_TMUX_PATH is not executable' >&2; exit 1; }; tmux_bin=$MUXFLOW_TMUX_PATH; elif resolved=$(command -v tmux 2>/dev/null) && [ "${resolved#/}" != "$resolved" ] && [ -f "$resolved" ] && [ -x "$resolved" ]; then tmux_bin=$resolved; else for candidate in /usr/local/bin/tmux /usr/bin/tmux /bin/tmux /home/linuxbrew/.linuxbrew/bin/tmux /run/current-system/sw/bin/tmux /nix/var/nix/profiles/default/bin/tmux /usr/pkg/bin/tmux /snap/bin/tmux /opt/homebrew/bin/tmux /opt/local/bin/tmux /opt/pkg/bin/tmux "$HOME/.local/bin/tmux" "$HOME/.nix-profile/bin/tmux" "$HOME/.linuxbrew/bin/tmux"; do if [ -f "$candidate" ] && [ -x "$candidate" ]; then tmux_bin=$candidate; break; fi; done; fi; [ -n "$tmux_bin" ] || { echo 'tmux executable was not found' >&2; exit 127; }; "$tmux_bin" -V"#
}

pub fn install(connection: &dyn Transport, options: &Options) -> anyhow::Result<String> {
    validate_target(&options.target)?;
    validate_remote_path(&options.remote_path)?;
    let artifact = options
        .artifact
        .as_deref()
        .context("install requires --artifact")?;
    let expected_digest = options
        .digest
        .as_deref()
        .context("install requires --digest")?;
    if !expected_digest.bytes().all(|byte| byte.is_ascii_hexdigit()) || expected_digest.len() != 64
    {
        bail!("expected digest must be 64 hexadecimal characters");
    }
    let expected_digest = expected_digest.to_ascii_lowercase();
    let actual_digest = sha256_file(artifact)?;
    if actual_digest != expected_digest {
        bail!("local helper digest mismatch; refusing upload");
    }
    let (artifact_os, artifact_arch) = executable_target(artifact)?;
    if let Some(expected_arch) = &options.expected_arch
        && normalize_arch(expected_arch) != artifact_arch
    {
        bail!("helper architecture {artifact_arch} does not match expected {expected_arch}");
    }
    let before = probe(connection, &options.remote_path)?;
    if before.operating_system != artifact_os {
        bail!(
            "helper is built for {artifact_os}, but the host runs {}",
            before.operating_system
        );
    }
    if !tmux_supported(&before.tmux_version) {
        bail!(
            "remote tmux 3.3 or newer is required, found {}",
            before.tmux_version
        );
    }
    if normalize_arch(&before.architecture) != artifact_arch {
        bail!(
            "helper architecture {artifact_arch} does not match remote {}",
            before.architecture
        );
    }
    let final_path = expand_remote_path(&options.remote_path);
    if before.installed && before.digest.as_deref() == Some(expected_digest.as_str()) {
        restart_remote_daemon(connection, &final_path, false)?;
        return Ok(format!("helper-current: pass digest={expected_digest}"));
    }
    if before.installed && !options.allow_upgrade {
        bail!("a different helper is installed; explicit --allow-upgrade is required");
    }

    let partial = format!("{final_path}.{}.partial", Uuid::new_v4());
    let parent = final_path
        .rsplit_once('/')
        .map(|(parent, _)| parent)
        .context("remote helper path has no parent")?;
    let staged = (|| {
        connection.command(&format!(
            "set -eu; install -d -m 0700 {parent}; umask 077; : > {partial}"
        ))?;
        connection.upload_independent(artifact, &partial)?;
        let remote_digest = String::from_utf8(connection.command(&remote_sha256(&partial))?)?
            .trim()
            .to_owned();
        if remote_digest != expected_digest {
            bail!("uploaded helper digest mismatch; existing helper was not replaced");
        }
        let metadata = String::from_utf8(
            connection.command(&format!("chmod 0700 {partial}; {partial} version"))?,
        )?;
        let value: serde_json::Value = serde_json::from_str(metadata.trim())
            .context("uploaded helper failed version verification")?;
        if value.get("architecture").and_then(|value| value.as_str()) != Some(artifact_arch) {
            bail!("uploaded helper reported unexpected architecture");
        }
        // Serialize publication and rollback while each upload keeps its private path.
        let install_lock = RemoteInstallLock::acquire(connection, &final_path)?;
        let current = probe(connection, &options.remote_path)?;
        if current.installed != before.installed || current.digest != before.digest {
            bail!("remote helper changed during upload; probe and confirm again");
        }
        let backup = format!("{final_path}.{}.previous", Uuid::new_v4());
        connection.command(&format!(
            "set -eu; chmod 0755 {partial}; if [ -e {final_path} ]; then cp -p {final_path} {backup}; fi; mv -f {partial} {final_path}"
        ))?;
        Ok((install_lock, backup))
    })();
    let (_install_lock, backup) = cleanup_remote_partial_on_error(staged, || {
        let _ = connection.command(&format!("rm -f {partial}"));
    })?;
    if let Err(error) =
        restart_remote_daemon(connection, &final_path, options.test_fail_after_shutdown)
    {
        let rollback = connection.command(&format!(
            "set -eu; {} if [ -e {backup} ]; then mv -f {backup} {final_path}; nohup {final_path} daemon </dev/null >\"$log\" 2>&1 & for i in $(seq 1 100); do [ -S \"$socket\" ] && break; sleep 0.05; done; {final_path} protocol-check >/dev/null || {{ cat \"$log\" >&2; false; }}; else rm -f {final_path}; fi",
            stop_remote_daemon(&final_path),
        ));
        return match rollback {
            Ok(_) => Err(error).context(
                "new helper failed handshake; previous helper restored [rollback=restored]",
            ),
            Err(rollback_error) => Err(error).context(format!(
                "new helper failed handshake and rollback also failed [rollback=failed]: {rollback_error:#}"
            )),
        };
    }
    connection.command(&format!("rm -f {backup}"))?;
    Ok(format!(
        "helper-installed: pass digest={expected_digest} path={}",
        options.remote_path
    ))
}

/// Runs cleanup for every error while an upload is still owned by its private
/// staging path. Once the caller returns success, the partial has been moved to
/// its final path and must no longer be removed by this transaction.
fn cleanup_remote_partial_on_error<T>(
    result: anyhow::Result<T>,
    cleanup: impl FnOnce(),
) -> anyhow::Result<T> {
    if result.is_err() {
        cleanup();
    }
    result
}

struct RemoteInstallLock<'a> {
    connection: &'a dyn Transport,
    path: String,
}

impl<'a> RemoteInstallLock<'a> {
    fn acquire(connection: &'a dyn Transport, final_path: &str) -> anyhow::Result<Self> {
        let path = format!("{final_path}.install.lock");
        connection
            .command(&format!(
                "set -eu; for i in $(seq 1 300); do if mkdir {path} 2>/dev/null; then exit 0; fi; sleep 0.1; done; echo 'another helper install still owns the remote lock' >&2; exit 1"
            ))
            .context("acquire remote helper install lock")?;
        Ok(Self { connection, path })
    }
}

impl Drop for RemoteInstallLock<'_> {
    fn drop(&mut self) {
        let _ = self.connection.command(&format!("rmdir {}", self.path));
    }
}

/// Sets `$socket` and `$log` and stops whatever daemon holds the socket.
/// `daemon-stop --force` asks it to shut down and, if it cannot, sends SIGTERM
/// only after proving the recorded PID is still that daemon — the same check
/// on Linux and macOS, so this script needs no `/proc`.
fn stop_remote_daemon(final_path: &str) -> String {
    format!(
        "runtime=/tmp/muxflow-$(id -u); install -d -m 0700 \"$runtime\"; socket=\"$runtime/host.sock\"; log=\"$runtime/daemon-start.log\"; if [ -S \"$socket\" ]; then {final_path} daemon-stop --force >/dev/null; fi; for i in $(seq 1 100); do [ ! -S \"$socket\" ] && break; sleep 0.05; done; [ ! -S \"$socket\" ];"
    )
}

fn restart_remote_daemon(
    connection: &dyn Transport,
    final_path: &str,
    test_fail_after_shutdown: bool,
) -> anyhow::Result<()> {
    let fault = if test_fail_after_shutdown {
        "false;"
    } else {
        ""
    };
    let script = format!(
        "set -eu; {} {fault} nohup {final_path} daemon </dev/null >\"$log\" 2>&1 & for i in $(seq 1 100); do [ -S \"$socket\" ] && break; sleep 0.05; done; [ -S \"$socket\" ]; {final_path} protocol-check >/dev/null || {{ cat \"$log\" >&2; false; }}",
        stop_remote_daemon(final_path),
    );
    connection
        .command(&script)
        .context("restart and verify upgraded remote daemon")?;
    Ok(())
}

pub fn validate_target(target: &str) -> anyhow::Result<()> {
    if target.is_empty()
        || target.starts_with('-')
        || target.chars().any(char::is_whitespace)
        || target.bytes().any(|byte| byte == 0)
    {
        bail!("invalid SSH target");
    }
    Ok(())
}

pub fn validate_remote_path(path: &str) -> anyhow::Result<()> {
    let suffix = path.strip_prefix("$HOME/");
    if suffix.is_none_or(|suffix| {
        suffix.is_empty()
            || suffix.contains("..")
            || !suffix.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'_' | b'-')
            })
    }) {
        bail!("remote helper path must be a simple path below $HOME");
    }
    Ok(())
}

fn expand_remote_path(path: &str) -> String {
    path.replacen("$HOME", "\"$HOME\"", 1)
}

fn sha256_file(path: &Path) -> anyhow::Result<String> {
    let mut file = File::open(path)?;
    let mut digest = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let length = file.read(&mut buffer)?;
        if length == 0 {
            break;
        }
        digest.update(&buffer[..length]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

/// The `uname -s` and architecture a helper executable runs on, read from its
/// header: a little-endian ELF for Linux or a thin 64-bit Mach-O for macOS.
fn executable_target(path: &Path) -> anyhow::Result<(&'static str, &'static str)> {
    let mut file = File::open(path)?;
    let mut header = [0_u8; 20];
    file.read_exact(&mut header)?;
    if &header[..4] == b"\x7fELF" && header[5] == 1 {
        return match u16::from_le_bytes([header[18], header[19]]) {
            62 => Ok(("Linux", "x86_64")),
            183 => Ok(("Linux", "aarch64")),
            machine => bail!("unsupported ELF machine {machine}"),
        };
    }
    if header[..4] == 0xfeed_facf_u32.to_le_bytes() {
        return match u32::from_le_bytes([header[4], header[5], header[6], header[7]]) {
            0x0100_0007 => Ok(("Darwin", "x86_64")),
            0x0100_000c => Ok(("Darwin", "aarch64")),
            cpu => bail!("unsupported Mach-O CPU type {cpu:#x}"),
        };
    }
    bail!("helper artifact is neither a little-endian ELF nor a 64-bit Mach-O executable")
}

fn normalize_arch(value: &str) -> &str {
    match value {
        "amd64" | "x86_64" => "x86_64",
        "arm64" | "aarch64" => "aarch64",
        other => other,
    }
}

fn tmux_supported(version: &str) -> bool {
    let Some(version) = version.strip_prefix("tmux ") else {
        return false;
    };
    let mut parts = version.split(['.', 'a', 'b', 'c', 'd']);
    let major = parts.next().and_then(|value| value.parse::<u32>().ok());
    let minor = parts.next().and_then(|value| value.parse::<u32>().ok());
    matches!((major, minor), (Some(major), Some(minor)) if major > 3 || (major == 3 && minor >= 3))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, fs};
    #[cfg(unix)]
    use std::{os::unix::fs::PermissionsExt, process::Command};
    #[test]
    fn remote_partial_cleanup_runs_only_when_staging_fails() {
        let cleaned = Cell::new(false);
        let failure = cleanup_remote_partial_on_error::<()>(
            Err(anyhow::anyhow!(
                "uploaded helper failed version verification"
            )),
            || cleaned.set(true),
        );
        assert!(failure.is_err());
        assert!(cleaned.get(), "a failed staging transaction must clean up");

        cleaned.set(false);
        let success = cleanup_remote_partial_on_error(Ok(7), || cleaned.set(true));
        assert_eq!(success.unwrap(), 7);
        assert!(
            !cleaned.get(),
            "a published helper must not be removed as a partial"
        );
    }

    #[test]
    fn rejects_unsafe_targets_and_paths() {
        assert!(validate_target("workbox").is_ok());
        assert!(validate_target("-oProxyCommand=bad").is_err());
        assert!(validate_remote_path("$HOME/.local/bin/muxflow-host").is_ok());
        assert!(validate_remote_path("$HOME/../victim").is_err());
    }

    #[test]
    fn enforces_minimum_tmux_version() {
        assert!(tmux_supported("tmux 3.3a"));
        assert!(tmux_supported("tmux 3.7"));
        assert!(!tmux_supported("tmux 3.2"));
    }

    #[test]
    #[cfg(unix)]
    fn remote_probe_honors_an_absolute_tmux_override_without_a_login_shell() {
        let temporary = tempfile::tempdir().unwrap();
        let tmux = temporary.path().join("custom-tmux");
        fs::write(&tmux, b"#!/bin/sh\nprintf 'tmux 9.9\\n'\n").unwrap();
        fs::set_permissions(&tmux, fs::Permissions::from_mode(0o700)).unwrap();
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", remote_tmux_version_command()])
            .env("PATH", "/usr/bin:/bin")
            .env("MUXFLOW_TMUX_PATH", &tmux)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"tmux 9.9\n");
    }

    #[test]
    #[cfg(unix)]
    fn remote_probe_rejects_an_explicitly_empty_tmux_override() {
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", remote_tmux_version_command()])
            .env("PATH", "/usr/bin:/bin")
            .env("MUXFLOW_TMUX_PATH", "")
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("must be absolute"));
    }

    #[test]
    #[cfg(unix)]
    fn remote_probe_fallback_order_matches_the_runtime_resolver() {
        let script = remote_tmux_version_command();
        let fixed = script.find("/usr/local/bin/tmux").unwrap();
        let home = script.find("$HOME/.local/bin/tmux").unwrap();
        assert!(
            fixed < home,
            "fixed-prefix candidates must precede home candidates"
        );
        // macOS sshd runs commands without Homebrew or MacPorts on PATH.
        let homebrew = script.find("/opt/homebrew/bin/tmux").unwrap();
        assert!(homebrew < home);
        assert!(script.contains("/opt/local/bin/tmux"));
    }

    #[test]
    fn executable_target_reads_elf_and_mach_o_headers() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, header: &[u8]| {
            let path = dir.path().join(name);
            let mut bytes = header.to_vec();
            bytes.resize(64, 0);
            fs::write(&path, bytes).unwrap();
            path
        };
        let elf = |machine: u16| {
            let mut header = [0_u8; 20];
            header[..4].copy_from_slice(b"\x7fELF");
            header[5] = 1;
            header[18..20].copy_from_slice(&machine.to_le_bytes());
            header
        };
        let mach_o = |cpu: u32| {
            let mut header = [0_u8; 8];
            header[..4].copy_from_slice(&0xfeed_facf_u32.to_le_bytes());
            header[4..8].copy_from_slice(&cpu.to_le_bytes());
            header
        };
        for (name, header, expected) in [
            ("linux-x86_64", elf(62).to_vec(), ("Linux", "x86_64")),
            ("linux-aarch64", elf(183).to_vec(), ("Linux", "aarch64")),
            (
                "macos-aarch64",
                mach_o(0x0100_000c).to_vec(),
                ("Darwin", "aarch64"),
            ),
            (
                "macos-x86_64",
                mach_o(0x0100_0007).to_vec(),
                ("Darwin", "x86_64"),
            ),
        ] {
            assert_eq!(executable_target(&write(name, &header)).unwrap(), expected);
        }
        // A universal binary, a 32-bit ARM Mach-O and junk are all refused.
        for header in [
            0xcafe_babe_u32.to_be_bytes().to_vec(),
            mach_o(12).to_vec(),
            b"#!/bin/sh\n".to_vec(),
        ] {
            assert!(executable_target(&write("refused", &header)).is_err());
        }
    }

    #[test]
    #[cfg(unix)]
    fn remote_digest_falls_back_to_shasum() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("helper");
        fs::write(&file, b"helper bytes").unwrap();
        let expected = sha256_file(&file).unwrap();
        let script = remote_sha256(&file.display().to_string());
        let output = Command::new("sh").args(["-c", &script]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), expected);
        assert!(script.contains("shasum -a 256"));
    }
}

#[cfg(test)]
mod transaction_tests {
    use super::*;
    use std::cell::RefCell;
    struct Remote {
        commands: RefCell<Vec<String>>,
        digest: String,
        installed: bool,
        fail_restart: bool,
    }
    impl Transport for Remote {
        fn command(&self, script: &str) -> anyhow::Result<Vec<u8>> {
            self.commands.borrow_mut().push(script.into());
            if script.contains("os=$(uname") {
                return Ok(format!(
                    "Linux\nx86_64\ntmux 3.4\ngit version 2.40\n{}\n{{}}\n{}\n",
                    if self.installed {
                        "installed"
                    } else {
                        "absent"
                    },
                    if self.installed { "old" } else { "" }
                )
                .into_bytes());
            }
            if script.starts_with("{ if command -v sha256sum") {
                return Ok(self.digest.as_bytes().to_vec());
            }
            if script.starts_with("chmod 0700") {
                return Ok(br#"{"architecture":"x86_64"}"#.to_vec());
            }
            if script.contains("protocol-check")
                && self.fail_restart
                && !script.contains(".previous")
            {
                bail!("injected handshake failure");
            }
            Ok(Vec::new())
        }
        fn upload_independent(&self, _source: &Path, destination: &str) -> anyhow::Result<()> {
            self.commands
                .borrow_mut()
                .push(format!("upload:{destination}"));
            Ok(())
        }
    }
    fn artifact() -> (tempfile::TempDir, Options) {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("helper");
        let mut header = vec![0u8; 64];
        header[..4].copy_from_slice(b"\x7fELF");
        header[4] = 2;
        header[5] = 1;
        header[18..20].copy_from_slice(&62u16.to_le_bytes());
        std::fs::write(&path, header).unwrap();
        let digest = sha256_file(&path).unwrap();
        let options = Options {
            target: "fixture".into(),
            config: None,
            remote_path: DEFAULT_REMOTE_PATH.into(),
            artifact: Some(path),
            digest: Some(digest),
            allow_upgrade: false,
            expected_arch: Some("x86_64".into()),
            control_socket: None,
            test_fail_after_shutdown: false,
        };
        (root, options)
    }
    #[test]
    fn existing_helper_requires_consent_before_upload() {
        let (_root, options) = artifact();
        let remote = Remote {
            commands: RefCell::default(),
            digest: options.digest.clone().unwrap(),
            installed: true,
            fail_restart: false,
        };
        assert!(
            install(&remote, &options)
                .unwrap_err()
                .to_string()
                .contains("allow-upgrade")
        );
        assert!(
            !remote
                .commands
                .borrow()
                .iter()
                .any(|c| c.starts_with("upload:"))
        );
    }
    #[test]
    fn invalid_local_digest_never_contacts_remote() {
        let (_root, mut options) = artifact();
        options.digest = Some("0".repeat(64));
        let remote = Remote {
            commands: RefCell::default(),
            digest: String::new(),
            installed: false,
            fail_restart: false,
        };
        assert!(install(&remote, &options).is_err());
        assert!(remote.commands.borrow().is_empty());
    }
    #[test]
    fn failed_restart_rolls_back_using_the_shared_transaction() {
        let (_root, mut options) = artifact();
        options.allow_upgrade = true;
        let remote = Remote {
            commands: RefCell::default(),
            digest: options.digest.clone().unwrap(),
            installed: true,
            fail_restart: true,
        };
        let error = format!("{:#}", install(&remote, &options).unwrap_err());
        assert!(error.contains("[rollback=restored]"), "{error}");
        assert!(
            remote
                .commands
                .borrow()
                .iter()
                .any(|c| c.contains(".previous") && c.contains("mv -f"))
        );
    }
}
