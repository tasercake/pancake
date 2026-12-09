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

    def run_installer(self, *args, update_fails=False):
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
if "update" in args and os.environ["PANCAKE_FIXTURE_UPDATE_FAILS"] == "1":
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
                "PANCAKE_FIXTURE_UPDATE_FAILS": str(int(update_fails)),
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
                self.assertEqual(len(calls), 2, "refresh indexes before the first install")
                update, install = calls
                update_index = update["args"].index("update")
                self.assertEqual(update["args"][update_index + 1:],
                                 ["--error-on=any", "--no-list-cleanup"])
                options = install["args"][:install["args"].index("install")]
                self.assertEqual(options, update["args"][:update_index])
                self.assertIn("Dir::Etc::sourceparts=-", options)
                self.assertEqual(install["sources"], update["sources"])
                self.assertIn("URIs: https://archive.ubuntu.com/ubuntu\nSuites: noble noble-updates",
                              install["sources"])
                self.assertIn("URIs: https://security.ubuntu.com/ubuntu\nSuites: noble-security",
                              install["sources"])
                parts = install["sources"].strip().split("\n\n")
                self.assertEqual(len(parts), 2)
                for part in parts:
                    self.assertIn("Targets: Packages", part)
                    self.assertIn("Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg", part)
                installed = install["args"][install["args"].index("install") + 1:]
                for name in names:
                    self.assertIn(name, installed)
                if args[0] == "--install-package":
                    self.assertEqual(installed, ["--yes", "--no-install-recommends", package])

    def test_failed_update_does_not_install_from_stale_indexes(self):
        result, calls = self.run_installer(update_fails=True)
        self.assertEqual(result.returncode, 100)
        self.assertEqual(len(calls), 1)
        self.assertIn("update", calls[0]["args"])
