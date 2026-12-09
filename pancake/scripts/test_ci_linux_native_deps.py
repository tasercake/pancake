"""Verify Ubuntu runner dependency setup without modifying the host."""

import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path


INSTALLER = Path(__file__).with_name("ci-linux-native-deps.sh")


class LinuxNativeDependenciesTests(unittest.TestCase):
    """Exercise fresh package indexes and the release package smoke install."""

    def run_installer(self, *args, fail_on=""):
        with tempfile.TemporaryDirectory() as temporary:
            tools = Path(temporary)
            commands = {
                "uname": "#!/bin/sh\nprintf 'Linux\\n'\n",
                "pkg-config": "#!/bin/sh\nexit 0\n",
                "sudo": """#!/usr/bin/env python3
import json
import os
import sys
from pathlib import Path

args = sys.argv[1:]
source = next((arg.partition("=")[2] for arg in args
               if arg.startswith("Dir::Etc::sourcelist=")), None)
print(json.dumps({"args": args, "sources": Path(source).read_text() if source else None}))
if os.environ["PANCAKE_FIXTURE_FAIL_ON"] in args:
    sys.exit(100)
""",
            }
            for name, contents in commands.items():
                executable = tools / name
                executable.write_text(contents)
                executable.chmod(0o755)
            env = {
                **os.environ,
                "PATH": os.pathsep.join((temporary, os.environ["PATH"])),
                "GITHUB_ACTIONS": "true",
                "RUNNER_OS": "Linux",
                "PANCAKE_FIXTURE_FAIL_ON": fail_on,
            }
            result = subprocess.run(["bash", INSTALLER, *args], env=env, capture_output=True,
                                    text=True, timeout=10)
            return result, [json.loads(line) for line in result.stdout.splitlines()]

    def test_native_dependencies_and_local_package_use_fresh_official_indexes(self):
        package = "/tmp/pancake release.deb"
        for args, names in ((["xvfb"], ["libgtk-3-dev", "xvfb"]),
                            (["--install-package", package], [package])):
            with self.subTest(args=args):
                result, calls = self.run_installer(*args)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(len(calls), 3, "refresh indexes and download before installing")
                update, download, install = (call["args"] for call in calls)
                self.assertEqual(update[:3], ["timeout", "120", "apt-get"])
                self.assertEqual(download[:3], ["timeout", "300", "apt-get"])
                self.assertEqual(install[0], "apt-get", "do not interrupt package configuration")
                update_index = update.index("update")
                self.assertEqual(update[update_index + 1:],
                                 ["--error-on=any", "--no-list-cleanup"])
                options = install[1:install.index("install")]
                self.assertEqual(options, update[3:update_index])
                self.assertEqual(options, download[3:download.index("install")])
                self.assertIn("Dir::Etc::sourceparts=-", options)
                sources = calls[0]["sources"]
                self.assertTrue(all(call["sources"] == sources for call in calls))
                self.assertIn("URIs: https://archive.ubuntu.com/ubuntu\nSuites: noble noble-updates",
                              sources)
                self.assertIn("URIs: https://security.ubuntu.com/ubuntu\nSuites: noble-security",
                              sources)
                parts = sources.strip().split("\n\n")
                self.assertEqual(len(parts), 2)
                for part in parts:
                    self.assertIn("Targets: Packages", part)
                    self.assertIn("Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg", part)
                downloaded = download[download.index("install") + 1:]
                installed = install[install.index("install") + 1:]
                self.assertEqual(downloaded[0], "--download-only")
                self.assertEqual(installed[0], "--no-download")
                self.assertEqual(downloaded[1:], installed[1:])
                for name in names:
                    self.assertIn(name, installed)
                if args[0] == "--install-package":
                    self.assertEqual(installed[1:], ["--yes", "--no-install-recommends", package])

    def test_failed_update_does_not_install_from_stale_indexes(self):
        result, calls = self.run_installer(fail_on="update")
        self.assertEqual(result.returncode, 100)
        self.assertEqual(len(calls), 1)
        self.assertIn("update", calls[0]["args"])

    def test_failed_download_does_not_start_installation(self):
        result, calls = self.run_installer(fail_on="--download-only")
        self.assertEqual(result.returncode, 100)
        self.assertEqual(len(calls), 2)
        self.assertIn("--download-only", calls[-1]["args"])
