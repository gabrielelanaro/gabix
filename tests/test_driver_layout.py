from pathlib import Path
import runpy
import sys
import tempfile
import unittest

SCRIPTS = Path(__file__).resolve().parents[1] / "scripts"
sys.path.insert(0, str(SCRIPTS))
lint = runpy.run_path(str(SCRIPTS / "lint-driver-layout.py"))


class DriverLayoutTests(unittest.TestCase):
    def test_driver_layout_reports_both_subsystem_choices_and_orphans(self):
        with tempfile.TemporaryDirectory() as temp:
            src = Path(temp)
            usb = src / "drivers/usb"
            usb.mkdir(parents=True)
            (src / "drivers.rs").write_text("pub mod usb; mod misplaced {}")
            (usb / "mod.rs").write_text("pub mod dwc2;")
            (usb / "dwc2.rs").touch()
            validate = lambda strict: lint["check"](src, lint["rust_parser"](), strict)
            self.assertEqual(validate(False), [])
            errors = validate(True)
            self.assertEqual(len(errors), 1)
            self.assertIn("Select an existing subsystem", errors[0])
            self.assertIn("add a new subsystem", errors[0])
            (usb / "dwc2.rs").rename(usb / "wrong.rs")
            missing, orphan = validate(False)
            self.assertIn("mod dwc2 requires exactly one", missing)
            self.assertIn("wrong.rs: file has no matching module declaration", orphan)
