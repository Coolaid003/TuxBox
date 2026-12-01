import subprocess
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from unittest.mock import patch

from project_tuxbox.graphics_profile import (
    choose_profile,
    clone_prefix,
    graphics_profile,
    series_s_prefix,
)


class GraphicsProfileTests(unittest.TestCase):
    def test_terminal_menu_cancels_on_end_of_input(self):
        with patch("project_tuxbox.graphics_profile.shutil.which", return_value=None), \
                patch("project_tuxbox.graphics_profile.sys.stdin.isatty", return_value=True), \
                patch("builtins.print"), patch("builtins.input", side_effect=EOFError):
            self.assertIsNone(choose_profile({}))


class FakeHost:
    backend = "proton"

    def __init__(self, prefix):
        self.env = {"WINEPREFIX": str(prefix)}
        self.command = ["game"]
        self.runs = []

    def run(self, executable, arguments, *, timeout=None, capture=False):
        self.runs.append((executable, arguments))
        return SimpleNamespace(returncode=0)


class ClonePrefixTests(unittest.TestCase):
    def setUp(self):
        self.tmp = TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.prefix = Path(self.tmp.name) / "GE-Proton11-14-x86_64"
        (self.prefix / "dosdevices").mkdir(parents=True)
        (self.prefix / "drive_t").mkdir()
        (self.prefix / "dosdevices/t:").symlink_to(self.prefix / "drive_t")

    def test_an_existing_copy_is_reused(self):
        target = series_s_prefix(self.prefix)
        target.mkdir()
        (target / "marker").write_bytes(b"first")
        clone_prefix(self.prefix, target)
        self.assertTrue((target / "marker").is_file())
        self.assertEqual(list(self.prefix.parent.glob(f"{target.name}.new-*")), [])

    def test_a_failed_copy_leaves_nothing_behind(self):
        target = series_s_prefix(self.prefix)
        with patch("project_tuxbox.graphics_profile.subprocess.run",
                   side_effect=subprocess.CalledProcessError(1, "cp")):
            with self.assertRaises(subprocess.CalledProcessError):
                clone_prefix(self.prefix, target)
        self.assertFalse(target.exists())
        self.assertEqual(list(self.prefix.parent.glob(f"{target.name}.new-*")), [])


class SeriesSPrefixTests(unittest.TestCase):
    def setUp(self):
        self.tmp = TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        root = Path(self.tmp.name)
        self.prefix = root / "GE-Proton11-14-x86_64"
        (self.prefix / "drive_c/windows/system32").mkdir(parents=True)
        (self.prefix / "drive_c/windows/system32/reg.exe").write_bytes(b"reg")
        (self.prefix / "drive_t").mkdir()
        (self.prefix / "dosdevices").mkdir()
        (self.prefix / "dosdevices/t:").symlink_to(self.prefix / "drive_t")
        self.executable = root / "GTA6/game_scarlett_master.exe"
        self.executable.parent.mkdir()
        self.executable.write_bytes(b"exe")
        self.executable.with_name("shaders.rpf").write_bytes(b"pack")
        self.host = FakeHost(self.prefix)

    def test_the_series_s_prefix_is_kept_for_the_next_launch(self):
        with patch("project_tuxbox.graphics_profile.shutil.which", return_value="/usr/bin/bwrap"):
            with graphics_profile(self.executable, self.host, "series-s"):
                clone = Path(self.host.env["WINEPREFIX"])
                self.assertEqual(clone, series_s_prefix(self.prefix))
                (clone / "compiled-pipelines").write_bytes(b"warm")
                self.assertEqual(self.host.runs[-1][0], clone / "drive_c/windows/system32/reg.exe")
            self.assertFalse((clone / "dosdevices/t:").exists())
            self.assertFalse((clone / "dosdevices/t:").is_symlink())
            with graphics_profile(self.executable, self.host, "series-s"):
                self.assertEqual(Path(self.host.env["WINEPREFIX"]), clone)
                self.assertTrue((clone / "compiled-pipelines").is_file())
        self.assertEqual((self.prefix / "dosdevices/t:").resolve(), (self.prefix / "drive_t").resolve())

    def test_a_scratch_link_inside_the_copy_is_kept(self):
        with patch("project_tuxbox.graphics_profile.shutil.which", return_value="/usr/bin/bwrap"):
            with graphics_profile(self.executable, self.host, "series-s"):
                clone = Path(self.host.env["WINEPREFIX"])
            (clone / "drive_t").mkdir(exist_ok=True)
            (clone / "dosdevices/t:").symlink_to(clone / "drive_t")
            with graphics_profile(self.executable, self.host, "series-s"):
                self.assertTrue((clone / "dosdevices/t:").is_symlink())


if __name__ == "__main__":
    unittest.main()
