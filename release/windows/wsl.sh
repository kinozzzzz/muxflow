#!/usr/bin/env bash
# Shared by PowerShell and the installed WSLg menu entry. No credentials are copied.
set -euo pipefail

fail() { printf 'muxflow: %s\n' "$*" >&2; exit 1; }
support_dir() { printf '%s/.local/share/muxflow-wsl\n' "$HOME"; }
desktop_file() { printf '%s/.local/share/applications/muxflow-wsl.desktop\n' "$HOME"; }
default_downloads() { printf '%s/Downloads\n' "$HOME"; }
app_binary() { printf '%s/.local/bin/muxflow\n' "$HOME"; }
uninstall_script() { printf '%s/.local/lib/muxflow/uninstall.sh\n' "$HOME"; }
host_binary() { printf '%s/.local/bin/muxflow-host\n' "$HOME"; }
has_wslg() { [[ -d /mnt/wslg && ( -n ${WAYLAND_DISPLAY:-} || -n ${DISPLAY:-} ) ]]; }

check_environment() {
  case "$(uname -r)" in
    *[Mm]icrosoft*|*WSL*) ;;
    *) fail 'This entry point needs WSL2. Use the Linux installer on ordinary Linux.' ;;
  esac
  has_wslg || fail 'WSLg is unavailable. Run wsl --update, enable WSL2 for this distribution and reopen it.'
  [[ $(id -u) != 0 ]] || fail 'Use your regular WSL user, not root. Finish Ubuntu first-run setup first.'
  [[ $(uname -m) == x86_64 ]] || fail 'The Windows/WSL entry point currently requires an x86-64 distribution.'
  local libc_version
  libc_version=$(getconf GNU_LIBC_VERSION) || fail 'A glibc-based distribution is required.'
  libc_version=${libc_version#glibc }
  [[ $(printf '%s\n' 2.39 "$libc_version" | sort -V | head -n1) == 2.39 ]] ||
    fail 'The desktop package requires glibc 2.39 or newer. Use Ubuntu 24.04 or newer.'
}

install_dependencies() {
  local ID= VERSION_ID=
  source /etc/os-release
  [[ $ID == ubuntu ]] || fail 'Automatic dependency installation supports Ubuntu 24.04 or newer only.'
  command -v sudo >/dev/null || fail 'sudo is required to install Ubuntu runtime packages.'
  sudo apt-get update
  sudo apt-get install -y ca-certificates curl git openssh-client tmux python3 \
    libxkbcommon-x11-0 libwayland-client0 libwayland-cursor0 libwayland-egl1 \
    libfontconfig1 libasound2t64 libvulkan1 mesa-vulkan-drivers libegl1 \
    libgl1-mesa-dri mesa-utils vulkan-tools fontconfig fonts-dejavu-core \
    fonts-noto-cjk xdg-utils xdg-user-dirs
}

# Only regular files/directories in one top-level directory. Validate the entire
# member list before writing anything; tar symlinks and traversal never reach disk.
extract_package() {
  python3 - "$1" "$2" <<'PY'
import pathlib, shutil, sys, tarfile
archive, destination = sys.argv[1:]
root = pathlib.Path(destination)
with tarfile.open(archive, 'r:gz') as tar:
    members = tar.getmembers()
    if not members or len(members) > 10000 or sum(m.size for m in members) > 4 * 1024**3:
        raise SystemExit('package is empty or exceeds extraction limits')
    names, tops = set(), set()
    for member in members:
        name = member.name.rstrip('/')
        parts = name.split('/')
        if (not name or any(p in ('', '.', '..') for p in parts)
                or '\\' in name or any(ord(c) < 32 for c in name)
                or not (member.isfile() or member.isdir()) or name in names):
            raise SystemExit('unsafe or duplicate package member: ' + repr(member.name))
        names.add(name)
        tops.add(parts[0])
    if len(tops) != 1:
        raise SystemExit('package must contain exactly one root directory')
    top = next(iter(tops))
    required = {'install.sh', 'uninstall.sh', 'SHA256SUMS', 'THIRD-PARTY-LICENSES',
                'bin/muxflow', 'bin/muxflow-host', 'share/applications/muxflow.desktop.in',
                'share/icons/hicolor/256x256/apps/muxflow.png'}
    files = {m.name for m in members if m.isfile()}
    if not all(top + '/' + name in files for name in required):
        raise SystemExit('package is missing the desktop, helper or installer assets')
    for member in members:
        path = root / member.name
        if member.isdir():
            path.mkdir(parents=True, exist_ok=True)
        else:
            path.parent.mkdir(parents=True, exist_ok=True)
            with tar.extractfile(member) as source, path.open('xb') as output:
                shutil.copyfileobj(source, output)
            path.chmod(member.mode & 0o777)
print(root / top)
PY
}

install_app() (
  install_dependencies
  local work package_root installer_url archive
  work=$(mktemp -d)
  trap 'rm -rf -- "$work"' EXIT
  if [[ $package_arg != - ]]; then
    archive=$(printf '%s' "$package_arg" | base64 -d)
    archive=$(wslpath -u "$archive") || fail 'Cannot access the Windows package from this distribution.'
    [[ -f $archive ]] || fail "Package is unavailable: $archive"
    # Copy to private Linux storage, then verify that exact snapshot before extraction.
    cp -- "$archive" "$work/package.tar.gz"
    [[ $(sha256sum "$work/package.tar.gz" | cut -d' ' -f1) == "$package_sha" ]] || fail 'Package SHA256 mismatch; nothing was installed.'
    mkdir "$work/extracted"
    package_root=$(extract_package "$work/package.tar.gz" "$work/extracted") || fail 'Invalid local package; nothing was installed.'
    (cd "$package_root" && sha256sum --strict -c SHA256SUMS) || fail 'Package contents failed checksum verification.'
    env -u ADE_INSTALL_PREFIX bash "$package_root/install.sh"
    printf 'Installed local package SHA256 %s\n' "$package_sha"
  else
    if [[ $version == latest ]]; then
      installer_url=https://github.com/gal064/muxflow/releases/latest/download/install.sh
    else
      installer_url="https://github.com/gal064/muxflow/releases/download/v$version/install.sh"
    fi
    curl -fsSL "$installer_url" -o "$work/install.sh"
    if [[ $version == latest ]]; then
      env -u MUXFLOW_VERSION -u ADE_INSTALL_PREFIX MUXFLOW_INSTALL_SKILL=no bash "$work/install.sh"
    else
      env -u ADE_INSTALL_PREFIX MUXFLOW_VERSION="$version" MUXFLOW_INSTALL_SKILL=no bash "$work/install.sh"
    fi
  fi
)

# Keep launcher files outside the Linux package's ownership manifest, so its
# updater/uninstaller can still verify their own desktop file and binaries.
prepare_support() {
  local directory
  directory=$(support_dir)
  [[ ! -L $directory ]] || fail 'WSL support directory must not be a symlink.'
  if [[ -e $directory ]]; then
    [[ -d $directory && -f $directory/.owner && ! -L $directory/.owner ]] || fail 'Refusing an unowned WSL support directory.'
    [[ $(cat "$directory/.owner") == muxflow-wsl:1 ]] || fail 'Invalid WSL support ownership marker.'
  else
    mkdir -p -- "$directory"
    printf 'muxflow-wsl:1\n' > "$directory/.owner"
  fi
  chmod 700 "$directory"
}

saved_rendering() {
  local file value=auto
  file="$(support_dir)/rendering"
  if [[ -f $file ]]; then value=$(cat "$file"); fi
  case "$value" in auto|software) printf '%s\n' "$value" ;; *) fail 'Invalid saved rendering mode; run -Action Configure -Rendering Auto.' ;; esac
}

prepare_downloads() {
  local directory
  directory=$(xdg-user-dir DOWNLOAD) || fail 'Cannot resolve Downloads. Run -Action Install to install xdg-user-dirs.'
  if [[ -z $directory || $directory == "$HOME" ]]; then
    directory=$(default_downloads)
    mkdir -p -- "$directory"
    xdg-user-dirs-update --set DOWNLOAD "$directory"
  else
    [[ $directory == /* ]] || fail 'The configured Downloads directory must be absolute.'
    mkdir -p -- "$directory"
  fi
  [[ -w $directory ]] || fail "Downloads directory is not writable: $directory"
}

desktop_escape() {
  local value=$1
  value=${value//\\/\\\\}; value=${value//\"/\\\"}; value=${value//\`/\\\`}; value=${value//\$/\\$}; value=${value//%/%%}
  printf '%s' "$value"
}

configure_launcher() (
  umask 077
  prepare_support
  local directory mode staged desktop
  directory=$(support_dir)
  mode=$rendering
  [[ $mode != saved ]] || mode=$(saved_rendering)
  staged=$(mktemp "$directory/.launcher.XXXXXX")
  trap 'rm -f -- "$staged"' EXIT
  # PowerShell supplies a regular temporary script, not an exhausted pipe.
  cat -- "${BASH_SOURCE[0]}" > "$staged"
  chmod 700 "$staged"
  mv -f -- "$staged" "$directory/launcher.sh"
  staged=$(mktemp "$directory/.rendering.XXXXXX")
  printf '%s\n' "$mode" > "$staged"
  mv -f -- "$staged" "$directory/rendering"
  desktop=$(desktop_file)
  mkdir -p -- "${desktop%/*}"
  [[ ! -L $desktop ]] || fail 'Refusing a symlinked WSL menu entry.'
  if [[ -e $desktop ]]; then
    grep -Fxq 'X-Muxflow-WSL=true' "$desktop" || fail 'Refusing to replace an unrelated menu entry.'
  fi
  staged=$(mktemp "${desktop%/*}/.muxflow-wsl.XXXXXX")
  {
    printf '[Desktop Entry]\nType=Application\nName=Muxflow WSL\nTerminal=false\nCategories=Development;IDE;\nX-Muxflow-WSL=true\n'
    printf 'Exec=bash "%s" launch saved\n' "$(desktop_escape "$directory/launcher.sh")"
    printf 'Icon=%s/.local/share/icons/hicolor/256x256/apps/muxflow.png\n' "$HOME"
    printf 'Path=%s\n' "$HOME"
  } > "$staged"
  chmod 644 "$staged"
  mv -f -- "$staged" "$desktop"
  prepare_downloads
  printf 'Use Muxflow WSL in the Windows Start menu. Saved rendering: %s\n' "$mode"
)

uninstall_app() {
  local desktop script
  desktop=$(desktop_file)
  script=$(uninstall_script)
  [[ -f $script && ! -L $script ]] || fail 'The owned Linux package uninstaller is missing.'
  prepare_support
  [[ ! -L $desktop ]] || fail 'Refusing a symlinked WSL menu entry.'
  if [[ -e $desktop ]]; then
    grep -Fxq 'X-Muxflow-WSL=true' "$desktop" || fail 'Refusing to remove an unrelated menu entry.'
  fi
  # Keep the original hook/daemon/ownership checks authoritative. If they fail,
  # leave the WSL entry intact so the user can repair the installation in the UI.
  env -u ADE_INSTALL_PREFIX bash "$script"
  rm -f -- "$desktop" "$(support_dir)/launcher.sh"
  printf 'Uninstalled. App settings, SSH configuration, rendering preference and launch logs were retained.\n'
}

check_libraries() {
  local output status=0
  output=$(LC_ALL=C ldd "$1" 2>&1) || status=$?
  if [[ $output == *'not found'* ]]; then
    printf '%s\n' "$output" >&2
    fail 'Shared libraries are missing. Run -Action Install to repair runtime dependencies.'
  fi
  if (( status != 0 )) && [[ $output != *'not a dynamic executable'* && $output != *'statically linked'* ]]; then
    fail "Cannot inspect shared libraries for $1: $output"
  fi
}

check_installation() {
  [[ -x $(app_binary) && -x $(host_binary) ]] || fail 'Muxflow or its host helper is missing. Run -Action Install first.'
  local program directory
  for program in ssh tmux git ldd xdg-user-dir timeout python3; do
    command -v "$program" >/dev/null || fail "Missing WSL dependency: $program. Run -Action Install."
  done
  check_libraries "$(app_binary)"
  check_libraries "$(host_binary)"
  timeout 10 "$(host_binary)" version || fail 'Host helper cannot start; reinstall the matching desktop/helper package.'
  directory=$(xdg-user-dir DOWNLOAD)
  [[ -n $directory && $directory != "$HOME" && -d $directory && -w $directory ]] || fail 'Downloads is not configured or writable. Run -Action Configure.'
  if ! command -v explorer.exe >/dev/null || ! command -v wslpath >/dev/null; then
    printf 'WARNING: Windows interop is unavailable; browser and Explorer actions will fail.\n' >&2
  fi
  printf 'Preflight passed for %s. Graphics and input still require an interactive test.\n' "${WSL_DISTRO_NAME:-unknown}"
}

launch_program() {
  local mode=$rendering
  [[ $mode != saved ]] || mode=$(saved_rendering)
  if [[ $mode == software ]]; then export VK_DRIVER_FILES=/dev/null LIBGL_ALWAYS_SOFTWARE=1; fi
  printf 'Rendering: %s\n' "$mode"
  cd "$HOME"
  exec "$(app_binary)"
}

launch_logged() (
  umask 077
  prepare_support
  local log status
  log=$(mktemp "$(support_dir)/launch-$(date -u +%Y%m%dT%H%M%S)-XXXXXXXX.txt")
  # Retain at most ten prior launch logs. Never follow a symlink or delete a
  # file outside this app-owned directory. Logs are local, never uploaded.
  python3 - "$(support_dir)" "$log" <<'PY'
import pathlib, sys
root, current = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2])
logs = sorted(p for p in root.glob('launch-*.txt') if p.is_file() and not p.is_symlink() and p != current)
for path in logs[:-10]:
    path.unlink()
PY
  printf 'Muxflow launch log: %s\n' "$log"
  set +e
  (
    set -e
    check_environment
    check_installation
    launch_program
  ) > "$log" 2>&1
  status=$?
  set -e
  if (( status != 0 )); then
    printf 'Muxflow exited with status %s. See %s\n' "$status" "$log" >&2
    tail -n 40 -- "$log" >&2
    if command -v explorer.exe >/dev/null && command -v wslpath >/dev/null; then
      local windows_log
      windows_log=$(wslpath -w "$log") && explorer.exe "$windows_log" >/dev/null 2>&1 || true
    fi
  fi
  exit "$status"
)

check_ssh() {
  local target
  target=$(printf '%s' "$ssh_arg" | base64 -d)
  [[ $target =~ ^[a-zA-Z0-9_][a-zA-Z0-9_.@:%+-]*$ ]] || fail 'Use an SSH config alias or user@hostname, without options or spaces.'
  printf 'Checking SSH using this WSL user\047s config, agent and known_hosts...\n'
  ssh -T -o BatchMode=yes -o StrictHostKeyChecking=yes -o ConnectTimeout=10 \
    -o ConnectionAttempts=1 "$target" true ||
    fail "SSH check failed. Open this WSL distribution and run ssh $target to verify its host key and authentication, then retry."
  printf 'SSH authentication succeeded. Add %s in Muxflow, then Check helper / Install helper.\n' "$target"
}

diagnose() {
  printf 'Muxflow WSL diagnostics (no SSH keys or configuration contents)\n'
  uname -srmo
  printf 'Distribution: %s\n' "${WSL_DISTRO_NAME:-unknown}"
  printf 'Display: %s; Wayland: %s\n' "${DISPLAY:-unset}" "${WAYLAND_DISPLAY:-unset}"
  printf 'Saved rendering: '; saved_rendering
  getconf GNU_LIBC_VERSION
  if [[ -f $(app_binary) ]]; then printf 'Desktop SHA256: %s\n' "$(sha256sum "$(app_binary)" | cut -d' ' -f1)"; fi
  if [[ -f $(host_binary) ]]; then printf 'Helper SHA256: %s\n' "$(sha256sum "$(host_binary)" | cut -d' ' -f1)"; fi
  # A separate shell keeps a failing check from suppressing the rest of the report.
  local result=0
  bash "${BASH_SOURCE[0]}" check || result=$?
  for program in vulkaninfo glxinfo; do
    if command -v "$program" >/dev/null; then
      printf '\n--- %s ---\n' "$program"
      if [[ $program == vulkaninfo ]]; then
        timeout 15 "$program" --summary || printf 'WARNING: Vulkan probe failed or timed out.\n'
      else
        timeout 15 "$program" -B || printf 'WARNING: OpenGL probe failed or timed out.\n'
      fi
    fi
  done
  printf '\nRecent launch logs: %s/launch-*.txt\n' "$(support_dir)"
  return "$result"
}

main() {
  local action=${1:-check} rendering=${2:-saved} version=${3:-latest}
  local package_arg=${4:--} package_sha=${5:--} ssh_arg=${6:--}
  case "$action" in install|configure|check|launch|diagnose|checkssh|uninstall) ;; *) fail 'Expected install, configure, check, launch, diagnose, checkssh or uninstall.' ;; esac
  case "$rendering" in auto|software|saved) ;; *) fail 'Expected auto, software or saved rendering.' ;; esac
  [[ $version == latest || $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-rc\.[0-9]+)?$ ]] || fail 'Invalid release version.'
  [[ $package_arg == - || ( $action == install && $package_sha =~ ^[0-9a-f]{64}$ ) ]] || fail 'Local packages need an install action and SHA256.'
  [[ $action != checkssh || $ssh_arg != - ]] || fail 'CheckSsh requires -SshTarget.'
  case "$action" in
    uninstall) uninstall_app ;;
    launch) launch_logged ;;
    diagnose) diagnose ;;
    checkssh) check_environment; check_ssh ;;
    *)
      check_environment
      if [[ $action == install ]]; then install_app; fi
      if [[ $action == install || $action == configure ]]; then configure_launcher; fi
      check_installation
      ;;
  esac
}

if [[ ${BASH_SOURCE[0]} == "$0" ]]; then main "$@"; fi
