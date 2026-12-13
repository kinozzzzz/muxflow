#!/usr/bin/env bash
# Build the current checkout, then deliver that exact package beside its WSL entry points.
set -euo pipefail
repo_root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$repo_root"
[[ $(uname -s) == Linux && $(uname -m) == x86_64 ]] || {
  echo 'Build the WSL test package on x86-64 Linux (Ubuntu 24.04 recommended).' >&2; exit 78;
}
# Fail before a long build if the pinned toolchain or package tools are missing.
expected=$(sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml)
[[ $(rustc --version | awk '{print $2}') == "$expected" ]] || {
  echo "Rust $expected is required. Install the pinned toolchain before building." >&2; exit 69;
}
for program in cargo node python3 docker; do
  command -v "$program" >/dev/null || { echo "Missing build dependency: $program" >&2; exit 69; }
done
docker info >/dev/null 2>&1 || { echo 'Docker access is required for the matching compatible host helper.' >&2; exit 69; }
output=${1:-"$repo_root/tmp/wsl-test"}
mkdir -p -- "$output"
output=$(realpath "$output")
bundle=$(mktemp -d "$output/muxflow-wsl-test.XXXXXXXX")
complete=false
trap 'if ! $complete; then rm -rf -- "$bundle"; fi' EXIT
# Prevent an ambient helper override from mixing a previous binary with this checkout.
env -u ADE_HOST_BINARY_OVERRIDE ADE_RELEASE_OUTPUT_DIR="$bundle" bash release/linux/build-package.sh x86_64
cp release/windows/{muxflow.ps1,wsl.sh,acceptance.ps1,README.txt} "$bundle/"
cp docs/windows.md "$bundle/WINDOWS.md"
python3 - "$bundle" <<'PY'
import hashlib, json, pathlib, subprocess, sys, tarfile
bundle = pathlib.Path(sys.argv[1])
packages = list(bundle.glob('*.tar.gz'))
if len(packages) != 1:
    raise SystemExit('expected exactly one built package')
package = packages[0]
with package.open('rb') as stream:
    digest = hashlib.file_digest(stream, 'sha256').hexdigest()
with tarfile.open(package, 'r:gz') as tar:
    hashes = {}
    for binary in ['muxflow', 'muxflow-host']:
        matches = [m for m in tar.getmembers() if m.isfile() and m.name.endswith('/bin/' + binary)]
        if len(matches) != 1:
            raise SystemExit('package must contain exactly one ' + binary)
        with tar.extractfile(matches[0]) as stream:
            hashes[binary] = hashlib.file_digest(stream, 'sha256').hexdigest()
metadata = {
    'gitRevision': subprocess.check_output(['git', 'rev-parse', 'HEAD'], text=True).strip(),
    'workingTreeDirty': bool(subprocess.check_output(['git', 'status', '--porcelain'])),
    'package': package.name, 'sha256': digest,
    'desktopSha256': hashes['muxflow'], 'helperSha256': hashes['muxflow-host'],
    'rustc': subprocess.check_output(['rustc', '--version'], text=True).strip(),
    'windowsAcceptance': 'not_run',
}
(bundle / 'BUILD.json').write_text(json.dumps(metadata, indent=2) + '\n')
PY
complete=true
printf 'WSL_TEST_BUNDLE=%s\n' "$bundle"
