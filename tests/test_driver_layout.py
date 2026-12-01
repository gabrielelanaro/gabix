from pathlib import Path
import runpy
import sys
import tempfile
import unittest

SCRIPTS = Path(__file__).resolve().parents[1] / "scripts"
sys.path.insert(0, str(SCRIPTS))
lint = runpy.run_path(str(SCRIPTS / "lint-module-layout.py"))


class DriverLayoutTests(unittest.TestCase):
    def test_nested_non_driver_modules_are_checked_from_all_targets(self):
        with tempfile.TemporaryDirectory() as temp:
            src = Path(temp)
            (src / "main.rs").write_text('include!("board.rs");')
            (src / "board.rs").write_text("mod fs { mod cache; }")
            (src / "fs").mkdir()
            (src / "fs/cache.rs").touch()
            probe = src / "probe.rs"
            probe.write_text('#[path = "fs/cache.rs"] mod cache;')
            def validate():
                return lint["check"](src, [src / "main.rs", probe], lint["rust_parser"](), False)
            self.assertEqual(validate(), [])
            (src / "fs/cache").mkdir()
            (src / "fs/cache/mod.rs").touch()
            self.assertTrue(any("mod cache requires exactly one" in e for e in validate()))
            (src / "fs/cache/mod.rs").unlink()
            (src / "fs/cache").rmdir()
            (src / "unused.rs").touch()
            self.assertIn("unused.rs: file has no matching module", validate()[0])

    def test_parent_source_belongs_inside_its_directory(self):
        with tempfile.TemporaryDirectory() as temp:
            src = Path(temp)
            root = src / "lib.rs"
            root.write_text("mod fs;")
            parent = src / "fs.rs"
            parent.write_text("mod cache;")
            directory = src / "fs"
            directory.mkdir()
            (directory / "cache.rs").touch()

            def validate():
                return lint["check"](src, [root], lint["rust_parser"](), False)

            self.assertEqual(len(validate()), 1)
            self.assertIn(f"move this file to {directory / 'mod.rs'}", validate()[0])
            parent.rename(directory / "mod.rs")
            self.assertEqual(validate(), [])

    def test_driver_layout_reports_both_subsystem_choices_and_orphans(self):
        with tempfile.TemporaryDirectory() as temp:
            src = Path(temp)
            usb = src / "drivers/usb"
            usb.mkdir(parents=True)
            (src / "drivers/mod.rs").write_text("pub mod usb; mod misplaced {}")
            (usb / "mod.rs").write_text("pub mod dwc2;")
            (usb / "dwc2.rs").touch()
            root = src / "lib.rs"
            root.write_text("mod drivers;")
            validate = lambda strict: lint["check"](src, [root], lint["rust_parser"](), strict)
            self.assertEqual(validate(False), [])
            errors = validate(True)
            self.assertEqual(len(errors), 1)
            self.assertIn("Select an existing subsystem", errors[0])
            self.assertIn("add a new subsystem", errors[0])
            (usb / "dwc2.rs").rename(usb / "wrong.rs")
            missing, orphan = validate(False)
            self.assertIn("mod dwc2 requires exactly one", missing)
            self.assertIn("wrong.rs: file has no matching module declaration", orphan)
