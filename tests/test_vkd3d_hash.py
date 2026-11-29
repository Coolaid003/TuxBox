import contextlib
import io
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from project_tuxbox.vkd3d_hash import file_hash, vkd3d_hash, vkd3d_hash_name
from tools.vkd3d_hashes import main as list_hashes


class Fnv1(unittest.TestCase):
    def test_known_vectors(self):
        # 64-bit FNV-1: multiply, then XOR each byte.
        self.assertEqual(vkd3d_hash(b""), 0xcbf29ce484222325)
        self.assertEqual(vkd3d_hash(b"a"), 0xaf63bd4c8601b7be)
        self.assertEqual(vkd3d_hash(b"foobar"), 0x340d8765a4dda9c2)

    def test_not_fnv1a(self):
        # vkd3d-proton's comment says FNV-1a, but the code is FNV-1. FNV-1a of "a" is af63dc4c8601ec8c.
        self.assertNotEqual(vkd3d_hash(b"a"), 0xaf63dc4c8601ec8c)

    def test_name_is_sixteen_lowercase_hex_digits(self):
        # VKD3D_SHADER_DUMP_PATH and VKD3D_SHADER_OVERRIDE name files with %016llx.
        self.assertEqual(vkd3d_hash_name(b""), "cbf29ce484222325")
        for data in (b"", b"a", b"foobar", bytes(range(256))):
            name = vkd3d_hash_name(data)
            self.assertRegex(name, r"^[0-9a-f]{16}$")
            self.assertEqual(int(name, 16), vkd3d_hash(data))

    def test_file_hash_covers_the_whole_file(self):
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "shader.cso"
            path.write_bytes(b"foo" + b"bar")
            self.assertEqual(file_hash(path), "340d8765a4dda9c2")


class ListTool(unittest.TestCase):
    def test_lists_cso_files_under_a_folder_with_their_hash(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "runtime" / "abc").mkdir(parents=True)
            (root / "runtime" / "abc" / "one.cso").write_bytes(b"a")
            (root / "runtime" / "two.cso").write_bytes(b"foobar")
            (root / "runtime" / "notes.txt").write_bytes(b"ignored")
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                self.assertEqual(list_hashes([str(root / "runtime")]), 0)
            self.assertEqual(out.getvalue().splitlines(), [
                "af63bd4c8601b7be abc/one.cso",
                "340d8765a4dda9c2 two.cso",
            ])

    def test_a_missing_folder_fails(self):
        with TemporaryDirectory() as tmp, contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(list_hashes([str(Path(tmp) / "missing")]), 1)


if __name__ == "__main__":
    unittest.main()
