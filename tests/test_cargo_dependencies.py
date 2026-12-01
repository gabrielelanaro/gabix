"""Exercise the dependency rule through an ordinary Cargo build."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


REPO = Path(__file__).resolve().parents[1]


class CargoDependencyTest(unittest.TestCase):
    def test_lint_rejects_misnamed_package_directory(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            scripts = root / "scripts"
            scripts.mkdir()
            for script in ("lint.sh", "check-cargo-dependencies.py"):
                shutil.copy(REPO / "scripts" / script, scripts)
            (root / "Cargo.toml").write_text("""
[workspace]
members = ["crates/short"]
resolver = "2"
[workspace.metadata.allowed-dependencies]
gabix-example = []
""")
            package = root / "crates/short"
            (package / "src").mkdir(parents=True)
            (package / "src/lib.rs").touch()
            (package / "Cargo.toml").write_text(
                '[package]\nname = "gabix-example"\nversion = "0.1.0"\nedition = "2021"\n'
            )
            result = subprocess.run(
                ["sh", "scripts/lint.sh"], cwd=root, capture_output=True, text=True, timeout=60,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("place this package in crates/gabix-example/", result.stderr)

    def test_build_rejects_board_to_board_dependency(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "scripts").mkdir()
            shutil.copy(REPO / "scripts/check-cargo-dependencies.py", root / "scripts")
            (root / "Cargo.toml").write_text("""
[workspace]
members = ["crates/kernel-core", "crates/pi2", "crates/arm-virt"]
resolver = "2"
[workspace.metadata.allowed-dependencies]
kernel-core = []
pi2 = ["kernel-core"]
arm-virt = ["kernel-core"]
""")
            for name in ("kernel-core", "pi2", "arm-virt"):
                crate = root / "crates" / name
                (crate / "src").mkdir(parents=True)
                (crate / "src/lib.rs").touch()
                manifest = f'[package]\nname = "{name}"\nversion = "0.1.0"\nedition = "2021"\n'
                if name != "kernel-core":
                    manifest += '[dependencies]\nkernel-core = { path = "../kernel-core" }\n'
                (crate / "Cargo.toml").write_text(manifest)
            shutil.copy(REPO / "crates/gabix-kernel/build.rs", root / "crates/kernel-core")

            def build():
                return subprocess.run(
                    ["cargo", "check", "--offline", "-p", "pi2"], cwd=root,
                    capture_output=True, text=True, timeout=60,
                )

            first = build()
            self.assertEqual(first.returncode, 0, first.stderr)
            manifest = root / "crates/pi2/Cargo.toml"
            valid = manifest.read_text()
            manifest.write_text(valid + """
[target.'cfg(target_arch = "arm")'.dev-dependencies]
other-board = { package = "arm-virt", path = "../arm-virt" }
""")
            forbidden = build()
            self.assertNotEqual(forbidden.returncode, 0)
            self.assertIn("pi2 -> arm-virt: forbidden dev dependency", forbidden.stderr)
            manifest.write_text(valid)
            recovered = build()
            self.assertEqual(recovered.returncode, 0, recovered.stderr)


if __name__ == "__main__":
    unittest.main()
