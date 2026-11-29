"""XCRDAPI must export every symbol the 26100 retail binaries import from it.

`xgameruntime.dll` imports 20 `XCrd*` entry points and `xmem.dll` imports
`DStorageGetMappedControlPage`. A Windows loader resolves the whole import
table before `DllMain`, so one missing name stops either DLL from loading at
all. The expected names are pinned in `fixtures/xcrdapi-26100-imports.json`
together with the SHA-256 of the retail binaries they were read from.

Set `TUXBOX_CONSOLE_ROOT` to a local console reference to re-read the retail binaries
and check the pinned hashes and import counts against them. Without it, and a
Windows compiler for the layout translation unit, those live checks skip and the
pinned interface facts are what is enforced. The reference material itself stays
out of the repository: only hashes, counts and IIDs are recorded.
"""
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
DEF = ROOT / "runtime/xcrdapi/xcrdapi.def"
ABI = ROOT / "runtime/xcrdapi/src/abi.rs"
LAYOUT = ROOT / "runtime/xcrdapi/layout_check.cpp"
FIXTURE = ROOT / "tests/fixtures/xcrdapi-26100-imports.json"
BUILT = ROOT / "build/xcrdapi/xcrdapi.dll"

# The 26100 runtime surface TuxBox implements. These are interface names, not a
# dump of a retail binary: the full import lists are read from a local console
# reference when TUXBOX_CONSOLE_ROOT is set.
REQUIRED = {
    "DStorageGetFactory",
    "DStorageGetMappedControlPage",
    "XCrdBuildPath",
    "XCrdCloseAdapter",
    "XCrdFindStorageDevice",
    "XCrdFreeDevicePathBuffer",
    "XCrdHasInternalDeviceId",
    "XCrdIsInternalStorageDevice",
    "XCrdMount",
    "XCrdMountContentType",
    "XCrdOpenAdapter",
    "XCrdParsePath",
    "XCrdQueryCrdInformation",
    "XCrdQueryDevicePath",
    "XCrdQueryWriteStats",
    "XCrdQueryXvdInformation",
    "XCrdStreamingQueryInformationByPath",
    "XCrdStreamingQueryRegionInformationByPath",
    "XCrdStreamingQueryRegionSpecifiersByPath",
    "XCrdStreamingQueueQueryRegionListByPath",
    "XCrdUnmount",
    "XCrdUnmountByPath",
}


def def_exports(path=DEF):
    """The names the linker exports from the provider, read from its .def."""
    exports = set()
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.split(";", 1)[0].strip()
        if not line or line == "EXPORTS" or line.startswith("LIBRARY"):
            continue
        name = line.split()[0]
        if re.fullmatch(r"[A-Za-z_][A-Za-z0-9_@?$]*", name):
            exports.add(name)
    return exports


def fixture_imports():
    return json.loads(FIXTURE.read_text(encoding="utf-8"))


def require_llvm():
    names = [os.environ.get("TUXBOX_LLVM_READOBJ"), "llvm-readobj",
             *(f"llvm-readobj-{version}" for version in range(22, 13, -1))]
    for name in names:
        if name and (executable := shutil.which(name)):
            return executable
    raise unittest.SkipTest("llvm-readobj is not on PATH; set TUXBOX_LLVM_READOBJ")


def read_imports(executable, binary, module):
    output = subprocess.run([executable, "--coff-imports", str(binary)], text=True,
                            capture_output=True, check=True).stdout
    symbols = set()
    current = None
    for line in output.splitlines():
        name = re.match(r"\s*Name: (.+)$", line)
        if name:
            current = name.group(1)
        symbol = re.match(r"\s*Symbol: (.+?) \(\d+\)$", line)
        if symbol and current and current.lower() == module.lower():
            symbols.add(symbol.group(1))
    return symbols


def read_export_table(executable, binary):
    output = subprocess.run([executable, "--coff-exports", str(binary)], text=True,
                            capture_output=True, check=True).stdout
    return {m.group(1) for m in re.finditer(r"^\s*Name: (.+)$", output, re.MULTILINE)}


def reference_root():
    root = os.environ.get("TUXBOX_CONSOLE_ROOT")
    if not root:
        raise unittest.SkipTest("set TUXBOX_CONSOLE_ROOT to a local console reference to check the 26100 layout")
    return Path(root)


class XcrdapiRetailImportTests(unittest.TestCase):
    def test_export_table_covers_every_retail_import(self):
        exports = def_exports()
        missing = sorted(REQUIRED - exports)
        self.assertEqual(missing, [], f"XCRDAPI.dll does not export {missing}")

    def test_fixture_still_matches_the_retail_binaries(self):
        root = reference_root()
        executable = require_llvm()
        for entry in fixture_imports()["binaries"]:
            binary = root / entry["path"]
            self.assertTrue(binary.is_file(), f"{binary} is missing")
            digest = hashlib.sha256(binary.read_bytes()).hexdigest()
            self.assertEqual(digest, entry["sha256"], f"{binary} differs from the pinned retail binary")
            imports = read_imports(executable, binary, entry["module"])
            self.assertEqual(len(imports), entry["import_count"],
                             f"{binary} imports a different number from {entry['module']}")
            self.assertEqual(sorted(imports - def_exports()), [],
                             f"XCRDAPI.dll does not export what {binary} imports")

    def test_built_provider_exports_the_retail_imports(self):
        if not BUILT.is_file():
            self.skipTest("build/xcrdapi/xcrdapi.dll has not been built")
        executable = require_llvm()
        exports = read_export_table(executable, BUILT)
        missing = sorted(REQUIRED - exports)
        self.assertEqual(missing, [], f"the built provider does not export {missing}")


class XcrdapiInterfaceTests(unittest.TestCase):
    """The provider must answer the X1/X2 IIDs the 26100 header declares."""

    TRAITS = {"IDStorageFactoryX1": "IFactory1", "IDStorageFactoryX2": "IFactory2",
              "IDStorageQueueX1": "IQueue1", "IDStorageQueueX2": "IQueue2"}

    def test_abi_declares_the_26100_interface_iids(self):
        abi = ABI.read_text(encoding="utf-8")
        for interface, iid in fixture_imports()["interfaces"].items():
            if interface == "source":
                continue
            trait = self.TRAITS[interface]
            self.assertRegex(abi, rf'#\[interface\("{iid}"\)\]\s*pub unsafe trait {trait}\b',
                             f"{trait} does not carry the 26100 {interface} IID {iid}")

    def test_fixture_iids_match_the_26100_header(self):
        header = reference_root() / "xbox/include/gen9/dstorage_xs.h"
        declared = dict(re.findall(r'DECLARE_INTERFACE_IID_\((\w+), \w+, "([0-9a-f-]+)"\)',
                                   header.read_text(encoding="utf-8")))
        for interface, iid in fixture_imports()["interfaces"].items():
            if interface == "source":
                continue
            self.assertEqual(declared.get(interface), iid, f"{interface} differs from the 26100 header")

    def test_request_layout_compiles_against_the_26100_header(self):
        root = reference_root()
        try:
            import build
            tools = build.Toolchain()
        except (ImportError, ValueError) as error:
            self.skipTest(f"no Windows compiler configured: {error}")
        with tempfile.TemporaryDirectory() as tmp:
            tools.compile(LAYOUT, Path(tmp), f"/I{root / 'xbox/include/gen9'}",
                          f"/I{root / 'xbox/include'}")


if __name__ == "__main__":
    unittest.main()
