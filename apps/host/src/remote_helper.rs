use anyhow::{Context, bail};
use remote_helper::{install, parse_options, probe, validate_target};
use std::{
    fs::{self, File},
    io::Write,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;
pub fn run_cli(arguments: Vec<String>) -> anyhow::Result<()> {
    let action = arguments
        .first()
        .map(String::as_str)
        .context("usage: muxflow-host helper <probe|install> TARGET [options]")?;
    let options = parse_options(&arguments[1..])?;
    let connection = SshControl::start(
        &options.target,
        options.config.as_deref(),
        options.control_socket.as_deref(),
    )?;
    match action {
        "probe" => {
            println!(
                "{}",
                serde_json::to_string_pretty(&probe(&connection, &options.remote_path)?)?
            );
            Ok(())
        }
        "install" => {
            println!("{}", install(&connection, &options)?);
            Ok(())
        }
        _ => bail!("unknown helper action {action}"),
    }
}

struct SshControl {
    target: String,
    config: Option<PathBuf>,
    socket: PathBuf,
    borrowed_identity: Option<SocketIdentity>,
    owned_master: Option<OwnedControlMaster>,
}

#[derive(Debug)]
struct OwnedControlMaster {
    child: Child,
    socket_identity: SocketIdentity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SocketIdentity {
    device: u64,
    inode: u64,
}

impl SshControl {
    fn start(
        target: &str,
        config: Option<&Path>,
        shared_socket: Option<&Path>,
    ) -> anyhow::Result<Self> {
        validate_target(target)?;
        if let Some(socket) = shared_socket {
            let borrowed_identity = safe_socket_identity(socket)?.with_context(|| {
                format!(
                    "borrowed OpenSSH control socket is missing: {}",
                    socket.display()
                )
            })?;
            let borrowed = Self {
                target: target.into(),
                config: config.map(ToOwned::to_owned),
                socket: socket.to_owned(),
                borrowed_identity: Some(borrowed_identity),
                owned_master: None,
            };
            if borrowed.check_control_master()? {
                return Ok(borrowed);
            }
            bail!(
                "borrowed OpenSSH control socket is not responsive; its owner must revalidate it"
            );
        }

        // OpenSSH appends a temporary suffix while creating a control socket;
        // keep this path short enough for Linux's 108-byte AF_UNIX limit.
        let runtime =
            PathBuf::from(format!("/tmp/muxflow-{}", unsafe { libc::geteuid() })).join("ssh");
        crate::paths::prepare_runtime_dir(&runtime)?;
        let socket = runtime.join(format!("control-{}.sock", Uuid::new_v4()));
        if safe_socket_identity(&socket)?.is_some() {
            bail!("refusing an existing private OpenSSH control-socket path");
        }
        let mut value = Self {
            target: target.into(),
            config: config.map(ToOwned::to_owned),
            socket,
            borrowed_identity: None,
            owned_master: None,
        };
        // `ControlPersist=no`, overriding any value in the user's ssh_config, for
        // the reason the desktop's control-master lane documents: `ControlPersist`
        // makes OpenSSH daemonize once the socket exists, so this
        // child exits while the real master keeps running reparented to init.
        // Everything below owns `child` as if it were the master — the loop
        // reads an exit as "died before creating its socket", and `Drop` kills
        // it and unlinks the socket it believes it owns. Under `ControlPersist`
        // both are wrong: establishment becomes a race between the socket
        // appearing and the child exiting, and a shutdown can unlink the socket
        // of a master that is still serving. Staying in the foreground makes
        // this type's ownership real.
        let mut child = value
            .base_command()
            .args([
                "-M",
                "-N",
                "-o",
                "ControlMaster=yes",
                "-o",
                "ControlPersist=no",
            ])
            .arg("-S")
            .arg(&value.socket)
            .arg(&value.target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("start OpenSSH control master")?;
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            match safe_socket_identity(&value.socket) {
                Ok(Some(socket_identity)) => {
                    value.owned_master = Some(OwnedControlMaster {
                        child,
                        socket_identity,
                    });
                    return Ok(value);
                }
                Ok(None) => {}
                Err(error) => {
                    terminate_child_bounded(child, None);
                    return Err(error);
                }
            }
            match child.try_wait() {
                Ok(Some(_)) => {
                    bail!("OpenSSH control master exited before creating its socket");
                }
                Ok(None) => {}
                Err(error) => {
                    terminate_child_bounded(child, None);
                    return Err(error.into());
                }
            }
            if Instant::now() >= deadline {
                terminate_child_bounded(child, None);
                bail!("OpenSSH control master timed out before creating its socket");
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn check_control_master(&self) -> anyhow::Result<bool> {
        self.validate_control_socket()?;
        let mut command = self.multiplexed_command();
        command
            .args(["-O", "check"])
            .arg(&self.target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        run_control_command(command, Duration::from_secs(2))
    }

    fn command(&self, script: &str) -> anyhow::Result<Vec<u8>> {
        self.validate_control_socket()?;
        let output = self
            .multiplexed_command()
            .arg("-T")
            .arg(&self.target)
            .arg(script)
            .output()?;
        if !output.status.success() {
            bail!(
                "remote command failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(output.stdout)
    }

    fn upload_independent(&self, source: &Path, destination: &str) -> anyhow::Result<()> {
        let mut command = self.base_command();
        command
            .args(["-T", "-o", "ControlMaster=no", "-o", "ControlPath=none"])
            .arg(&self.target)
            .arg(format!("cat > {destination}"));
        upload_helper_file(command, source)
    }

    fn base_command(&self) -> Command {
        let mut command = Command::new("ssh");
        if let Some(config) = &self.config {
            command.arg("-F").arg(config);
        }
        command.args([
            "-o",
            "BatchMode=yes",
            "-o",
            // Match the desktop transport: a brief stall during the separate
            // upload must not kill SSH before it can finish the helper update.
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=3",
        ]);
        command
    }

    fn multiplexed_command(&self) -> Command {
        let mut command = self.base_command();
        // `-S` alone still inherits ControlMaster=auto from user config. If the
        // borrowed owner disappears in the narrow gap after validation, that
        // would create an untracked master at its path. A mux client never
        // needs to become a master, and `ProxyCommand=false` makes the missing-
        // socket fallback fail closed instead of opening a direct connection.
        command
            .args(["-o", "ControlMaster=no", "-o", "ProxyCommand=false"])
            .arg("-S")
            .arg(&self.socket);
        command
    }

    fn validate_control_socket(&self) -> anyhow::Result<()> {
        let expected_identity = self.borrowed_identity.or_else(|| {
            self.owned_master
                .as_ref()
                .map(|owned| owned.socket_identity)
        });
        if let Some(identity) = expected_identity
            && safe_socket_identity(&self.socket)? != Some(identity)
        {
            bail!("OpenSSH control socket disappeared or was replaced");
        }
        Ok(())
    }
}

impl Drop for SshControl {
    fn drop(&mut self) {
        if let Some(owned) = self.owned_master.take() {
            terminate_child_bounded(owned.child, Some((&self.socket, owned.socket_identity)));
        }
    }
}

/// Close upload stdin and collect SSH's explanation even when copying fails.
/// Returning directly from `copy` loses stderr and leaves the child unreaped.
fn upload_helper_file(mut command: Command, source: &Path) -> anyhow::Result<()> {
    let mut file = File::open(source).context("read helper artifact for upload")?;
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("start helper upload")?;
    let mut input = child.stdin.take().context("SSH upload stdin unavailable")?;
    let copied = std::io::copy(&mut file, &mut input).and_then(|_| input.flush());
    drop(input);
    let output = child.wait_with_output().context("wait for helper upload")?;
    let detail = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        bail!(
            "helper upload failed ({}): {}",
            output.status,
            detail.trim()
        );
    }
    copied.with_context(|| {
        let detail = detail.trim();
        if detail.is_empty() {
            "helper upload failed while copying the artifact".to_owned()
        } else {
            format!("helper upload failed while copying the artifact: {detail}")
        }
    })?;
    Ok(())
}

fn run_control_command(mut command: Command, timeout: Duration) -> anyhow::Result<bool> {
    let mut child = command.spawn()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status.success()),
            Ok(None) => {}
            Err(error) => {
                terminate_child_bounded(child, None);
                return Err(error.into());
            }
        }
        if Instant::now() >= deadline {
            terminate_child_bounded(child, None);
            return Ok(false);
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn terminate_child_bounded(mut child: Child, owned_socket: Option<(&Path, SocketIdentity)>) {
    let _ = child.kill();
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => {
                if let Some((socket, identity)) = owned_socket {
                    remove_socket_if_identity(socket, identity);
                }
                return;
            }
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                let socket = owned_socket.map(|(path, identity)| (path.to_owned(), identity));
                let _ = thread::Builder::new()
                    .name("ssh-helper-master-reaper".into())
                    .spawn(move || {
                        let _ = child.wait();
                        if let Some((socket, identity)) = socket {
                            remove_socket_if_identity(&socket, identity);
                        }
                    });
                return;
            }
        }
    }
}

fn safe_socket_identity(socket: &Path) -> anyhow::Result<Option<SocketIdentity>> {
    let metadata = match fs::symlink_metadata(socket) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if !metadata.file_type().is_socket()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o077 != 0
    {
        bail!("refusing an unowned or unsafe OpenSSH control socket");
    }
    Ok(Some(SocketIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
    }))
}

fn remove_socket_if_identity(socket: &Path, owned_identity: SocketIdentity) {
    if safe_socket_identity(socket).ok().flatten() == Some(owned_identity) {
        let _ = fs::remove_file(socket);
    }
}

impl remote_helper::Transport for SshControl {
    fn command(&self, script: &str) -> anyhow::Result<Vec<u8>> {
        SshControl::command(self, script)
    }
    fn upload_independent(&self, source: &Path, destination: &str) -> anyhow::Result<()> {
        SshControl::upload_independent(self, source, destination)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        os::unix::{fs::PermissionsExt, net::UnixListener},
        sync::mpsc,
    };

    #[test]
    fn upload_preserves_ssh_error_when_the_child_stops_reading() {
        let temporary = tempfile::tempdir().unwrap();
        let artifact = temporary.path().join("helper");
        fs::write(&artifact, vec![0_u8; 1024 * 1024]).unwrap();
        let mut command = Command::new("sh");
        command.args([
            "-c",
            "exec 0<&-; echo 'Connection to fixture timed out' >&2; exit 255",
        ]);
        let error = upload_helper_file(command, &artifact).unwrap_err();
        let message = format!("{error:#}");
        assert!(
            message.contains("Connection to fixture timed out"),
            "{message}"
        );
        assert!(message.contains("255"), "{message}");
    }

    #[test]
    fn upload_checks_the_child_result_after_all_bytes_are_copied() {
        let temporary = tempfile::tempdir().unwrap();
        let artifact = temporary.path().join("helper");
        fs::write(&artifact, b"artifact").unwrap();
        let mut command = Command::new("sh");
        command.args(["-c", "cat >/dev/null; echo 'remote disk full' >&2; exit 1"]);
        let error = upload_helper_file(command, &artifact).unwrap_err();
        assert!(error.to_string().contains("remote disk full"));
    }

    #[test]
    fn upload_delivers_the_complete_artifact_before_success() {
        let temporary = tempfile::tempdir().unwrap();
        let artifact = temporary.path().join("helper");
        let received = temporary.path().join("received");
        let bytes: Vec<_> = (0..=255).cycle().take(256 * 1024).collect();
        fs::write(&artifact, &bytes).unwrap();
        let mut command = Command::new("sh");
        command
            .args(["-c", "cat > \"$1\"", "upload-test"])
            .arg(&received);
        upload_helper_file(command, &artifact).unwrap();
        assert_eq!(fs::read(received).unwrap(), bytes);
    }

    #[test]
    fn nonresponsive_borrowed_socket_returns_promptly_without_mutation() {
        let temporary = tempfile::tempdir().unwrap();
        let socket = temporary.path().join("borrowed.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
        let original_identity = safe_socket_identity(&socket).unwrap().unwrap();
        let (accepted_sender, accepted_receiver) = mpsc::channel();
        let (release_sender, release_receiver) = mpsc::channel();
        let server = thread::spawn(move || {
            let (_stream, _) = listener.accept().unwrap();
            accepted_sender.send(()).unwrap();
            let _ = release_receiver.recv();
        });

        let started = Instant::now();
        let error = SshControl::start(
            "nonresponsive-host",
            Some(Path::new("/dev/null")),
            Some(&socket),
        )
        .err()
        .expect("a nonresponsive borrowed socket must be refused");

        assert!(error.to_string().contains("not responsive"), "{error:#}");
        assert!(started.elapsed() < Duration::from_secs(3));
        accepted_receiver
            .recv_timeout(Duration::from_secs(1))
            .unwrap();
        assert_eq!(
            safe_socket_identity(&socket).unwrap(),
            Some(original_identity),
            "borrowed sockets must never be unlinked or replaced"
        );
        release_sender.send(()).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn owned_teardown_preserves_a_replacement_inode() {
        let temporary = tempfile::tempdir().unwrap();
        let socket = temporary.path().join("owned.sock");
        let original_listener = UnixListener::bind(&socket).unwrap();
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
        let original_identity = safe_socket_identity(&socket).unwrap().unwrap();
        let child = Command::new("sh").args(["-c", "sleep 5"]).spawn().unwrap();
        let control = SshControl {
            target: "unused-host".into(),
            config: None,
            socket: socket.clone(),
            borrowed_identity: None,
            owned_master: Some(OwnedControlMaster {
                child,
                socket_identity: original_identity,
            }),
        };
        // Unlink but keep the original listener bound until the replacement
        // exists: the bound socket pins its inode, so a filesystem that reuses
        // freed inode numbers (ext4, unlike tmpfs) cannot hand it out again.
        fs::remove_file(&socket).unwrap();
        let replacement_listener = UnixListener::bind(&socket).unwrap();
        drop(original_listener);
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
        let replacement_identity = safe_socket_identity(&socket).unwrap().unwrap();

        drop(control);

        assert_eq!(
            safe_socket_identity(&socket).unwrap(),
            Some(replacement_identity)
        );
        drop(replacement_listener);
    }

    #[test]
    fn mux_clients_override_auto_master_config_and_fail_if_the_socket_disappears() {
        let temporary = tempfile::tempdir().unwrap();
        let socket = temporary.path().join("borrowed-auto.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
        let borrowed_identity = safe_socket_identity(&socket).unwrap().unwrap();
        let config = temporary.path().join("ssh-config");
        fs::write(
            &config,
            "Host *\n  ControlMaster auto\n  ControlPersist 60\n  ProxyCommand ignored-proxy\n",
        )
        .unwrap();
        let control = SshControl {
            target: "configured-host".into(),
            config: Some(config),
            socket: socket.clone(),
            borrowed_identity: Some(borrowed_identity),
            owned_master: None,
        };
        let arguments: Vec<_> = control
            .multiplexed_command()
            .get_args()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        assert!(
            arguments
                .windows(2)
                .any(|pair| pair == ["ControlMaster=no", "-o"])
        );
        assert!(arguments.iter().any(|value| value == "ProxyCommand=false"));
        let effective = control
            .multiplexed_command()
            .arg("-G")
            .arg(&control.target)
            .output()
            .unwrap();
        assert!(effective.status.success());
        let effective = String::from_utf8(effective.stdout).unwrap();
        assert!(effective.lines().any(|line| line == "controlmaster false"));
        assert!(effective.lines().any(|line| line == "proxycommand false"));

        drop(listener);
        fs::remove_file(&socket).unwrap();
        let error = control.command("true").unwrap_err();
        assert!(error.to_string().contains("disappeared or was replaced"));
        assert!(
            !socket.exists(),
            "a mux client must not recreate its socket"
        );
    }
}
