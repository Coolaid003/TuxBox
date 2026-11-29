import io
import os
import unittest
from contextlib import redirect_stderr
from unittest.mock import patch

from tools.check_console_container import FIXTURE, SOURCES, expected_text, main, read_report, recorded, stage_number


class ConsoleContainerTests(unittest.TestCase):
    def test_skips_when_no_local_reference_is_named(self):
        message = io.StringIO()
        with patch.dict(os.environ, {"XGDK_ROOT": ""}), redirect_stderr(message):
            self.assertEqual(main([]), 0)
        self.assertIn("set XGDK_ROOT to a local console reference", message.getvalue())

    def test_expected_text_is_read_back_unchanged(self):
        abi = {"stats_v1_bytes": "16", "stats_classes": "1 2 3"}
        containers = {name: {"shaders": 1, "shaders_list": [
            {"index": 0, "stage": stage, "kind": kind, "code_bytes": 256}]}
            for name, (_, kind, stage) in SOURCES.items()}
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
        with self.assertRaisesRegex(RuntimeError, "load 80004005"):
            read_report("container compute shaders 1\nerror compute load 80004005\n")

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
