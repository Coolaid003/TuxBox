from pathlib import Path
import struct
import unittest

from tools.check_vkd3d_override import (ADD, PROGRAMS, expected_words, lanes_seen, overridden, override_env,
                                        replace_constant, windows_path)


def module(*instructions):
    header = [0x07230203, 0x00010300, 0, 100, 0]
    words = list(header)
    for opcode, *operands in instructions:
        words.append(((len(operands) + 1) << 16) | opcode)
        words.extend(operands)
    return struct.pack(f"<{len(words)}I", *words)


OP_TYPE_INT, OP_CONSTANT = 21, 43


class Environment(unittest.TestCase):
    def test_dump_run(self):
        base = {"PATH": "/bin"}
        env = override_env(base, dump=Path("/work/dump"))
        self.assertEqual(env["VKD3D_SHADER_DUMP_PATH"], "/work/dump")
        self.assertNotIn("VKD3D_SHADER_OVERRIDE", env)
        self.assertEqual(env["VKD3D_DEBUG"], "info")
        # The override message comes from libs/vkd3d-shader, which has its own log level.
        self.assertEqual(env["VKD3D_SHADER_DEBUG"], "info")
        # A cached pipeline would skip the conversion that writes or replaces the module.
        self.assertEqual(env["VKD3D_SHADER_CACHE_PATH"], "0")
        # vkd3d-proton writes into the dump folder, so the container must see it writable.
        self.assertEqual(env["PRESSURE_VESSEL_FILESYSTEMS_RW"], "/work/dump")
        self.assertNotIn("PRESSURE_VESSEL_FILESYSTEMS_RO", env)
        self.assertEqual(base, {"PATH": "/bin"})

    def test_override_with_a_unix_path_keeps_the_users_mounts(self):
        env = override_env({"PRESSURE_VESSEL_FILESYSTEMS_RO": "/user/mount", "VKD3D_DEBUG": "warn"},
                           override=Path("/work/spv"))
        self.assertEqual(env["VKD3D_SHADER_OVERRIDE"], "/work/spv")
        self.assertNotIn("VKD3D_SHADER_DUMP_PATH", env)
        self.assertEqual(env["PRESSURE_VESSEL_FILESYSTEMS_RO"], "/work/spv:/user/mount")
        self.assertEqual(env["VKD3D_DEBUG"], "info")

    def test_override_with_a_drive_path(self):
        env = override_env({}, override=Path("/work/spv"), windows=True)
        self.assertEqual(env["VKD3D_SHADER_OVERRIDE"], "Z:\\work\\spv")
        # The container still needs the Unix folder.
        self.assertEqual(env["PRESSURE_VESSEL_FILESYSTEMS_RO"], "/work/spv")

    def test_windows_path(self):
        self.assertEqual(windows_path(Path("/a/b c/d")), "Z:\\a\\b c\\d")


class Sentinel(unittest.TestCase):
    def test_replaces_the_one_matching_integer_constant(self):
        source = module((OP_TYPE_INT, 5, 32, 0), (OP_CONSTANT, 5, 6, 7), (OP_CONSTANT, 5, 7, 3))
        patched = replace_constant(source, 7, 1000007)
        words = struct.unpack(f"<{len(patched) // 4}I", patched)
        self.assertEqual(words[9:13], (0x0004002b, 5, 6, 1000007))
        self.assertEqual(words[13:], (0x0004002b, 5, 7, 3))
        self.assertEqual(len(patched), len(source))

    def test_refuses_a_missing_or_ambiguous_constant(self):
        none = module((OP_TYPE_INT, 5, 32, 0), (OP_CONSTANT, 5, 6, 3))
        with self.assertRaises(ValueError):
            replace_constant(none, 7, 8)
        two = module((OP_TYPE_INT, 5, 32, 0), (OP_CONSTANT, 5, 6, 7), (OP_CONSTANT, 5, 8, 7))
        with self.assertRaises(ValueError):
            replace_constant(two, 7, 8)

    def test_ignores_a_float_constant_with_the_same_bits(self):
        source = module((22, 9, 32), (OP_TYPE_INT, 5, 32, 0), (OP_CONSTANT, 9, 6, 7), (OP_CONSTANT, 5, 8, 7))
        patched = struct.unpack(f"<{len(source) // 4}I", replace_constant(source, 7, 8))
        self.assertEqual(patched[-5], 7)
        self.assertEqual(patched[-1], 8)

    def test_refuses_what_is_not_spirv(self):
        with self.assertRaises(ValueError):
            replace_constant(b"DXBC" + bytes(28), 7, 8)


class Programs(unittest.TestCase):
    def test_lane_program_has_no_wave_size(self):
        source, profile = PROGRAMS["lanes"]
        self.assertNotIn("WaveSize", source)
        self.assertEqual(profile, "cs_6_0")

    def test_wave_program_asks_for_32_lanes(self):
        source, profile = PROGRAMS["wave32"]
        self.assertIn("[WaveSize(32)]", source)
        self.assertIn("WaveGetLaneCount()", source)
        # WaveSize needs shader model 6.6.
        self.assertEqual(profile, "cs_6_6")


class Results(unittest.TestCase):
    def test_expected_words(self):
        self.assertEqual(expected_words(4), [7, 10, 13, 16])
        self.assertEqual(expected_words(3, add=1000007), [1000007, 1000010, 1000013])

    def test_expected_words_of_the_wave_program(self):
        self.assertEqual(expected_words(3, lanes=32), [103, 103, 103])
        self.assertEqual(expected_words(2, add=1000007, lanes=64), [1000199, 1000199])

    def test_lanes_seen(self):
        self.assertEqual(lanes_seen([103, 103], ADD), {32})
        self.assertEqual(lanes_seen([199, 103], ADD), {32, 64})
        self.assertEqual(lanes_seen(None, ADD), set())

    def test_override_line(self):
        log = ("info:vkd3d-proton:vkd3d_shader_compile_dxil: Overriding shader hash 340d8765a4dda9c2 "
               "with alternative SPIR-V module from Z:\\work\\spv!\n")
        self.assertTrue(overridden(log, "340d8765a4dda9c2"))
        self.assertFalse(overridden(log, "cbf29ce484222325"))
        self.assertFalse(overridden("nothing here\n", "340d8765a4dda9c2"))


if __name__ == "__main__":
    unittest.main()
