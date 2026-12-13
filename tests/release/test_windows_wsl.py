"""Exercise the WSL installer/launcher with isolated paths and no apt/network/WSL."""
import base64
import hashlib
import io
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import unittest

REPO = Path(__file__).resolve().parents[2]
SCRIPT = REPO / 'release/windows/wsl.sh'
FACTS = r'''
uname() {
  case "$1" in
    -r) printf '%s\n' "${fixture_kernel:-6.6.87.2-microsoft-standard-WSL2}" ;;
    -m) printf '%s\n' "${fixture_arch:-x86_64}" ;;
  esac
}
id() { printf '%s\n' "${fixture_uid:-1000}"; }
getconf() { printf 'glibc %s\n' "${fixture_glibc:-2.39}"; }
has_wslg() { [[ ${fixture_gui:-yes} == yes ]]; }
support_dir() { printf '%s/support\n' "$fixture_root"; }
desktop_file() { printf '%s/applications/muxflow-wsl.desktop\n' "$fixture_root"; }
default_downloads() { printf '%s/Downloads\n' "$fixture_root"; }
app_binary() { printf '%s/install/bin/muxflow\n' "$fixture_root"; }
uninstall_script() { printf '%s/uninstall-fixture.sh\n' "$fixture_root"; }
host_binary() { printf '%s/install/bin/muxflow-host\n' "$fixture_root"; }
'''


class WindowsWslTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='muxflow wsl test ')
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

    def run_script(self, body, **variables):
        return subprocess.run(
            ['bash', '-c', 'source "$1"\n' + FACTS + body, 'test', str(SCRIPT)],
            env={**os.environ, 'fixture_root': str(self.root), **variables},
            text=True, capture_output=True, timeout=20,
        )

    def make_package(self, tamper=False, bad_member=None):
        package = self.root / 'source/muxflow-test'
        package.mkdir(parents=True, exist_ok=True)
        for name, contents in {
            'bin/muxflow': '#!/bin/sh\necho desktop-test-fixture\n',
            'bin/muxflow-host': '#!/bin/sh\necho helper-test-fixture\n',
            'THIRD-PARTY-LICENSES': 'test fixture, not a distributable binary',
            'share/icons/hicolor/256x256/apps/muxflow.png': 'test icon',
        }.items():
            path = package / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(contents)
        for name in ['install.sh', 'uninstall.sh']:
            shutil.copyfile(REPO / 'release/linux' / name, package / name)
        (package / 'share/applications').mkdir(parents=True, exist_ok=True)
        shutil.copyfile(REPO / 'release/linux/muxflow.desktop.in', package / 'share/applications/muxflow.desktop.in')
        checksums = []
        for path in sorted(package.rglob('*')):
            if path.is_file() and path.name != 'SHA256SUMS':
                checksums.append(hashlib.sha256(path.read_bytes()).hexdigest() + '  ' + path.relative_to(package).as_posix())
        (package / 'SHA256SUMS').write_text('\n'.join(checksums) + '\n')
        if tamper:
            (package / 'bin/muxflow').write_text('changed after checksumming')
        archive = self.root / 'package with spaces.tar.gz'
        with tarfile.open(archive, 'w:gz') as tar:
            tar.add(package, arcname=package.name)
            if bad_member is not None:
                tar.addfile(bad_member, io.BytesIO(b'') if bad_member.isfile() else None)
        return archive

    def install_fixture(self, archive, digest=None):
        encoded = base64.b64encode(str(archive).encode()).decode()
        digest = digest or hashlib.sha256(archive.read_bytes()).hexdigest()
        return self.run_script(r'''
install_dependencies() { :; }
mktemp() { command mktemp -d "$fixture_root/work.XXXXXX"; }
wslpath() { printf '%s\n' "$2"; }
env() {
  [[ $1 == -u && $2 == ADE_INSTALL_PREFIX ]]
  shift 2
  command env ADE_INSTALL_PREFIX="$fixture_root/install" "$@"
}
package_arg=$fixture_encoded
package_sha=$fixture_digest
version=latest
install_app
''', fixture_encoded=encoded, fixture_digest=digest)

    def test_supported_environment(self):
        for version in ['2.39', '2.40']:
            result = self.run_script('check_environment', fixture_glibc=version)
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_unsupported_environment(self):
        for variables, message in [
            ({'fixture_kernel': '6.8.0-generic'}, 'needs WSL2'),
            ({'fixture_gui': 'no'}, 'WSLg is unavailable'),
            ({'fixture_uid': '0'}, 'not root'),
            ({'fixture_arch': 'aarch64'}, 'x86-64'),
            ({'fixture_glibc': '2.35'}, 'glibc 2.39'),
        ]:
            with self.subTest(variables=variables):
                result = self.run_script('check_environment', **variables)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(message, result.stderr)

    def test_launch_mode_and_home_are_recorded_in_private_log(self):
        for mode in ['auto', 'software']:
            result = self.run_script(r'''
unset VK_DRIVER_FILES LIBGL_ALWAYS_SOFTWARE
check_installation() { :; }
exec() {
  [[ $PWD == "$HOME" && $1 == "$(app_binary)" && $# == 1 ]]
  printf '%s/%s' "${VK_DRIVER_FILES:-default}" "${LIBGL_ALWAYS_SOFTWARE:-default}"
}
main launch "$fixture_mode"
''', fixture_mode=mode)
            self.assertEqual(result.returncode, 0, result.stderr)
            log = Path(result.stdout.strip().removeprefix('Muxflow launch log: '))
            self.assertIn('/dev/null/1' if mode == 'software' else 'default/default', log.read_text())
            self.assertEqual(log.stat().st_mode & 0o777, 0o600)

    def test_saved_software_mode_is_used_by_the_menu_launch(self):
        result = self.run_script(r'''
prepare_support
printf 'software\n' > "$(support_dir)/rendering"
unset VK_DRIVER_FILES LIBGL_ALWAYS_SOFTWARE
check_installation() { :; }
exec() { printf '%s/%s' "$VK_DRIVER_FILES" "$LIBGL_ALWAYS_SOFTWARE"; }
main launch saved
''')
        self.assertEqual(result.returncode, 0, result.stderr)
        logs = list((self.root / 'support').glob('launch-*.txt'))
        self.assertIn('Rendering: software', logs[0].read_text())
        self.assertIn('/dev/null/1', logs[0].read_text())

    def test_launch_failure_does_not_run_app_and_keeps_diagnostic(self):
        result = self.run_script('check_installation() { fail "missing runtime fixture"; }; exec() { echo APP_RAN; }; main launch')
        self.assertNotEqual(result.returncode, 0)
        logs = list((self.root / 'support').glob('launch-*.txt'))
        self.assertEqual(len(logs), 1)
        self.assertIn('missing runtime fixture', logs[0].read_text())
        self.assertNotIn('APP_RAN', logs[0].read_text())

    def test_configure_installs_launcher_and_preserves_saved_renderer(self):
        body = r'''
check_installation() { :; }
xdg-user-dir() { printf '%s/downloads\n' "$fixture_root"; }
main configure "$fixture_mode"
'''
        for mode, expected in [('software', 'software'), ('saved', 'software'), ('auto', 'auto')]:
            result = self.run_script(body, fixture_mode=mode)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((self.root / 'support/rendering').read_text().strip(), expected)
            self.assertEqual((self.root / 'support/launcher.sh').read_bytes(), SCRIPT.read_bytes())
            entry = (self.root / 'applications/muxflow-wsl.desktop').read_text()
            self.assertIn('Name=Muxflow WSL', entry)
            self.assertIn('launcher.sh" launch saved', entry)
            self.assertTrue((self.root / 'downloads').is_dir())

    def test_configure_refuses_foreign_menu_and_support_directory(self):
        (self.root / 'support').mkdir()
        result = self.run_script('prepare_support')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('unowned', result.stderr)
        (self.root / 'support/.owner').write_text('muxflow-wsl:1\n')
        (self.root / 'applications').mkdir()
        entry = self.root / 'applications/muxflow-wsl.desktop'
        entry.write_text('unrelated entry')
        result = self.run_script('rendering=auto; configure_launcher')
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(entry.read_text(), 'unrelated entry')

    def test_downloads_are_initialized_without_changing_existing_location(self):
        result = self.run_script(r'''
xdg-user-dir() { printf '%s\n' "$HOME"; }
xdg-user-dirs-update() { printf '%s\n' "$@" > "$fixture_root/xdg-call"; }
prepare_downloads
''')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue((self.root / 'Downloads').is_dir())
        self.assertEqual((self.root / 'xdg-call').read_text().splitlines(), ['--set', 'DOWNLOAD', str(self.root / 'Downloads')])

    def test_local_package_installs_both_binaries_using_real_linux_installer(self):
        result = self.install_fixture(self.make_package())
        self.assertEqual(result.returncode, 0, result.stderr)
        prefix = self.root / 'install'
        for binary in ['muxflow', 'muxflow-host']:
            self.assertTrue((prefix / 'bin' / binary).is_symlink())
            self.assertTrue(os.access(prefix / 'bin' / binary, os.X_OK))
        self.assertEqual(list(self.root.glob('work.*')), [])

    def test_reinstall_preserves_package_ownership_and_updates_both_links(self):
        archive = self.make_package()
        first = self.install_fixture(archive)
        second = self.install_fixture(archive)
        self.assertEqual(first.returncode, 0, first.stderr)
        self.assertEqual(second.returncode, 0, second.stderr)
        self.assertEqual((self.root / 'install/lib/muxflow/.package-owner').read_text().strip(), 'dev.muxflow.desktop:1')
        self.assertEqual(list(self.root.glob('install/lib/.muxflow.transaction.*')), [])

    def test_uninstall_keeps_launcher_on_package_failure_and_preserves_logs_on_success(self):
        support = self.root / 'support'
        support.mkdir()
        (support / '.owner').write_text('muxflow-wsl:1\n')
        (support / 'launcher.sh').write_text('launcher')
        (support / 'rendering').write_text('software\n')
        (support / 'launch-old.txt').write_text('local diagnostic')
        entry = self.root / 'applications/muxflow-wsl.desktop'
        entry.parent.mkdir()
        entry.write_text('X-Muxflow-WSL=true\n')
        uninstaller = self.root / 'uninstall-fixture.sh'
        uninstaller.write_text('#!/bin/bash\nexit 73\n')
        failed = self.run_script('main uninstall')
        self.assertEqual(failed.returncode, 73)
        self.assertTrue(entry.exists())
        self.assertTrue((support / 'launcher.sh').exists())
        uninstaller.write_text('#!/bin/bash\nexit 0\n')
        succeeded = self.run_script('main uninstall')
        self.assertEqual(succeeded.returncode, 0, succeeded.stderr)
        self.assertFalse(entry.exists())
        self.assertFalse((support / 'launcher.sh').exists())
        self.assertEqual((support / 'rendering').read_text(), 'software\n')
        self.assertTrue((support / 'launch-old.txt').exists())

    def test_archive_digest_mismatch_does_not_install(self):
        result = self.install_fixture(self.make_package(), '0' * 64)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('SHA256 mismatch', result.stderr)
        self.assertFalse((self.root / 'install').exists())
        self.assertEqual(list(self.root.glob('work.*')), [])

    def test_inner_checksum_mismatch_does_not_install(self):
        result = self.install_fixture(self.make_package(tamper=True))
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('contents failed checksum', result.stderr)
        self.assertFalse((self.root / 'install').exists())

    def test_archive_traversal_links_duplicates_and_extra_root_are_rejected_before_extraction(self):
        for name, kind in [('../outside', tarfile.REGTYPE), ('/outside', tarfile.REGTYPE),
                           ('muxflow-test/link', tarfile.SYMTYPE), ('muxflow-test/hard', tarfile.LNKTYPE),
                           ('muxflow-test/bin/muxflow', tarfile.REGTYPE), ('other/file', tarfile.REGTYPE)]:
            with self.subTest(name=name):
                member = tarfile.TarInfo(name)
                member.type = kind
                member.linkname = '/tmp/outside'
                archive = self.make_package(bad_member=member)
                destination = self.root / 'extracted'
                destination.mkdir(exist_ok=True)
                result = self.run_script('extract_package "$fixture_archive" "$fixture_dest"', fixture_archive=str(archive), fixture_dest=str(destination))
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(list(destination.iterdir()), [])

    def test_missing_libraries_fail_and_static_helper_is_accepted(self):
        result = self.run_script('ldd() { echo "libexample.so => not found"; }; check_libraries fixture')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('Shared libraries are missing', result.stderr)
        result = self.run_script('ldd() { echo "not a dynamic executable"; return 1; }; check_libraries fixture')
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_ssh_probe_is_noninteractive_and_never_accepts_unknown_keys(self):
        target = base64.b64encode(b'user@devbox').decode()
        result = self.run_script(r'''
ssh() { printf '%s\n' "$@" > "$fixture_root/ssh-args"; }
main checkssh saved latest - - "$fixture_target"
''', fixture_target=target)
        self.assertEqual(result.returncode, 0, result.stderr)
        args = (self.root / 'ssh-args').read_text().splitlines()
        self.assertIn('BatchMode=yes', args)
        self.assertIn('StrictHostKeyChecking=yes', args)
        self.assertEqual(args[-2:], ['user@devbox', 'true'])
        target = base64.b64encode(b'-oProxyCommand=echo pwned').decode()
        result = self.run_script('ssh() { echo SSH_RAN; }; main checkssh saved latest - - "$fixture_target"', fixture_target=target)
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn('SSH_RAN', result.stdout)

    def test_invalid_arguments_never_install(self):
        for args in ['invalid auto latest', 'install invalid latest', "install auto '1.2.3; echo oops'", 'install saved latest abc invalid']:
            result = self.run_script('install_app() { echo INSTALL_CALLED; }; main ' + args)
            self.assertNotEqual(result.returncode, 0)
            self.assertNotIn('INSTALL_CALLED', result.stdout)

    def test_download_failure_never_executes_partial_release_installer(self):
        result = self.run_script(r'''
install_dependencies() { :; }
mktemp() { command mktemp -d "$fixture_root/work.XXXXXX"; }
curl() { printf '%s\n' 'touch "$fixture_root/EXECUTED"' > "$4"; return 22; }
version=0.1.45
package_arg=-
install_app
''')
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse((self.root / 'EXECUTED').exists())
        self.assertEqual(list(self.root.glob('work.*')), [])


if __name__ == '__main__':
    unittest.main()
