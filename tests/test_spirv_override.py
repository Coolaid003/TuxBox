from pathlib import Path
import tempfile
import unittest
from unittest.mock import Mock

from project_tuxbox.spirv_override import configure_spirv_override


class SpirvOverride(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = Path(tmp.name) / "spv"
        self.folder.mkdir()
        self.report = Mock()

    def test_off_unless_asked(self):
        env = {"PATH": "/bin"}
        configure_spirv_override("proton", env, self.report)
        self.assertEqual(env, {"PATH": "/bin"})
        self.report.assert_not_called()

    def test_proton_points_vkd3d_at_the_folder_and_mounts_it(self):
        env = {"TUXBOX_SPIRV_OVERRIDE": str(self.folder), "PRESSURE_VESSEL_FILESYSTEMS_RO": "/user/ro"}
        configure_spirv_override("proton", env, self.report)
        self.assertEqual(env["VKD3D_SHADER_OVERRIDE"], str(self.folder.resolve()))
        self.assertEqual(env["PRESSURE_VESSEL_FILESYSTEMS_RO"], f"{self.folder.resolve()}:/user/ro")
        # The cost has to be visible: vkd3d-proton stops using its SPIR-V cache.
        self.assertIn("cache", self.report.call_args.args[0])

    def test_wine_needs_no_container_mount(self):
        env = {"TUXBOX_SPIRV_OVERRIDE": str(self.folder)}
        configure_spirv_override("wine", env, self.report)
        self.assertEqual(env["VKD3D_SHADER_OVERRIDE"], str(self.folder.resolve()))
        self.assertNotIn("PRESSURE_VESSEL_FILESYSTEMS_RO", env)

    def test_native_windows_is_left_alone(self):
        env = {"TUXBOX_SPIRV_OVERRIDE": str(self.folder)}
        configure_spirv_override("native", env, self.report)
        self.assertNotIn("VKD3D_SHADER_OVERRIDE", env)

    def test_the_users_own_override_wins(self):
        env = {"TUXBOX_SPIRV_OVERRIDE": str(self.folder), "VKD3D_SHADER_OVERRIDE": "/user/spv"}
        configure_spirv_override("proton", env, self.report)
        self.assertEqual(env["VKD3D_SHADER_OVERRIDE"], "/user/spv")
        self.assertNotIn("PRESSURE_VESSEL_FILESYSTEMS_RO", env)
        self.assertIn("VKD3D_SHADER_OVERRIDE", self.report.call_args.args[0])

    def test_a_missing_folder_is_reported_and_ignored(self):
        env = {"TUXBOX_SPIRV_OVERRIDE": str(self.folder / "missing")}
        configure_spirv_override("proton", env, self.report)
        self.assertNotIn("VKD3D_SHADER_OVERRIDE", env)
        self.assertIn("not a folder", self.report.call_args.args[0])


if __name__ == "__main__":
    unittest.main()
