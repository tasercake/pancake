"""Exercise the browser artifact handoff against a local Git remote."""

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


SCRIPT = Path(__file__).with_name("release_web.py").resolve()
REF = "refs/heads/pancake-web-release"


class ReleaseWebTests(unittest.TestCase):
    """Publish only complete stable browser bundles to the Pages branch."""

    def setUp(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.origin = root / "origin.git"
        self.checkout = root / "checkout"
        self.site = root / "web"
        self.git(root, "init", "--quiet", "--bare", self.origin)
        self.git(root, "init", "--quiet", "--initial-branch=main", self.checkout)
        self.git(self.checkout, "config", "user.name", "Test")
        self.git(self.checkout, "config", "user.email", "test@example.com")
        (self.checkout / "README.md").write_text("Pancake source\n")
        self.git(self.checkout, "add", "README.md")
        self.git(self.checkout, "commit", "--quiet", "-m", "Test checkout")
        self.git(self.checkout, "remote", "add", "origin", self.origin)
        self.git(self.checkout, "push", "--quiet", "origin", "main")
        self.site.mkdir()
        for name in (
            "index.html", "favicon.png", "startup-wasm.js", "slint-host.js", "slint-files.js", "slint-accessibility.js",
            "slint-workspace.js", "slint-workspace_bg.wasm", "local-files.js", "sample-catalog.js", "workspace.json",
            "worker.js", "wiggle-worker.js", "engine.js", "engine_bg.wasm",
            "LICENSE.txt", "RAWLER-LICENSE.txt", "OCTICONS-LICENSE.txt", "source.html", "dependency-notices.zip",
            "fonts/IBMPlexMono-OFL.txt", "fonts/SpaceGrotesk-OFL.txt",
        ):
            path = self.site / name
            path.parent.mkdir(exist_ok=True)
            path.write_text(name)

    def git(self, checkout, *args):
        return subprocess.check_output(["git", *args], cwd=checkout, text=True).strip()

    def run_release(self, *args, check=True):
        return subprocess.run([sys.executable, "-B", SCRIPT, self.site, *args],
                              cwd=self.checkout, check=check, capture_output=True, text=True)

    def tip(self):
        return self.git(self.origin, "rev-parse", REF)

    def test_updates_only_the_public_tree_and_removes_retired_files(self):
        old_file = self.site / "fonts" / "retired.ttf"
        old_file.write_text("old font")
        source = self.git(self.checkout, "rev-parse", "HEAD")
        self.run_release("--publish", "0.9.0")
        first = self.tip()
        self.assertEqual(self.git(self.origin, "ls-tree", "--name-only", first), "public")
        self.assertEqual(self.git(self.origin, "rev-list", "--count", first), "1")
        self.assertEqual(self.git(self.origin, "show", f"{first}:public/fonts/retired.ttf"), "old font")

        old_file.unlink()
        (self.site / "index.html").write_text("New browser build")
        self.run_release("--publish", "0.10.0")
        second = self.tip()
        self.assertEqual(self.git(self.origin, "rev-parse", f"{second}^"), first)
        self.assertEqual(self.git(self.origin, "show", f"{second}:public/index.html"), "New browser build")
        self.assertNotIn("public/fonts/retired.ttf", self.git(self.origin, "ls-tree", "-r", second))
        self.assertEqual(self.git(self.origin, "rev-parse", "refs/heads/main"), source)
        self.assertEqual(self.git(self.checkout, "status", "--porcelain"), "")

    def test_retries_are_idempotent_and_older_releases_cannot_replace_the_tip(self):
        self.run_release("--publish", "0.10.0")
        current = self.tip()
        self.run_release("--publish", "0.10.0")
        self.assertEqual(self.tip(), current)

        (self.site / "index.html").write_text("Different build")
        self.run_release("--publish", "0.9.0")
        self.assertEqual(self.tip(), current)
        result = self.run_release("--publish", "0.10.0", check=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("different files", result.stderr)
        self.assertEqual(self.tip(), current)

    def test_pages_file_size_limit_accepts_the_boundary_and_rejects_larger_assets(self):
        limit = 25 * 1024 ** 2
        with (self.site / "engine_bg.wasm").open("wb") as wasm:
            wasm.truncate(limit)
        self.run_release()
        with (self.site / "engine_bg.wasm").open("ab") as wasm:
            wasm.write(b"\0")
        result = self.run_release("--publish", "0.9.0", check=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("engine_bg.wasm exceeds the Cloudflare Pages limit of 25 MiB", result.stderr)
        self.assertEqual(self.git(self.origin, "branch", "--list", "pancake-web-release"), "")

    def test_incomplete_or_prerelease_bundles_do_not_create_the_production_branch(self):
        result = self.run_release("--publish", "0.9.0-rc.1", check=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("stable version", result.stderr)
        (self.site / "worker.js").unlink()
        result = self.run_release("--publish", "0.9.0", check=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("worker.js is missing or empty", result.stderr)
        self.assertEqual(self.git(self.origin, "branch", "--list", "pancake-web-release"), "")

    def test_browser_release_requires_source_and_notices(self):
        for name in ("source.html", "dependency-notices.zip"):
            with self.subTest(name=name):
                path = self.site / name
                path.unlink()
                result = self.run_release("--publish", "0.9.0", check=False)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(f"{name} is missing or empty", result.stderr)
                path.write_text(name)
        self.assertEqual(self.git(self.origin, "branch", "--list", "pancake-web-release"), "")

    def test_incomplete_workspace_contract_cannot_be_published(self):
        for name in ("workspace.json", "wiggle-worker.js", "slint-accessibility.js", "favicon.png", "startup-wasm.js",
                     "slint-workspace.js", "slint-workspace_bg.wasm"):
            with self.subTest(name=name):
                path = self.site / name
                path.unlink(missing_ok=True)
                result = self.run_release("--publish", "0.9.0", check=False)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(f"{name} is missing or empty", result.stderr)
                self.assertEqual(self.git(self.origin, "branch", "--list", "pancake-web-release"), "")
                path.write_text(name)
