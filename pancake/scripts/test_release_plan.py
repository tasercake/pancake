"""Release history, version allocation, and Copilot input/output contracts."""

import hashlib
import json
import subprocess
import tempfile
import tomllib
import unittest
from pathlib import Path
from unittest.mock import patch

from miri_host_policy import validate
from release_plan import (
    Change, PublishedRelease, allocate_version, baseline, inventory, notes,
    read_advice, release_prompt, prepare_source, update_manifests,
)


RELEASE_PACKAGES = ("pancake", "pancake-cli", "pancake-gui", "pancake-web")
MANIFEST_PACKAGES = (*RELEASE_PACKAGES, "pancake-workspace")


def dependency_table(name):
    """Match the browser crate's target-specific edge and the native crates' global edges."""
    return "[target.'cfg(target_family = \"wasm\")'.dependencies]" if name == "pancake-web" else "[dependencies]"


class ReleasePlanTests(unittest.TestCase):
    """Check release behavior without publishing or invoking Copilot."""

    def test_stable_changelog_includes_prereleases_and_ignores_draft(self):
        stable = PublishedRelease("v0.1.0", "base", False)
        preview = PublishedRelease("v0.2.0-rc.1", "preview", True)
        self.assertEqual(baseline([preview, stable], "prerelease"), preview)
        self.assertEqual(baseline([preview, stable], "stable"), stable)
        self.assertIsNone(baseline([preview], "stable"))

    def test_legacy_release_and_prerelease_numbers_are_never_reused(self):
        legacy = PublishedRelease("v0.1.0", "base", True)
        self.assertEqual(allocate_version([legacy], {"v0.1.0"}, "minor", "prerelease"), "0.2.0-rc.1")
        first = PublishedRelease("v0.2.0-rc.1", "preview", True)
        self.assertEqual(
            allocate_version([first, legacy], {"v0.2.0-rc.1", "v0.2.0-rc.2"}, "patch", "prerelease"),
            "0.2.0-rc.3",
        )
        self.assertEqual(allocate_version([first, legacy], {"v0.1.0"}, "patch", "stable"), "0.2.0")
        self.assertEqual(allocate_version([legacy], {"v0.1.1"}, "patch", "stable"), "0.1.2")

    def test_breaking_changes_preserve_initial_development_and_bump_stable_major(self):
        initial = PublishedRelease("v0.3.0", "base", False)
        stable = PublishedRelease("v1.3.0", "base", False)
        self.assertEqual(allocate_version([initial], set(), "major", "stable"), "0.4.0")
        self.assertEqual(allocate_version([stable], set(), "major", "stable"), "2.0.0")

    def test_copilot_advice_cannot_invent_references_or_include_markup(self):
        first = Change("a" * 40, "Fix reading (#14)", "", True)
        self.assertIsNone(read_advice('{"bump":"0.9.0","highlights":[]}', [first]))
        for revision, summary in (
            ("z" * 12, "Read images"), ("a" * 12, "[link](https://bad.example)"), ("a" * 12, "Read\nimages"),
        ):
            result = json.dumps({"bump": "minor", "highlights": [{"change": revision, "summary": summary}]})
            self.assertIsNone(read_advice(result, [first]))
        advice = read_advice('{"bump":"patch","highlights":[{"change":"aaaaaaaaaaaa","summary":"Read images"}]}',
                             [first])
        self.assertEqual(advice, ("patch", [(first, "Read images")]))

    def test_notes_include_every_change_even_if_copilot_skips_it(self):
        product = Change("a" * 40, "Fix reading (#14)", "", True)
        companion = Change("b" * 40, "BokehForge [maintenance] @someone", "", False)
        result = notes("owner/repo", "a" * 40, None, [product, companion], [(product, "Read images")])
        self.assertIn("Read images", result)
        self.assertIn("https://github.com/owner/repo/pull/14", result)
        self.assertIn("https://github.com/owner/repo/commit/" + "b" * 40, result)
        self.assertIn("Other repository changes", result)
        self.assertIn("&#64;someone", result)
        self.assertIn("## Full changelog", result)

    def test_prompt_is_bounded_but_uses_product_history_for_the_bump(self):
        product = Change("a" * 40, "Fix reading", "details", True)
        old = Change("b" * 40, "Add stacking", "", True)
        companion = Change("c" * 40, "BokehForge", "huge " * 9000, False)
        result = release_prompt([product, companion] * 100 + [old], [product])
        self.assertLess(len(result), 16_000)
        self.assertIn('"version_scope": true', result)
        self.assertIn("details", result)

    def test_inventory_uses_first_parent_and_resolves_release_commit_to_its_source(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)

            def git(*args):
                return subprocess.check_output(
                    ["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.net", *args],
                    cwd=root, text=True,
                ).strip()

            def commit(path, subject):
                file = root / path
                file.parent.mkdir(parents=True, exist_ok=True)
                file.write_text(subject)
                git("add", path)
                git("commit", "-qm", subject)
                return git("rev-parse", "HEAD")

            git("init", "-q", "-b", "main")
            base = commit("pancake/foo", "Initial product")
            git("tag", "v0.1.0")
            source = commit("pancake/foo", "Improve stacking (#12)")
            git("switch", "-q", "-c", "candidate")
            commit("pancake/metadata", "Release Pancake v0.2.0-rc.1")
            git("tag", "v0.2.0-rc.1")
            git("switch", "-q", "main")
            final = commit("bokehforge/tool", "Improve review")
            git("tag", "v0.2.0-rc.2")
            releases = [
                {"tag_name": "v0.1.0", "draft": False, "prerelease": True},
                {"tag_name": "v0.2.0-rc.1", "draft": False, "prerelease": True},
                {"tag_name": "v0.2.0-rc.2", "draft": True, "prerelease": True},
            ]
            changes, published, occupied = inventory(root, final, releases)
            self.assertEqual([change.revision for change in changes], [final, source, base])
            self.assertEqual([change.product for change in changes], [False, True, True])
            self.assertEqual(published, [PublishedRelease("v0.2.0-rc.1", source, True),
                                         PublishedRelease("v0.1.0", base, True)])
            self.assertIn("v0.2.0-rc.2", occupied)
            with self.assertRaisesRegex(ValueError, "already ships newer source"):
                inventory(root, base, releases)
            inventory(root, base, releases, build_only=True)

    def test_version_update_changes_only_workspace_versions_and_exact_requirements(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            for name in MANIFEST_PACKAGES:
                parent = root if name == "pancake" else root / "crates" / name
                parent.mkdir(parents=True, exist_ok=True)
                content = f'[package]\nname = "{name}"\nversion = "0.1.0"\n'
                if name != "pancake":
                    content += f'\n{dependency_table(name)}\npancake = {{ version = "=0.1.0", path = "../.." }}\n'
                content += '\n[package.metadata.test]\nversion = "0.1.0"\n'
                (parent / "Cargo.toml").write_text(content)
            update_manifests(root, "0.2.0-rc.1")
            for path in root.rglob("Cargo.toml"):
                content = path.read_text()
                package = tomllib.loads(content)["package"]
                expected = "0.2.0-rc.1" if package["name"] in RELEASE_PACKAGES else "0.1.0"
                self.assertEqual(package["version"], expected)
                self.assertIn('[package.metadata.test]\nversion = "0.1.0"', content)
                if path.parent != root:
                    self.assertIn('version = "=0.2.0-rc.1"', content, path)

    def test_release_source_preserves_reviewed_dependency_resolution(self):
        for workspace_lock_version in ("0.1.0", "0.1.1"):
            with self.subTest(workspace_lock_version=workspace_lock_version), tempfile.TemporaryDirectory() as temporary:
                source = Path(temporary)
                manifest = source / "Cargo.toml"
                scripts = source / "scripts"
                scripts.mkdir()
                (scripts / "tool-versions.sh").write_text("PANCAKE_NIGHTLY=nightly-fixture\n")
                for name in MANIFEST_PACKAGES:
                    file = manifest if name == "pancake" else source / "crates" / name / "Cargo.toml"
                    file.parent.mkdir(parents=True, exist_ok=True)
                    content = '[package]\nversion = "0.1.0"\n'
                    if name != "pancake":
                        content += f'{dependency_table(name)}\npancake = {{ path = "../..", version = "=0.1.0" }}\n'
                    file.write_text(content)
                lock = source / "Cargo.lock"
                old_lock = 'version = 4\n' + "".join(
                    f'\n[[package]]\nname = "{name}"\nversion = "{workspace_lock_version}"\n'
                    for name in RELEASE_PACKAGES
                ) + '\n[[package]]\nname = "pancake-workspace"\nversion = "0.1.0"\n'
                old_lock += '\n[[package]]\nname = "external"\nversion = "0.1.0"\n'
                lock.write_text(old_lock)
                ledger = source / "dependency-policy.json"
                original_reviews = {
                    "schema_version": 1,
                    "duplicate_exceptions": [{
                        "name": "getrandom",
                        "version": "0.4.3",
                        "parents": [
                            {"name": "pancake", "version": "0.1.0", "requirement": "=0.4.3"},
                            {"name": "external", "version": "0.1.0", "requirement": "^0.4"},
                        ],
                        "reviewed_on": "2026-11-17",
                        "expires_on": "2027-02-15",
                    }],
                    "advisory_exceptions": [],
                }
                ledger.write_text(json.dumps(original_reviews))
                receipt = source / "assurance-platforms.json"
                old_receipt = {
                    "schema_version": 1, "canonical_miri_host": "Darwin", "required_ci_job": "nightly",
                    "nightly": "nightly-fixture",
                    "reviewed_files": {path.relative_to(source).as_posix(): hashlib.sha256(path.read_bytes()).hexdigest()
                                       for path in [*source.rglob("Cargo.toml"), lock]},
                }
                receipt.write_text(json.dumps(old_receipt))

                with patch("release_plan.subprocess.run", side_effect=AssertionError("Cargo must run in the build jobs")):
                    if workspace_lock_version != "0.1.0":
                        with self.assertRaisesRegex(ValueError, "Missing reviewed workspace package"):
                            prepare_source(source, "0.2.0-rc.1")
                        self.assertEqual(lock.read_text(), old_lock)
                        self.assertEqual(json.loads(receipt.read_text()), old_receipt)
                        self.assertEqual(json.loads(ledger.read_text()), original_reviews)
                        self.assertIn('version = "0.1.0"\n', manifest.read_text())
                    else:
                        candidate_files = prepare_source(source, "0.2.0-rc.1")
                        self.assertEqual(set(candidate_files), {*source.rglob("Cargo.toml"), lock, ledger, receipt})
                        validate(source)
                        self.assertIn('name = "external"\nversion = "0.1.0"\n', lock.read_text())
                        self.assertIn('name = "pancake-workspace"\nversion = "0.1.0"\n', lock.read_text())
                        self.assertIn('version = "0.2.0-rc.1"', manifest.read_text())
                        for name in RELEASE_PACKAGES:
                            self.assertIn(f'name = "{name}"\nversion = "0.2.0-rc.1"\n', lock.read_text())
                        original_reviews["duplicate_exceptions"][0]["parents"][0]["version"] = "0.2.0-rc.1"
                        self.assertEqual(json.loads(ledger.read_text()), original_reviews)


if __name__ == "__main__":
    unittest.main()
