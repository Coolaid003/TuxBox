import json
from pathlib import Path
import sys
import tempfile
import unittest

try:
    from PIL import Image
except ImportError:
    Image = None

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import game_harness


MOCK_GAME_CODE = """
import json, os, sys, time
from pathlib import Path
from PIL import Image

log_path = Path(sys.argv[1])
frames_dir = Path(sys.argv[2])
mode = sys.argv[3]
script_path = Path(os.environ["TUXBOX_INPUT_SCRIPT"])
frames_dir.mkdir(parents=True, exist_ok=True)

def emit_log(line):
    with log_path.open("a", encoding="utf-8") as f:
        f.write(line + "\\n")
        f.flush()

def emit_frame(idx, rgb):
    p = frames_dir / f"frame-{idx:06d}.png"
    tmp = frames_dir / ".tmp-latest.png"
    img = Image.new("RGB", (64, 64), rgb)
    img.save(p)
    img.save(tmp)
    os.replace(tmp, frames_dir / "latest.png")

emit_log("TuxBox xgameruntime: serving XUserGamertag")
emit_frame(0, (20, 20, 40))
if mode == "fault":
    time.sleep(0.1)
    emit_log("warn:vkd3d-proton:d3d12_device_mark_as_removed: Device 0x123 is lost (VK_ERROR_DEVICE_LOST)")
    time.sleep(5.0)
    sys.exit(3)
if mode == "hang":
    time.sleep(10.0)
    sys.exit(0)

offset = 0
stage = 0
deadline = time.monotonic() + 5.0
while time.monotonic() < deadline:
    if script_path.is_file():
        data = script_path.read_text(encoding="utf-8")
        new_lines = data[offset:].splitlines()
        offset = len(data)
        for line in new_lines:
            if line.strip() == "tap a 120" and stage == 0:
                stage = 1
                emit_log("TuxBox xgameruntime: save: enumerate containers: 2")
                emit_frame(1, (200, 120, 30))
            elif line.strip() == "tap start 100" and stage == 1:
                stage = 2
                emit_log("TuxBox mock: entered gameplay")
                emit_frame(2, (30, 180, 90))
    if stage == 2:
        time.sleep(0.5)
        sys.exit(0)
    time.sleep(0.05)
sys.exit(1)
"""


class GameHarnessTests(unittest.TestCase):
    def test_validate_and_send_commands(self):
        with tempfile.TemporaryDirectory() as tmp:
            script = Path(tmp) / "input.txt"
            sent = game_harness.send_commands(script, [
                "# skip comment",
                "tap a 120",
                "hold lb+a 250",
                "stick left 0.5 -0.5 200",
                "trigger right 0.9 100",
                "key enter 100",
                "wait 250",
                "release",
            ])
            self.assertEqual(len(sent), 7)
            self.assertEqual(script.read_text(encoding="utf-8").splitlines(), sent)
            for bad in ("tap unknown 100", "stick middle 0 0 100", "key bogus 100", "noop"):
                with self.subTest(bad=bad), self.assertRaises(ValueError):
                    game_harness.validate_command(bad)

    @unittest.skipIf(Image is None, "optional Pillow")
    def test_inspect_frame_and_diff(self):
        with tempfile.TemporaryDirectory() as tmp:
            a = Path(tmp) / "a.png"
            b = Path(tmp) / "b.png"
            Image.new("RGB", (32, 32), (0, 0, 0)).save(a)
            Image.new("RGB", (32, 32), (100, 100, 100)).save(b)
            ia = game_harness.inspect_frame(a)
            ib = game_harness.inspect_frame(b, compare_path=a)
            self.assertEqual(ia["non_black_ratio"], 0.0)
            self.assertEqual(ib["non_black_ratio"], 1.0)
            self.assertGreater(ib["mean_abs_diff"], 99.0)

    @unittest.skipIf(Image is None, "optional Pillow")
    def test_scenario_happy_path_fault_and_stall(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            mock_py = root / "mock_game.py"
            mock_py.write_text(MOCK_GAME_CODE, encoding="utf-8")

            scenario = {
                "name": "mock_happy",
                "steps": [
                    {"op": "wait_log", "pattern": "serving XUserGamertag", "timeout": 5.0},
                    {"op": "wait_frame", "min_frames": 1, "non_black": True, "timeout": 5.0},
                    {"op": "repeat_until_log", "pattern": "save: enumerate containers", "command": "tap a 120", "interval": 0.1, "timeout": 5.0},
                    {"op": "repeat_until_frame_change", "command": "tap start 100", "interval": 0.1, "timeout": 5.0},
                    {"op": "wait_log", "pattern": "entered gameplay", "timeout": 5.0},
                    {"op": "assert_no_fault", "duration": 0.05},
                ],
            }

            report_json = root / "report.json"
            report = game_harness.run_scenario(
                cmd=[sys.executable, str(mock_py), str(root / "happy.log"), str(root / "frames_happy"), "happy"],
                scenario=scenario,
                input_file=root / "input_happy.txt",
                log_file=root / "happy.log",
                frames_dir=root / "frames_happy",
                timeout=10.0,
                report_path=report_json,
            )
            self.assertEqual(report["status"], "passed", report)
            self.assertTrue(report_json.is_file())
            loaded = json.loads(report_json.read_text(encoding="utf-8"))
            self.assertEqual(loaded["status"], "passed")

            fault_report = game_harness.run_scenario(
                cmd=[sys.executable, str(mock_py), str(root / "fault.log"), str(root / "frames_fault"), "fault"],
                scenario={"name": "mock_fault", "steps": [{"op": "wait_log", "pattern": "never_happens", "timeout": 5.0}]},
                input_file=root / "input_fault.txt",
                log_file=root / "fault.log",
                frames_dir=root / "frames_fault",
                timeout=10.0,
                fault_grace_seconds=0.1,
            )
            self.assertEqual(fault_report["status"], "failed")
            self.assertIn("VK_ERROR_DEVICE_LOST", fault_report["failure_reason"])

            hang_report = game_harness.run_scenario(
                cmd=[sys.executable, str(mock_py), str(root / "hang.log"), str(root / "frames_hang"), "hang"],
                scenario={"name": "mock_hang", "steps": [{"op": "wait_log", "pattern": "never_happens", "timeout": 5.0}]},
                input_file=root / "input_hang.txt",
                log_file=root / "hang.log",
                frames_dir=root / "frames_hang",
                timeout=5.0,
                stall_seconds=0.4,
            )
            self.assertEqual(hang_report["status"], "failed")
            self.assertIn("stalled", hang_report["failure_reason"])
