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
                self.assertEqual(len(calls), 2, "refresh indexes before the install")
                update, install = (call["args"] for call in calls)
                self.assertEqual(update[:3], ["timeout", "120", "apt-get"])
                self.assertEqual(install[0], "apt-get", "do not interrupt package configuration")
                update_index = update.index("update")
                self.assertEqual(update[update_index + 1:],
                                 ["--error-on=any", "--no-list-cleanup"])
                options = install[1:install.index("install")]
                self.assertEqual(update[3:update_index],
                                 options + ["-o", "Acquire::https::No-Cache=true"])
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
                installed = install[install.index("install") + 1:]
                self.assertEqual(installed[:2], ["--yes", "--no-install-recommends"])
                self.assertNotIn("--no-download", installed)
                self.assertNotIn("--download-only", installed)
                for name in names:
                    self.assertIn(name, installed)
                if args[0] == "--install-package":
                    self.assertEqual(installed[2:], [package])

    def test_failed_update_does_not_install_from_stale_indexes(self):
        result, calls = self.run_installer(fail_on="update")
        self.assertEqual(result.returncode, 100)
        self.assertEqual(len(calls), 1)
        self.assertIn("update", calls[0]["args"])


def verify_local_package_install():
    """Exercise the real Ubuntu APT and dpkg transaction in a temporary root."""
    with tempfile.TemporaryDirectory() as temporary:
        scratch = Path(temporary)
        root = scratch / "root"
        database = root / "var/lib/dpkg"
        for directory in (database / "info", database / "updates", database / "triggers",
                          scratch / "lists", scratch / "archives", scratch / "log", scratch / "bin",
                          scratch / "apt.conf.d"):
            directory.mkdir(parents=True)
        (database / "status").touch()
        control = scratch / "deb/DEBIAN/control"
        control.parent.mkdir(parents=True)
        control.write_text(
            "Package: pancake-ci-fixture\n"
            "Version: 0.4.0~rc.1\n"
            "Architecture: all\n"
            "Maintainer: Pancake <test@example.invalid>\n"
            "Description: Prerelease install fixture\n"
        )
        receipt = Path("usr/share/pancake-ci-fixture/receipt")
        (scratch / "deb" / receipt).parent.mkdir(parents=True)
        (scratch / "deb" / receipt).write_text("installed\n")
        package = scratch / "pancake-ci-fixture_0.4.0-rc.1_all.deb"
        subprocess.run(["dpkg-deb", "--build", scratch / "deb", package], check=True, timeout=10)

        # Keep APT away from the host's indexes, hooks and package database.
        config = scratch / "apt.conf"
        config.write_text(f'Dir::Etc::Parts "{scratch / "apt.conf.d"}";\nDir::Etc::Main "/dev/null";\n')
        sudo = scratch / "bin/sudo"
        sudo.write_text("""#!/usr/bin/env python3
import os
import sys
from pathlib import Path

scratch = Path(os.environ["PANCAKE_FIXTURE_ROOT"])
root = scratch / "root"
args = sys.argv[sys.argv.index("apt-get") + 1:]
if "update" in args:
    sys.exit(0)
options = ["-o", f"Dir::State={scratch}", "-o", f"Dir::State::status={root / 'var/lib/dpkg/status'}",
           "-o", f"Dir::Cache::archives={scratch / 'archives'}", "-o", f"Dir::Log={scratch / 'log'}",
           "-o", "Dir::Cache::pkgcache=", "-o", "Dir::Cache::srcpkgcache=",
           "-o", f"DPkg::Options::=--root={root}", "-o", f"DPkg::Options::=--log={scratch / 'log/dpkg.log'}",
           "-o", "DPkg::Options::=--force-not-root"]
os.execv("/usr/bin/apt-get", ["apt-get", *options, *args])
""")
        sudo.chmod(0o755)
        env = {**os.environ, "PATH": os.pathsep.join((str(scratch / "bin"), os.environ["PATH"])),
               "APT_CONFIG": str(config), "PANCAKE_FIXTURE_ROOT": temporary,
               "GITHUB_ACTIONS": "true", "RUNNER_OS": "Linux"}
        subprocess.run(["bash", INSTALLER, "--install-package", package], env=env, check=True, timeout=30)
        if ((root / receipt).read_text() != "installed\n"
                or "Status: install ok installed" not in (database / "status").read_text()):
            raise ValueError("APT did not finish installing the local prerelease package")


if __name__ == "__main__":
    verify_local_package_install()
