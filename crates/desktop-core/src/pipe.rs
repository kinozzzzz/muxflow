//! Bounded synchronous pipe polling used by both protocol lanes.
#[cfg(unix)]
pub(crate) use std::os::fd::{AsRawFd as AsPipe, RawFd as PipeHandle};
#[cfg(windows)]
pub(crate) use std::os::windows::io::{AsRawHandle as AsPipe, RawHandle as PipeHandle};
#[cfg(unix)]
pub(crate) fn handle(pipe: &impl AsPipe) -> PipeHandle {
    pipe.as_raw_fd()
}
#[cfg(windows)]
pub(crate) fn handle(pipe: &impl AsPipe) -> PipeHandle {
    pipe.as_raw_handle()
}

pub(crate) fn nonblocking(handle: PipeHandle) -> Result<(), String> {
    #[cfg(unix)]
    unsafe {
        let flags = libc::fcntl(handle, libc::F_GETFL);
        if flags < 0 || libc::fcntl(handle, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
    }
    #[cfg(windows)]
    unsafe {
        // Anonymous pipes are named byte pipes underneath. NOWAIT keeps this
        // synchronous polling loop bounded; no overlapped operation is issued.
        let mode = windows_sys::Win32::System::Pipes::PIPE_NOWAIT;
        if windows_sys::Win32::System::Pipes::SetNamedPipeHandleState(
            handle,
            &mode,
            std::ptr::null(),
            std::ptr::null(),
        ) == 0
        {
            return Err(std::io::Error::last_os_error().to_string());
        }
    }
    Ok(())
}
pub(crate) fn would_block(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::WouldBlock
        || (cfg!(windows) && error.raw_os_error() == Some(232))
}
pub(crate) fn wait(handle: PipeHandle, write: bool, milliseconds: i32) -> Result<(), String> {
    #[cfg(unix)]
    unsafe {
        let mut descriptor = libc::pollfd {
            fd: handle,
            events: if write { libc::POLLOUT } else { libc::POLLIN },
            revents: 0,
        };
        if libc::poll(&mut descriptor, 1, milliseconds) < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::Interrupted {
                return Err(error.to_string());
            }
        }
    }
    #[cfg(windows)]
    {
        let _ = (handle, write);
        std::thread::sleep(std::time::Duration::from_millis(milliseconds as u64));
    }
    Ok(())
}
