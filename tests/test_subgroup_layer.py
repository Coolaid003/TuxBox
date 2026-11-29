import ctypes
import json
from pathlib import Path
import shutil
import subprocess
from tempfile import TemporaryDirectory
import unittest

from tools.subgroup_layer import LAYER, REFERENCE, build_layer, layer_env, parse


def headers():
    if not shutil.which("cc"):
        return False
    probe = subprocess.run(["cc", "-E", "-x", "c", "-"], input="#include <vulkan/vk_layer.h>\n", text=True,
                           capture_output=True)
    return probe.returncode == 0


class Manifest(unittest.TestCase):
    def test_names_the_library_the_build_writes(self):
        layer = json.loads((REFERENCE / "layer.json").read_text())["layer"]
        self.assertEqual(layer["name"], LAYER)
        self.assertEqual(layer["library_path"], "./subgroup_log.so")


@unittest.skipUnless(headers(), "needs a C compiler and the Vulkan headers")
class Build(unittest.TestCase):
    def test_builds_a_loadable_layer(self):
        with TemporaryDirectory() as tmp:
            folder = build_layer(Path(tmp) / "layer")
            self.assertTrue((folder / "subgroup_log.json").is_file())
            library = ctypes.CDLL(str(folder / "subgroup_log.so"))
            self.assertTrue(hasattr(library, "vkNegotiateLoaderLayerInterfaceVersion"))


class Environment(unittest.TestCase):
    def test_enables_the_layer_and_keeps_user_settings(self):
        base = {"VK_INSTANCE_LAYERS": "overlay", "VK_ADD_LAYER_PATH": "/user/layers",
                "PRESSURE_VESSEL_FILESYSTEMS_RO": "/user/ro"}
        env = layer_env(base, Path("/tb/layer"), Path("/work/subgroups.log"))
        self.assertEqual(env["VK_INSTANCE_LAYERS"], f"{LAYER}:overlay")
        self.assertEqual(env["VK_ADD_LAYER_PATH"], "/tb/layer:/user/layers")
        self.assertEqual(env["TUXBOX_SUBGROUP_LOG"], "/work/subgroups.log")
        # The container reads the layer and writes the log.
        self.assertEqual(env["PRESSURE_VESSEL_FILESYSTEMS_RO"], "/tb/layer:/user/ro")
        self.assertEqual(env["PRESSURE_VESSEL_FILESYSTEMS_RW"], "/work")
        self.assertEqual(base["VK_INSTANCE_LAYERS"], "overlay")

    def test_uses_the_users_layer_path_when_set(self):
        env = layer_env({"VK_LAYER_PATH": "/user/layers"}, Path("/tb/layer"), Path("/work/s.log"))
        self.assertEqual(env["VK_LAYER_PATH"], "/tb/layer:/user/layers")
        self.assertNotIn("VK_ADD_LAYER_PATH", env)


class Log(unittest.TestCase):
    def test_parses_device_and_stage_lines(self):
        text = ("device subgroup=32..64 stages=0x80000060 control=1 full=1\n"
                "stage compute 0x20 flags=0x0 required=none code=1024\n"
                "stage graphics 0x10 flags=0x1 required=32 code=-\n"
                "garbage line\n")
        device, stages = parse(text)
        self.assertEqual(device, {"min": 32, "max": 64, "stages": 0x80000060, "control": True, "full": True})
        self.assertEqual(stages, [
            {"kind": "compute", "stage": 0x20, "flags": 0, "required": None, "code": 1024},
            {"kind": "graphics", "stage": 0x10, "flags": 1, "required": 32, "code": None},
        ])


if __name__ == "__main__":
    unittest.main()
