# gpui-pre-windows 0.3.12

Vendored from the published crate used by `gpui-kit` 0.10.0. Patched through
`[patch.crates-io]` in the root `Cargo.toml`.

**Why:** `Window::zoom_window()` promises to toggle maximization, but this
Windows backend always calls `ShowWindowAsync(SW_MAXIMIZE)`. Muxflow's restore
button and Window → Zoom therefore cannot restore a maximized window.

**Change:** `WindowsWindow::zoom` in `src/window.rs` uses `SW_RESTORE` when the
visible window is already maximized, and `SW_MAXIMIZE` otherwise. The existing
placement handling for windows that are not yet visible is unchanged.

**Remove it** (this directory and the root patch/exclude entries) when the
pinned upstream backend implements the zoom toggle. The native title-bar
regression in `tests/release/test-windows-startup.ps1` exercises both directions
through the actual accessible window buttons.

Upstream code is Apache-2.0, see `LICENSE-APACHE`.
