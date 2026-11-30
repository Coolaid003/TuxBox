import importlib.util
from pathlib import Path
import unittest

SPEC = importlib.util.spec_from_file_location("boot_timeline", Path(__file__).parents[1] / "tools/boot_timeline.py")
boot_timeline = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(boot_timeline)

D = 'warn:debugstr:OutputDebugStringA "TuxBox d3d12_xs: '


class BootTimelineTests(unittest.TestCase):
    def test_milestones_windows_and_title_waits(self):
        lines = [
            "[TuxBox 2026-11-28T15:05:32+00:00] Game log: x\n",
            "[TuxBox 2026-11-28T15:05:48+00:00] Starting game\n",
            "1000.000:0150:01b4:info:vkd3d-proton:vkd3d_instance_init: first\n",
            f"01b8:{D}PresentX presented first frame (3840x2160) qpc_us=1010000000\\n\"\n",
            f"01b8:{D}HUD shaders ready=5 waiting=0 unsupported=0 timed_out=0 building=3 built=9 failed=0 "
            "stand_ins=0 qpc_us=1012000000\\n\"\n",
            f"01b8:{D}wait report 1.00s title[pso_create=4x 3500.0ms max 900.0ms shader_load=2x 250.0ms max 200.0ms]"
            " tuxbox[present=1x 1.0ms max 1.0ms] qpc_us=1020000000\\n\"\n",
            f"01b8:{D}wait report 1.00s title[pso_create=1x 500.0ms max 500.0ms] tuxbox[] qpc_us=1040000000\\n\"\n",
            f"01b8:{D}profile PSO end attempt=1 start_us=1041000000 end_us=1041500000 qpc_us=1041500001\\n\"\n",
            f"01b4:{D}recorded Xbox DispatchMesh (92, 1, 1)\\n\"\n",
        ]
        report = boot_timeline.timeline(lines, window=30)
        self.assertEqual(report["launcher_seconds"], 16)
        self.assertEqual(report["milestones"]["first_frame"]["seconds"], 10.0)
        self.assertEqual(report["milestones"]["first_3d_draw"]["seconds"], 41.5)
        first, second = report["windows"]
        self.assertEqual((first["shaders_ready"], first["pipelines_built"], first["max_building"]), (5, 9, 3))
        self.assertEqual(first["title_wait_seconds"], {"pso_create": 3.5, "shader_load": 0.2})
        self.assertEqual(second["title_wait_seconds"], {"pso_create": 0.5})
        self.assertEqual(second["native_pso_seconds"], 0.5)
        self.assertIn("first_3d_draw", boot_timeline.render(report))


if __name__ == "__main__":
    unittest.main()
