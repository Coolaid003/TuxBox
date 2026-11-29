"""Check the runtime's console ABI facts against a locally supplied SDK.

Set ``TUXBOX_CONSOLE_ROOT`` to a directory holding the console headers (and, optionally,
the import archive a title links): the checks skip without it. With it, the
header declarations the runtime models are compiled with clang-cl, so sizes,
field offsets, prototypes and error codes are measured rather than assumed, and
the archive's relocations give each wrapper's interface and vtable slot.

The facts live in ``runtime/xgameruntime``; nothing here ships console material.
"""
import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

import build

# Class identities of the API sets the runtime serves, and the interface each
# wrapper asks for inside its class.
XPACKAGE = ("af406016-e850-4aa8-a88d-2f3dcb9dac7e", "0b9d556e-ab70-43f4-baa0-9999ac4cb040")
STORAGE = ("f4faf4d4-2d04-4fce-b3e0-474a713a3e84", "41a4e10c-5a7e-41d9-8c37-37bde62a07d6")
GAMESAVE = ("704c3f58-e629-4cc2-b197-30511b996fe2", "1bfff3af-f14a-40a3-8e35-9ada906593f9")

# Wrapper -> the class it asks for, and the vtable offsets its body loads. The
# offset divided by eight is the slot the runtime maps.
CALLS = {
    "XPackageGetCurrentProcessPackageIdentifier": (XPACKAGE, "0x18"),
    "XPackageIsPackagedProcess": (XPACKAGE, "0x20"),
    "XPackageGetMountPathSize": (XPACKAGE, "0xc0"),
    "XPackageGetMountPath": (XPACKAGE, "0xc8"),
    "XPackageCloseMountHandle": (XPACKAGE, "0xd0"),
    "XPackageMountWithUiAsync": (XPACKAGE, "0x128"),
    "XPackageMountWithUiResult": (XPACKAGE, "0x130"),
    "XPersistentLocalStorageGetPath": (STORAGE, "0x20"),
    "XPersistentLocalStorageMountForPackage": (STORAGE, "0x40"),
    "XGameSaveFilesGetFolderWithUiAsync": (GAMESAVE, "0xf0"),
    "XGameSaveFilesGetFolderWithUiResult": (GAMESAVE, "0xf8"),
    "XGameSaveFilesGetRemainingQuota": (GAMESAVE, "0x100"),
}

SOURCE = r"""
#include <windows.h>
#include <cstddef>
#include <type_traits>
#include <XGameSave.h>
#include <XGameSaveFiles.h>
#include <XPersistentLocalStorage.h>
#include <XPackage.h>

using Handle = XPackageMountHandle;
using Async = XAsyncBlock;

static_assert(XPACKAGE_IDENTIFIER_MAX_LENGTH == 33);
static_assert(sizeof(XPackageInstallationProgress) == 32);
static_assert(offsetof(XPackageInstallationProgress, installedBytes) == 8);
static_assert(offsetof(XPackageInstallationProgress, launchBytes) == 16);
static_assert(offsetof(XPackageInstallationProgress, launchable) == 24);
static_assert(offsetof(XPackageInstallationProgress, completed) == 25);
static_assert(sizeof(XPersistentLocalStorageSpaceInfo) == 32);
static_assert(offsetof(XPersistentLocalStorageSpaceInfo, totalBytes) == 24);
static_assert(E_GS_PROVIDER_MISMATCH == static_cast<HRESULT>(0x8083000F));
static_assert(E_GS_PROVIDED_BUFFER_TOO_SMALL == static_cast<HRESULT>(0x80830007));
static_assert(HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER) == static_cast<HRESULT>(0x8007007A));

static_assert(std::is_same_v<decltype(&XPackageIsPackagedProcess), bool (*)() noexcept>);
static_assert(std::is_same_v<decltype(&XPackageGetCurrentProcessPackageIdentifier),
                             HRESULT (*)(size_t, char*) noexcept>);
static_assert(std::is_same_v<decltype(&XPackageGetMountPathSize), HRESULT (*)(Handle, size_t*) noexcept>);
static_assert(std::is_same_v<decltype(&XPackageGetMountPath), HRESULT (*)(Handle, size_t, char*) noexcept>);
static_assert(std::is_same_v<decltype(&XPackageCloseMountHandle), void (*)(Handle) noexcept>);
static_assert(std::is_same_v<decltype(&XPackageMount), HRESULT (*)(const char*, Handle*) noexcept>);
static_assert(std::is_same_v<decltype(&XPackageMountWithUiAsync),
                             HRESULT (*)(const char*, Async*) noexcept>);
static_assert(std::is_same_v<decltype(&XPackageMountWithUiResult),
                             HRESULT (*)(Async*, Handle*) noexcept>);
static_assert(std::is_same_v<decltype(&XPersistentLocalStorageMountForPackage),
                             HRESULT (*)(const char*, Handle*) noexcept>);
static_assert(std::is_same_v<decltype(&XGameSaveFilesGetFolderWithUiAsync),
                             HRESULT (*)(XUserHandle, const char*, Async*) noexcept>);
static_assert(std::is_same_v<decltype(&XGameSaveFilesGetFolderWithUiResult),
                             HRESULT (*)(Async*, size_t, char*) noexcept>);
static_assert(std::is_same_v<decltype(&XGameSaveFilesGetRemainingQuota),
                             HRESULT (*)(XUserHandle, const char*, int64_t*) noexcept>);
"""


def reference_root():
    value = os.environ.get("TUXBOX_CONSOLE_ROOT")
    return Path(value).expanduser() if value else None


def find(root, name, limit=4096):
    """The first file called `name` under `root`, at any depth."""
    direct = root / name
    if direct.is_file():
        return direct
    for found in root.rglob(name):
        if found.is_file():
            return found
    return None


def guid_symbol(guid):
    return "_GUID_" + guid.replace("-", "_")


def wrappers(archive):
    """Each public wrapper's body, from the archive's disassembly."""
    tool = shutil.which("llvm-objdump") or shutil.which("objdump")
    text = subprocess.run([tool, "-dr", str(archive)], check=True, capture_output=True, text=True).stdout
    body, current, out = [], None, {}
    for line in text.splitlines():
        match = re.match(r"^[0-9a-f]+ <(\w+)>:", line)
        if match:
            if current:
                out[current] = "\n".join(body)
            current, body = match.group(1), []
        elif current is not None:
            if line.startswith("Disassembly of section"):
                out[current] = "\n".join(body)
                current, body = None, []
            else:
                body.append(line)
    if current:
        out[current] = "\n".join(body)
    return out


class ReferenceAbiTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.root = reference_root()
        if cls.root is None:
            raise unittest.SkipTest("set TUXBOX_CONSOLE_ROOT to a local console reference")

    def test_headers_match_the_layouts_prototypes_and_error_code_the_runtime_models(self):
        header = find(self.root, "XPackage.h")
        if header is None:
            self.skipTest(f"no console headers under {self.root}")
        try:
            tools = build.Toolchain()
        except ValueError as error:
            self.skipTest(str(error))
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp) / "abi.cpp"
            source.write_text(SOURCE)
            # /I is spelled the same for cl and clang-cl, so this direct include
            # works whichever compiler the toolchain chose.
            result = subprocess.run([*tools.compiler, "/nologo", "/c", "/std:c++17", "/EHsc",
                                     *tools.includes, f"/I{header.parent}",
                                     f"/Fo{tmp}/abi.obj", str(source)],
                                    capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_archive_confirms_each_wrapper_interface_and_vtable_slot(self):
        archive = find(self.root, "xgameruntime.lib")
        if archive is None:
            self.skipTest(f"no console import archive under {self.root}")
        bodies = wrappers(archive)
        for wrapper, ((class_guid, interface), offset) in CALLS.items():
            body = bodies.get(wrapper)
            self.assertIsNotNone(body, f"{wrapper} is not in {archive.name}")
            self.assertIn(guid_symbol(class_guid), body, f"{wrapper} asks another class")
            self.assertIn(guid_symbol(interface), body, f"{wrapper} asks another interface")
            self.assertRegex(body, rf"movq?\s+{offset}\(%rax\),\s*%rax",
                             f"{wrapper} loads another vtable slot")


if __name__ == "__main__":
    unittest.main()
