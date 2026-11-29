from pathlib import Path
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[1]


def manifest(path):
    return tomllib.loads(path.read_text())


class CrateLicenses(unittest.TestCase):
    def test_every_workspace_crate_declares_apache_2(self):
        workspace = manifest(ROOT / "Cargo.toml")["workspace"]
        inherited = workspace.get("package", {}).get("license")
        for member in workspace["members"]:
            with self.subTest(member=member):
                license = manifest(ROOT / member / "Cargo.toml")["package"].get("license")
                if isinstance(license, dict) and license.get("workspace"):
                    license = inherited
                self.assertEqual(license, "Apache-2.0")

    def test_the_shader_compiler_declares_apache_2(self):
        package = manifest(ROOT / "tools/shader-compiler/Cargo.toml")["package"]
        self.assertEqual(package.get("license"), "Apache-2.0")


if __name__ == "__main__":
    unittest.main()
