//! tmux discovery and control-mode primitives.
//!
//! This crate deliberately does not decode terminal output as UTF-8. tmux control
//! mode is a byte protocol and the renderer is responsible for terminal decoding.
//!
//! Protocol parsing, snapshots, layout and replay also build on Windows. Local
//! executable discovery and spawning tmux are available only on Unix; a native
//! Windows desktop receives snapshots from its remote Unix host.

mod control;
mod discovery;
#[cfg(unix)]
mod executable;
mod input;
mod layout;
mod replay;

pub use control::{
    CommandTag, ControlDispatcher, ControlParseError, ControlParser, ControlRecord, DispatchEvent,
    unescape_output,
};
pub use discovery::{
    BatchedDiscovery, Pane, Session, TmuxSnapshot, Window, batched_discovery_args, discover_with,
    parse_batched_discovery,
};
#[cfg(unix)]
pub use discovery::{discover, discover_with_socket_name};
#[cfg(unix)]
pub use executable::{
    ExecutableError, TmuxExecutableError, resolve_executable, tmux_command, tmux_executable,
};
pub use input::{DESKTOP_INPUT_COALESCE_BYTES, HOST_INPUT_COALESCE_BYTES, MAX_INPUT_REQUEST_BYTES};
pub use layout::{LayoutAxis, LayoutNode, LayoutParseError, parse_layout};
pub use replay::{
    BufferedOutput, OutputDisposition, PaneDegradation, PaneDegradationCause, PaneResource,
    PaneResourceState, PaneResourceStore, REVEAL_TAIL_BOUND, ReplayBatch, ScreenSeeder,
    VisibilityCheckpoint,
};
