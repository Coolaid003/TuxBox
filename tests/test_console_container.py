import io
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import unittest
from contextlib import redirect_stderr
from unittest.mock import patch

from tools.check_console_container import (FIXTURE, SOURCES, check_against_sources, code_problems,
                                          expected_text, field_differences, main, read_reference,
                                          read_report, recorded, stage_number)

STAGE_NAMES = {kind: stage for _, kind, stage in SOURCES.values()}


def host_path(wine):
    """The host path behind a guest-visible Z: path."""
    return Path(wine.removeprefix("Z:").replace("\\", "/"))


def answer():
    """The reference's answer for both recorded containers, as a run would report it."""
    return {name: {"shaders": 1, "shaders_list": [
        {"index": 0, "stage": stage, "kind": kind, "code_bytes": 256}]}
        for name, (_, kind, stage) in SOURCES.items()}


class FakeReference:
    """Stands in for the compiler and reader that TUXBOX_CONSOLE_ROOT would supply."""

    def __init__(self, work):
        self.work = work

    def run(self, executable, arguments, timeout, output):
        if executable.name == "dxc.exe":
            target = host_path(arguments[arguments.index("-Fo") + 1])
            target.write_bytes((FIXTURE / f"{target.stem}.dxbc").read_bytes())
            Path(output).write_text("compiled\n")
        else:
            directory = host_path(arguments[0])
            lines = ["abi stats_v1_bytes 16"]
            for label, source in zip(arguments[1::2], arguments[2::2]):
                code = (FIXTURE / f"{label}.0.code").read_bytes()
                (directory / f"{label}.0.code").write_bytes(code)
                kind, _ = stage_number(host_path(source).read_bytes())
                lines.append(f"container {label} shaders 1")
                lines.append(f"shader 0 stage {STAGE_NAMES[kind]} code_bytes {len(code)}")
            (self.work / "report.txt").write_text("\n".join(lines) + "\n")
        return subprocess.CompletedProcess([str(executable), *arguments], 0, b"")


class FakeToolchain:
    """Writes the files the real compiler and linker would produce."""

    def compile(self, source, directory, *extra):
        (directory / "guest.obj").write_bytes(b"")
        return "guest.obj"

    def link(self, output, *inputs):
        Path(output).write_bytes(b"")


class ConsoleContainerTests(unittest.TestCase):
    def test_skips_when_no_local_reference_is_named(self):
        message = io.StringIO()
        with patch.dict(os.environ, {}, clear=False), redirect_stderr(message):
            os.environ.pop("TUXBOX_CONSOLE_ROOT", None)
            self.assertEqual(main([]), 0)
        self.assertIn("set TUXBOX_CONSOLE_ROOT to a local console reference", message.getvalue())

    def test_a_reference_that_is_not_a_directory_is_an_error(self):
        with TemporaryDirectory() as folder:
            named = Path(folder) / "not-a-directory"
            named.write_bytes(b"")
            message = io.StringIO()
            with patch.dict(os.environ, {"TUXBOX_CONSOLE_ROOT": str(named)}), redirect_stderr(message):
                self.assertEqual(main([]), 1)
            self.assertIn(str(named), message.getvalue())

    def test_a_directory_without_a_reference_in_it_skips_with_what_is_missing(self):
        with TemporaryDirectory() as folder:
            message = io.StringIO()
            with patch.dict(os.environ, {"TUXBOX_CONSOLE_ROOT": folder}), redirect_stderr(message):
                self.assertEqual(main([]), 0)
            self.assertIn("TUXBOX_CONSOLE_ROOT has no interface header or compiler", message.getvalue())

    def test_a_failed_attempt_leaves_the_next_one_usable(self):
        with TemporaryDirectory() as folder:
            work = Path(folder)
            compiler = work / "compiler"
            compiler.mkdir()
            (compiler / "dxcompiler_xs.dll").write_bytes(b"")
            # What a first attempt on this working directory leaves behind.
            (work / "reader").mkdir()
            (work / "reader" / "leftover.dll").write_bytes(b"")
            (work / "report.txt").write_text("container stale shaders 9\n")
            abi, containers = read_reference(FakeReference(work), FakeToolchain(), compiler,
                                             work / "include", work)
            self.assertNotIn("stale", (work / "report.txt").read_text())
            self.assertNotIn("leftover.dll", [path.name for path in (work / "reader").iterdir()])
            self.assertEqual(abi, {"stats_v1_bytes": "16"})
            self.assertEqual(sorted(containers), sorted(SOURCES))
            for name in SOURCES:
                self.assertEqual(containers[name]["shaders_list"][0]["code_bytes"], 256, name)

    def test_expected_text_is_read_back_unchanged(self):
        abi = {"stats_v1_bytes": "16", "stats_classes": "1 2 3"}
        containers = answer()
        text = expected_text(abi, containers)
        recorded_abi, recorded_containers = recorded(text)
        self.assertEqual(recorded_abi, abi)
        # expected_text writes the containers in the fixture's order.
        self.assertEqual(list(recorded_containers), list(SOURCES))
        self.assertEqual(recorded_containers, containers)

    def test_report_lines_become_container_and_shader_entries(self):
        abi, containers = read_report("abi stats_v1_bytes 16\n"
                                      "container compute shaders 1\n"
                                      "shader 0 stage CS code_bytes 256\n")
        self.assertEqual(abi, {"stats_v1_bytes": "16"})
        self.assertEqual(containers["compute"]["shaders"], 1)
        self.assertEqual(containers["compute"]["shaders_list"],
                         [{"index": 0, "stage": "CS", "code_bytes": 256}])
        with self.assertRaisesRegex(RuntimeError, "stage name 80004005"):
            read_report("container compute shaders 1\n"
                        "error compute shader 0 stage name 80004005\n")

    def test_a_stage_name_that_contradicts_the_shader_model_fails(self):
        containers = answer()
        containers["compute"]["shaders_list"][0]["stage"] = "PS"
        with self.assertRaisesRegex(ValueError, "names stage 'PS', expected 'CS'"):
            check_against_sources(containers)

    def test_a_stage_number_that_contradicts_the_stage_name_fails(self):
        containers = answer()
        containers["compute"]["shaders_list"][0]["kind"] = 0
        with self.assertRaisesRegex(ValueError, "declares stage 0, expected 5"):
            check_against_sources(containers)

    def test_a_recorded_stage_or_kind_that_differs_is_reported(self):
        recorded_containers = answer()
        containers = answer()
        containers["compute"]["shaders_list"][0]["stage"] = "PS"
        containers["pixel"]["shaders_list"][0]["kind"] = 5
        differences = field_differences(containers, recorded_containers)
        self.assertEqual(differences, ["compute shader 0: stage CS recorded, PS read",
                                       "pixel shader 0: kind 0 recorded, 5 read"])

    def test_unpadded_or_empty_code_is_a_problem(self):
        entry = {"index": 0}
        self.assertEqual(code_problems("compute", entry, bytes(256)), [])
        self.assertEqual(code_problems("compute", entry, bytes(200)),
                         ["compute shader 0: 200 code bytes are not a multiple of 256"])
        self.assertEqual(code_problems("compute", entry, b""),
                         ["compute shader 0: the reference reported no code"])

    def test_fixture_holds_one_container_per_recorded_stage(self):
        abi, containers = recorded((FIXTURE / "expected.txt").read_text())
        self.assertIn("stats_v1_bytes", abi)
        self.assertEqual(sorted(containers), sorted(SOURCES))
        for name, (profile, kind, stage_name) in SOURCES.items():
            facts = containers[name]
            self.assertEqual(facts["shaders"], 1, name)
            self.assertEqual(len(facts["shaders_list"]), 1, name)
            shader = facts["shaders_list"][0]
            self.assertEqual((shader["stage"], shader["kind"]), (stage_name, kind), name)
            self.assertTrue(profile.endswith("_6_0"))
            container = (FIXTURE / f"{name}.dxbc").read_bytes()
            self.assertEqual(container[:4], b"DXBC", name)
            self.assertEqual(stage_number(container)[0], kind, name)
            code = (FIXTURE / f"{name}.{shader['index']}.code").read_bytes()
            self.assertEqual(len(code), shader["code_bytes"], name)
            self.assertEqual(len(code) % 256, 0, name)


if __name__ == "__main__":
    unittest.main()
