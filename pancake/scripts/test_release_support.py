"""Tests for the packages assembled by the manual release workflow."""

import json
import os
import subprocess
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
from zipfile import ZipFile

from package_notices import FONT_NOTICE_DIRECTORY, LLVM_NOTICE_DIRECTORY, file_sha256, stage_notices
from release_support import browser_licenses, debian_version, main, package_windows, release_version, smoke_stack
from test_package_linux import FONT_LICENSES, _workspace


class ReleaseSupportTests(unittest.TestCase):
    """Verify release versions, published assets and smoke-test failure handling."""

    def test_versions_must_match_and_use_three_numeric_components(self):
        with tempfile.TemporaryDirectory() as temporary:
            source, _ = _workspace(Path(temporary))
            cli = source / "crates/cli/Cargo.toml"
            gui = source / "crates/gui/Cargo.toml"
            for current, name in ((cli, "pancake-cli"), (gui, "pancake-gui")):
                target = source / "crates" / name
                current.parent.rename(target)
            web = source / "crates/pancake-web/Cargo.toml"
            web.parent.mkdir()
            web.write_text('[package]\nname = "pancake-web"\nversion = "0.1.0"\n')
            self.assertEqual(release_version(source), "0.1.0")
            for manifest in (source / "crates/pancake-cli/Cargo.toml", web):
                with self.subTest(package=manifest.parent.name):
                    previous = manifest.read_text()
                    manifest.write_text(previous.replace('version = "0.1.0"', 'version = "0.2.0"'))
                    with self.assertRaisesRegex(ValueError, "same three-component version"):
                        release_version(source)
                    manifest.write_text(previous)

    def test_debian_release_candidate_sorts_before_stable(self):
        self.assertEqual(debian_version("0.2.0-rc.1"), "0.2.0~rc.1")
        self.assertEqual(debian_version("0.2.0"), "0.2.0")
        if os.name == "posix" and Path("/usr/bin/dpkg").is_file():
            subprocess.run(["dpkg", "--compare-versions", debian_version("0.2.0-rc.1"),
                            "lt", "0.2.0"], check=True)

    def test_windows_assets_publish_both_executables_and_original_notices(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            binaries = root / "binaries"
            binaries.mkdir()
            (binaries / "pancake-cli.exe").write_bytes(b"CLI bytes")
            (binaries / "pancake-gui.exe").write_bytes(b"desktop bytes")
            payload = root / "payload"
            notices = payload / "dependency-notices"
            notices.mkdir(parents=True)
            (notices / "inventory.json").write_text("{}")
            (payload / "LICENSE").write_bytes(b"Project license\r\n")
            llvm = payload / "native-llvm"
            llvm.mkdir()
            (llvm / "LICENSE.TXT").write_bytes(b"LLVM license\n")
            dist = root / "dist"
            dist.mkdir()

            package_windows(binaries, payload, dist, "1.2.3")

            for name, content in (("pancake-gui", b"desktop bytes"), ("pancake-cli", b"CLI bytes")):
                self.assertEqual((dist / f"{name}-1.2.3-windows-x64.exe").read_bytes(), content)
            archive = dist / "pancake-notices-1.2.3-windows-x64.tar.gz"
            self.assertEqual(len(list(dist.iterdir())), 3)
            with tarfile.open(archive, "r:gz") as package:
                expected = {
                    "LICENSE": b"Project license\r\n",
                    "dependency-notices/inventory.json": b"{}",
                    "native-llvm/LICENSE.TXT": b"LLVM license\n",
                }
                self.assertEqual({member.name for member in package if member.isfile()}, expected.keys())
                for name, content in expected.items():
                    with package.extractfile(name) as notice:
                        self.assertEqual(notice.read(), content)

    def test_notice_staging_records_explicit_target_and_features(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source, _ = _workspace(root)
            with (source / "Cargo.toml").open("a") as manifest:
                manifest.write('\n[features]\nfixture = []\n')
            llvm = root / LLVM_NOTICE_DIRECTORY
            (llvm / "BLAKE3-LICENSE").write_text("Fixture BLAKE3 license.\n")
            (llvm / "Support-NOTICE.TXT").write_text("Fixture LLVM support notice.\n")
            subprocess.run(["git", "add", "--", llvm], cwd=source, check=True)
            subprocess.run(["git", "-c", "user.name=Fixture", "-c", "user.email=test@localhost",
                            "commit", "-qam", "Declare fixture feature"], cwd=source, check=True)
            payload = root / "payload"
            args = ["release_support.py", "notices", str(payload), "x86_64-pc-windows-msvc",
                    "--features", "pancake/fixture"]
            with patch("release_support.SOURCE", source), patch("sys.argv", args):
                main()
            self.assertEqual((payload / "LICENSE").read_bytes(), (root / "LICENSE").read_bytes())
            inventory = json.loads((payload / "dependency-notices/inventory.json").read_text())
            self.assertEqual(inventory["target"], "x86_64-pc-windows-msvc")
            self.assertEqual(inventory["features"], "pancake/fixture")
            gui = next(package for package in inventory["packages"] if package["name"] == "pancake-gui")
            for name in FONT_LICENSES:
                relative = f"pancake-gui-0.1.0/assets/fonts/{name}"
                self.assertIn(relative, {item["file"] for item in gui["notices"]})
                self.assertEqual((payload / "dependency-notices" / relative).read_bytes(),
                                 (root / FONT_NOTICE_DIRECTORY / name).read_bytes())

    def test_browser_source_page_and_archive_use_the_same_locked_build(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source, revision = _workspace(root)
            site = root / "web"
            site.mkdir()
            args = ("pancake-cli", "pancake-gui")
            with (patch("release_support.SOURCE", source), patch("release_support.WEB_ROOTS", args),
                  patch.dict(os.environ, {"GITHUB_REPOSITORY": "owner/repo"})):
                browser_licenses(site, True)
                page = (site / "source.html").read_text()
                self.assertIn(f"https://github.com/owner/repo/archive/{revision}.tar.gz", page)
                self.assertIn('href="dependency-notices.zip"', page)
                archive = site / "dependency-notices.zip"
                with ZipFile(archive) as bundle:
                    inventory = json.loads(bundle.read("dependency-notices/inventory.json"))
                    self.assertEqual(inventory["source_commit"], revision)
                    self.assertEqual(inventory["target"], "wasm32-unknown-unknown")
                    self.assertEqual(bundle.read("dependency-notices/pancake-0.1.0/LICENSE"),
                                     (root / "LICENSE").read_bytes())
                first = archive.read_bytes()
                browser_licenses(site, True)
                self.assertEqual(archive.read_bytes(), first)
                browser_licenses(site, False)
                self.assertFalse(archive.exists())
                self.assertNotIn('href="dependency-notices.zip"', (site / "source.html").read_text())

    def test_notice_staging_rejects_an_uncommitted_project_license(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source, revision = _workspace(root)
            (root / "LICENSE").write_text("Uncommitted license text.\n")
            with self.assertRaisesRegex(ValueError, "before packaging notices"):
                stage_notices(root / "payload", source, revision, file_sha256(source / "Cargo.lock"))

    def test_macos_release_linker_uses_the_static_zstd_at_the_same_link_position(self):
        linker = Path(__file__).with_name("macos-release-linker.sh")
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            driver = root / "xcrun"
            driver.write_text('#!/bin/sh\nprintf "%s\\n" "$@"\n')
            driver.chmod(0o755)
            archive = root / "static zstd" / "libzstd.a"
            archive.parent.mkdir()
            archive.touch()
            env = {**os.environ, "PATH": os.pathsep.join((temporary, os.environ["PATH"])),
                   "PANCAKE_ZSTD_ARCHIVE": str(archive)}
            args = ["-arch", "arm64", "-lz", "-lzstd", "-lc++"]
            output = subprocess.check_output(["bash", linker, *args], text=True, env=env)
            self.assertEqual(output.splitlines(), ["clang", *args[:3], str(archive), args[-1]])

    @patch("release_support.subprocess.run")
    def test_cli_success_without_tiff_fails_smoke_check(self, run):
        with self.assertRaisesRegex(ValueError, "did not write a TIFF"):
            smoke_stack(Path("pancake-cli"), Path("fixtures"))
        self.assertEqual(run.call_args.args[0][1:5], ["--cpu", "--alignment-mode", "off", "--input"])
