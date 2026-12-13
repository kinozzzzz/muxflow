//! Windows OpenSSH uses independent sessions. A lease records the profile,
//! never claims to own or reuse a Unix control socket.
use crate::connection::ConnectionSpec;
use std::process::Command;

pub(in crate::connection) struct SshLease {
    target: String,
    config: Option<String>,
}
impl SshLease {
    pub(in crate::connection) fn configure(
        &self,
        command: &mut Command,
        target: &str,
        config: Option<&str>,
    ) -> Result<(), String> {
        if self.target != target || self.config.as_deref() != config {
            return Err("SSH lease does not match requested profile".into());
        }
        super::apply_control_lane_options(command);
        command.args(["-o", "ControlMaster=no", "-o", "ControlPath=none"]);
        Ok(())
    }
    pub(in crate::connection) fn require_revalidation(&self) { /* Next bridge always authenticates a fresh session. */
    }
}
pub(in crate::connection) fn acquire_control_master(
    connection: &ConnectionSpec,
) -> Result<Option<SshLease>, String> {
    acquire_control_master_cancellable(connection, || false)
}
pub(in crate::connection) fn acquire_control_master_cancellable(
    connection: &ConnectionSpec,
    cancelled: impl Fn() -> bool,
) -> Result<Option<SshLease>, String> {
    connection.validate()?;
    if cancelled() {
        return Err("SSH connection cancelled".into());
    }
    match connection {
        ConnectionSpec::Local => Ok(None),
        ConnectionSpec::Ssh {
            target,
            config_path,
            ..
        } => {
            crate::windows::ensure_process_job()?;
            Ok(Some(SshLease {
                target: target.clone(),
                config: config_path.clone(),
            }))
        }
    }
}
pub(crate) fn discard_owned_control_masters() {}
pub fn close_all_control_masters() {}
pub fn spawn_orphan_reaper() {} // Kernel job ownership also covers abnormal exit.
