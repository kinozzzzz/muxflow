Muxflow WSL test bundle

This folder contains a Linux desktop package and its matching host helper,
built together from the source identified in BUILD.json. It is not a Windows
native executable. Windows/WSLg acceptance has NOT been performed by the build.

1. Prepare Windows 11 (x86-64) and Ubuntu 24.04 under WSL2:
     wsl --install -d Ubuntu-24.04
   Restart if requested, open Ubuntu and create a regular Linux user.

2. In PowerShell, cd to this extracted folder, then install its local package:
     $package = (Get-ChildItem *.tar.gz).FullName
     powershell -NoProfile -ExecutionPolicy Bypass -File .\muxflow.ps1 -Action Install -Package $package
   The .sha256 file is checked, and the copied package is checked again in WSL.
   Only install a test package from a source you trust; checksums detect changes,
   not the identity of the publisher.

3. Open "Muxflow WSL" from the Windows Start menu, or run:
     .\muxflow.ps1
   It uses the saved renderer and writes private launch logs. For a blank window:
     .\muxflow.ps1 -Action Configure -Rendering Software
   Choose Auto to restore normal renderer selection.

4. Verify SSH inside this distribution:
     .\muxflow.ps1 -Action CheckSsh -SshTarget devbox
   No keys are copied and no host keys are automatically trusted.

5. Run diagnostics and the guided acceptance checklist:
     .\muxflow.ps1 -Action Diagnose
     .\acceptance.ps1 -Interactive -SshTarget devbox
   Without -Interactive, manual checks stay "not_run", never "passed".
   Reports stay on your computer; inspect them before sharing.

Use -Distribution consistently if your Ubuntu has a different name.
See WINDOWS.md for details, limitations, source builds and uninstalling.
