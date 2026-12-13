# Windows with WSL2/WSLg (experimental)

This route runs Muxflow's GPUI desktop and its matching Linux host helper in
WSL2. WSLg displays the app on the Windows desktop. **Local** means the selected
WSL distribution; SSH profiles connect from that distribution to Linux/macOS
hosts. This is not a native Windows `.exe` or support for Windows-hosted tmux.

The launcher and failure paths have automated tests. An end-to-end Windows
hardware acceptance run is still required before this route is release-claimed.

## Prepare Windows

Use an x86-64 PC with Windows 11, or Windows 10 build 19044 or newer, and
Ubuntu 24.04 or newer under WSL2. WSLg's Windows requirements and graphics
driver setup are documented by [Microsoft](https://learn.microsoft.com/en-us/windows/wsl/tutorials/gui-apps).
The Linux desktop package needs glibc 2.39+, so Ubuntu 22.04 is too old.

In an administrator PowerShell, if WSL is not already installed:

```powershell
wsl --install -d Ubuntu-24.04
```

Restart if requested. Open Ubuntu once and create a regular Linux user and
password. For an existing WSL installation:

```powershell
wsl --update
wsl --list --verbose
```

The selected distribution must show version **2**. Convert it explicitly if
needed: `wsl --set-version Ubuntu-24.04 2`. The Muxflow launcher does not install
WSL, convert distributions, change the default user, or reboot Windows.

## Build and install the current source

The normal release installer downloads published binaries. It cannot install
uncommitted code from this checkout. To test the WSL changes before a release,
use a **test bundle built from the current source**:

- Locally, on x86-64 Ubuntu 24.04 with the pinned Rust toolchain, the Linux
  development libraries, Node, Docker access and cargo-about 0.9.3 installed:
  `bash release/windows/build-test-package.sh`. It builds the desktop and its
  matching compatible helper using the existing Linux release builder, then
  copies the launcher and acceptance scripts beside the archive and checksum.
- In GitHub Actions, manually run **windows-wsl-test-package** on the branch
  containing these changes. Download and extract its artifact. The workflow
  builds the selected committed ref; local uncommitted changes require a local
  build. It checks the Linux package and performs the existing Linux real-window
  smoke test. This is not a Windows/WSLg acceptance pass.

The output folder includes BUILD.json (revision, dirty-worktree flag, package
and binary SHA256 values, and compiler), a .tar.gz, its .sha256, muxflow.ps1,
wsl.sh and acceptance.ps1. Both binaries are built together; an ambient helper override
cannot substitute an old helper. No Windows code signing or native .exe is
implied by this bundle.

Copy/extract the whole folder onto Windows. In PowerShell in that folder:

```powershell
$package = (Get-ChildItem *.tar.gz).FullName
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\muxflow.ps1 -Action Install -Package $package
.\muxflow.ps1 -Action Check
.\muxflow.ps1
```

The local package is hashed in Windows, checked against the adjacent .sha256
when present, copied into a private Linux temporary directory and checked again
before extraction. An optional `-PackageSha256 <hash>` lets you supply the
expected digest explicitly. Absolute/traversal paths, links, special files,
duplicate entries and multiple archive roots are rejected. The inner checksums
are checked before the package installer runs. Install only a package from a
trusted source: a checksum establishes integrity, not publisher identity.

The install action asks sudo to install Ubuntu runtime libraries, tmux,
OpenSSH, fonts and diagnostic tools. The package installer retains its ownership
checks and upgrade rollback. Binaries go under the Linux user's ~/.local.
Windows administrator rights are not needed for this step. No agent skill or
SSH credentials are copied automatically. Reinstall the same local bundle to
test upgrades without replacing it with a published build lacking these changes.

For a published release instead of a source test, from the repository:

```powershell
.\release\windows\muxflow.ps1 -Action Install
# Or pin a published release (without the v):
.\release\windows\muxflow.ps1 -Action Install -Version 0.1.45
```

Use `-Distribution Ubuntu` (or the actual installed name) consistently for all
commands when it differs from Ubuntu-24.04. The scripts work in Windows
PowerShell 5.1 or PowerShell 7. The one-process ExecutionPolicy Bypass invocation
above does not change the machine's execution policy.

## Desktop entry and saved graphics settings

After installation, choose **Muxflow WSL** under the distribution in the Windows
Start menu. This entry calls the same installed launcher as the PowerShell path,
starts in the Linux home, applies saved rendering settings and records startup
failures. The ordinary package's **Muxflow** entry remains untouched so package
ownership checks still work; use **Muxflow WSL** for the added launcher behavior.

```powershell
# Persist for subsequent launches, including the Start menu:
.\muxflow.ps1 -Action Configure -Rendering Software
.\muxflow.ps1 -Action Configure -Rendering Auto
# Override for only this launch:
.\muxflow.ps1 -SoftwareRendering
```

The default Rendering Saved preserves the last configured choice, including
across reinstalls. The launcher, preference and private launch logs are under
~/.local/share/muxflow-wsl. Logs retain the current and ten previous launches.
A failed startup reports the log and attempts to open it in Windows. Log contents
stay on this computer and may include local paths; inspect them before sharing.

## First SSH connection

Check authentication from the **same distribution and user** the app uses:

```powershell
.\muxflow.ps1 -Action CheckSsh -SshTarget devbox
```

The probe uses BatchMode, a connection timeout and StrictHostKeyChecking=yes.
It never accepts an unknown host key or imports Windows credentials. On a new
host, run `wsl -d Ubuntu-24.04 --exec ssh devbox`, verify the host fingerprint and
complete key/agent setup, then repeat the probe. In the app, add the same alias,
use Check helper and the reviewed Install helper flow. The probe's remote
command is only true; it does not install or modify anything on the host.

## Using the app

- Keep projects in `/home/<user>/...` when practical. Windows drives are
  available as `/mnt/c/...`; file dialogs and terminal paths use Linux spelling.
- SSH reads the Linux user's `~/.ssh/config`, keys and agent. Windows OpenSSH
  configuration and Windows `ssh-agent` are not imported automatically. Run
  `ssh <host>` inside the selected distribution first to establish trust and
  confirm authentication before adding the profile.
- Text clipboard integration comes from WSLg. Windows Explorer file-copy and
  screenshot formats are not guaranteed to appear as Linux clipboard formats;
  use the file picker through `/mnt/c/...` if paste does not expose the file.
- Browser links use Windows `explorer.exe`. Opening a completed download or its
  folder converts the Linux path with `wslpath -w` first. WSL interoperability
  and access to Windows executables must be enabled. No command shell interprets
  the URL or filename; normal Linux continues to use `xdg-open`.
- Install/Configure initializes an unconfigured Downloads location to ~/Downloads
  and preserves an existing custom location. Downloads and app settings remain
  in the distribution. Windows can browse
  them through `\\wsl.localhost\<distribution>\home\<user>`. Native Windows toast
  notifications are not implemented by this route.
- Closing the window preserves tmux sessions. `wsl --shutdown`, terminating the
  distribution, or rebooting Windows stops local WSL processes. Remote sessions
  stay on their remote hosts.

## Graphics and troubleshooting

If no window appears, check `wsl --list --verbose`, run `wsl --update`, and
verify GUI support is enabled. The launcher checks WSLg, the user, architecture,
glibc, shared libraries, helper startup and the configured download directory
before starting. A Check result is a preflight,
not proof that graphics, SSH authentication or every shared library works.

For a blank window or a broken GPU driver, try:

```powershell
.\muxflow.ps1 -SoftwareRendering
```

This sets `VK_DRIVER_FILES=/dev/null` and `LIBGL_ALWAYS_SOFTWARE=1` for this
launch only, using the Linux software OpenGL path. Normal launches retain the
renderer defaults. Software rendering can use substantially more CPU.

Collect preflight and bounded Vulkan/OpenGL diagnostic output with:

```powershell
.\muxflow.ps1 -Action Diagnose
```

A graphics probe is diagnostic evidence; it does not prove that Muxflow renders
correctly. For a real acceptance run:

```powershell
.\acceptance.ps1 -Interactive -SshTarget devbox
```

The guided checklist covers visible rendering/scaling, terminal interactions,
Chinese input, text clipboard, local session persistence, SSH/helper setup,
Windows file uploads/downloads, browser/Explorer actions, Start menu/rendering
preferences, sleep/network recovery and reinstalling the same package. Use
throwaway sessions/files for this test. Pass/fail/skip observations and logs go
into a timestamped muxflow-wsl-evidence folder, with no automatic upload.
Without -Interactive the manual cases remain not_run and the overall result
cannot be passed. A Linux build/smoke result never fills in these manual results.
When BUILD.json is present, acceptance also compares both installed binary hashes with the test
bundle; testing a different installed release cannot yield a passing result.
Screenshots/file-copy clipboard formats and native Windows notifications remain
outside the first usable-version claim.

Install again to update. The app updater installs a published release, so do
not use it to validate an unreleased test build. To uninstall, keeping app
settings and the saved renderer/logs:

```powershell
.\muxflow.ps1 -Action Uninstall
```

This runs the existing package uninstaller first; its hook/daemon/ownership
checks still apply. Only after success does it remove the extra WSL menu entry
and installed launcher. Do not use wsl --unregister to remove Muxflow: that
deletes the entire distribution.

## Native Windows port

The [native development workflow](windows-native.md) now includes the Windows
OpenSSH transport, bounded pipes and job lifetime management, shared remote helper
installation, Windows file transfer/persistence, and desktop platform integration.
First launch offers SSH profiles; local PowerShell/ConPTY sessions are outside this
backend. The existing WSL package remains an independent experimental route.

Native backend tests and full desktop compiler checks run in the Windows workflow.
A Release build can be requested manually. Native GUI acceptance (including IME,
DPI, sleep/resume and file dialogs), packaging, signing and Windows update rollback
remain release gates. Cross-compilation alone does not establish those results.
