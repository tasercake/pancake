"""Guard the explicit cross-host Miri contract without weakening native gates."""

import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


class MiriHostPolicyTests(unittest.TestCase):
    """Changed source and an unavailable host must never become a Miri pass."""

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        (self.root / 'src').mkdir()
        (self.root / 'scripts').mkdir()
        (self.root / 'scripts/tool-versions.sh').write_text('PANCAKE_NIGHTLY=nightly-2026-11-15\n')
        files = {'src/lib.rs': 'pub fn checked() {}\n', 'Cargo.toml': '[package]\n', 'Cargo.lock': 'version = 4\n'}
        for name, content in files.items():
            (self.root / name).write_text(content)
        self.policy = {'schema_version': 1, 'canonical_miri_host': 'Darwin',
                       'required_ci_job': 'nightly', 'nightly': 'nightly-2026-11-15',
                       'reviewed_files': {name: hashlib.sha256((self.root / name).read_bytes()).hexdigest() for name in files}}
        (self.root / 'assurance-platforms.json').write_text(json.dumps(self.policy))

    def invoke(self, host, mode):
        return subprocess.run([sys.executable, str(Path(__file__).with_name('miri_host_policy.py')),
                               str(self.root), mode, '--host', host], capture_output=True, text=True, check=False)

    def test_linux_all_keeps_native_gates_and_names_required_external_miri(self):
        result = self.invoke('Linux', 'all-plan')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines(), ['fast', 'test-full', 'coverage', 'deps', 'mutants', 'layouts', 'branches', 'guardrails'])
        self.assertIn('Miri NOT RUN on Linux', result.stderr)
        self.assertIn('required macOS CI job: nightly', result.stderr)
        self.assertNotIn('PASS', result.stderr)

    def test_mac_all_keeps_actual_miri_and_linux_cannot_claim_local_miri(self):
        result = self.invoke('Darwin', 'all-plan')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('nightly', result.stdout.splitlines())
        refused = self.invoke('Linux', 'miri')
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn('requires canonical Darwin host', refused.stderr)

    def test_changed_or_new_production_source_requires_boundary_review(self):
        (self.root / 'src/lib.rs').write_text('#[cfg(target_os = "linux")] pub fn changed() {}\n')
        result = self.invoke('Darwin', 'validate')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('changed reviewed file', result.stderr)
        (self.root / 'src/lib.rs').write_text('pub fn checked() {}\n')
        (self.root / 'src/linux.rs').write_text('pub fn platform_only() {}\n')
        result = self.invoke('Darwin', 'validate')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('production source inventory changed', result.stderr)

    def test_workspace_crate_manifest_and_source_require_reviewed_hashes(self):
        cli = self.root / 'crates/pancake-cli'
        (cli / 'src').mkdir(parents=True)
        files = {'crates/pancake-cli/Cargo.toml': '[package]\n',
                 'crates/pancake-cli/src/main.rs': 'fn main() {}\n'}
        for name, content in files.items():
            (self.root / name).write_text(content)
        missing = self.invoke('Darwin', 'validate')
        self.assertNotEqual(missing.returncode, 0)
        self.assertIn('production source inventory changed', missing.stderr)

        self.policy['reviewed_files'].update(
            {name: hashlib.sha256(content.encode()).hexdigest() for name, content in files.items()}
        )
        (self.root / 'assurance-platforms.json').write_text(json.dumps(self.policy))
        reviewed = self.invoke('Darwin', 'validate')
        self.assertEqual(reviewed.returncode, 0, reviewed.stderr)
        (cli / 'Cargo.toml').write_text('[package]\nname = "changed"\n')
        changed = self.invoke('Darwin', 'validate')
        self.assertNotEqual(changed.returncode, 0)
        self.assertIn('changed reviewed file crates/pancake-cli/Cargo.toml', changed.stderr)

    def test_embedded_slint_source_requires_reviewed_hash(self):
        gui = self.root / 'crates/pancake-gui'
        (gui / 'src').mkdir(parents=True)
        files = {'crates/pancake-gui/Cargo.toml': '[package]\n',
                 'crates/pancake-gui/src/main.rs': 'fn main() {}\n',
                 'crates/pancake-gui/src/workspace.slint': 'export component Window {}\n'}
        for name, content in files.items():
            (self.root / name).write_text(content)
        self.policy['reviewed_files'].update(
            {name: hashlib.sha256(content.encode()).hexdigest() for name, content in files.items()}
        )
        (self.root / 'assurance-platforms.json').write_text(json.dumps(self.policy))
        reviewed = self.invoke('Darwin', 'validate')
        self.assertEqual(reviewed.returncode, 0, reviewed.stderr)
        (gui / 'src/workspace.slint').write_text('export component Different {}\n')
        changed = self.invoke('Darwin', 'validate')
        self.assertNotEqual(changed.returncode, 0)
        self.assertIn('changed reviewed file crates/pancake-gui/src/workspace.slint', changed.stderr)

    def test_embedded_workspace_contract_requires_reviewed_hash(self):
        data = '{"history_limit": 12}\n'
        (self.root / 'workspace.json').write_text(data)
        self.policy['reviewed_files']['workspace.json'] = hashlib.sha256(data.encode()).hexdigest()
        (self.root / 'assurance-platforms.json').write_text(json.dumps(self.policy))
        reviewed = self.invoke('Darwin', 'validate')
        self.assertEqual(reviewed.returncode, 0, reviewed.stderr)
        (self.root / 'workspace.json').write_text('{"history_limit": 5}\n')
        changed = self.invoke('Darwin', 'validate')
        self.assertNotEqual(changed.returncode, 0)
        self.assertIn('changed reviewed file workspace.json', changed.stderr)

    def test_dependency_resolution_and_unknown_platform_fail_closed(self):
        (self.root / 'Cargo.lock').write_text('version = 5\n')
        result = self.invoke('Darwin', 'validate')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('changed reviewed file', result.stderr)
        (self.root / 'Cargo.lock').write_text('version = 4\n')
        (self.root / 'scripts/tool-versions.sh').write_text('PANCAKE_NIGHTLY=nightly-other\n')
        result = self.invoke('Darwin', 'validate')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('nightly tool pin changed', result.stderr)
        (self.root / 'scripts/tool-versions.sh').write_text('PANCAKE_NIGHTLY=nightly-2026-11-15\n')
        result = self.invoke('UnknownOS', 'all-plan')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('unclassified assurance host', result.stderr)


if __name__ == '__main__':
    unittest.main()
