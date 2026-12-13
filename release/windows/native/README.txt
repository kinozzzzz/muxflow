Muxflow native Windows development build (x86-64)

This artifact contains the MSVC-linked executable, BUILD.json and SHA256SUMS.
Verify the executable in PowerShell with:
  Get-FileHash .\muxflow-gpui.exe -Algorithm SHA256
Compare the result with SHA256SUMS or the sha256 field in BUILD.json.

This is an unsigned development executable, not an installer or a release
package. GUI acceptance has not been performed. Runtime dependencies and
installation on a clean Windows machine still need validation.

The first backend connects through Windows OpenSSH to Linux/macOS SSH hosts.
Local PowerShell/ConPTY sessions are not supported. Configure SSH authentication
and verify the remote host fingerprint under the same Windows user first.

This build requires a remote muxflow-host built from the same source revision.
For development helper installation, set ADE_HOST_HELPER_LINUX_X86_64_PATH,
ADE_HOST_HELPER_LINUX_AARCH64_PATH or ADE_HOST_HELPER_MACOS_AARCH64_PATH to the
matching helper file before launching. Do not substitute an older release.
See docs/windows-native.md in the source checkout for the acceptance checklist.
