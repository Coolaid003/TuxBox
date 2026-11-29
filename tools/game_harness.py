#!/usr/bin/env python3
"""Automated game test harness for driving Project TuxBox titles without manual input."""
from __future__ import annotations

import argparse
from collections import deque
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import tempfile
import time

try:
    from PIL import Image, ImageChops, ImageStat
except ImportError:  # pragma: no cover - optional fallback handled below
    Image = ImageChops = ImageStat = None

ROOT = Path(__file__).resolve().parents[1]

BUTTON_NAMES = frozenset({
    "start", "menu", "back", "view", "select",
    "a", "b", "x", "y",
    "up", "dpad_up", "down", "dpad_down", "left", "dpad_left", "right", "dpad_right",
    "lb", "l1", "left_shoulder", "rb", "r1", "right_shoulder",
    "ls", "l3", "left_thumb", "rs", "r3", "right_thumb",
})

VK_NAMES = frozenset({
    "backspace", "tab", "enter", "return", "esc", "escape",
    "space", "left", "up", "right", "down",
})

FAULT_PATTERN = re.compile(
    r"VK_ERROR_DEVICE_LOST|Device [0-9A-Fa-fx]+ is lost|NVRM: Xid|\bXid\s*\d+",
    re.IGNORECASE,
)
SUMMARY_PATTERN = re.compile(r"MangoHud performance summary:\s*(.+)$")


def _valid_button_spec(spec: str) -> bool:
    parts = [part.strip().lower() for part in spec.split("+")]
    return bool(parts) and all(part in BUTTON_NAMES for part in parts)


def _valid_vk(name: str) -> bool:
    lower = name.strip().lower()
    if lower in VK_NAMES:
        return True
    if len(lower) == 1 and (lower.isalpha() and lower.isascii() or lower.isdigit()):
        return True
    if lower.startswith("f") and lower[1:].isdigit() and 1 <= int(lower[1:]) <= 12:
        return True
    try:
        val = int(lower, 16) if lower.startswith("0x") else int(lower, 10)
    except ValueError:
        return False
    return 8 <= val <= 254


def _valid_nonneg_int(tok: str) -> bool:
    return tok.isdigit()


def _valid_float(tok: str) -> bool:
    try:
        float(tok)
        return True
    except ValueError:
        return False


def validate_command(line: str) -> str | None:
    """Validate one `TUXBOX_INPUT_SCRIPT` line using the exact `GameInput` grammar."""
    stripped = line.split("#", 1)[0].strip()
    if not stripped:
        return None
    tokens = stripped.split()
    op = tokens[0].lower()
    if op == "release" and len(tokens) == 1:
        return stripped
    if op == "wait" and len(tokens) == 2 and _valid_nonneg_int(tokens[1]):
        return stripped
    if op == "tap" and len(tokens) in (2, 3) and _valid_button_spec(tokens[1]):
        if len(tokens) == 2 or _valid_nonneg_int(tokens[2]):
            return stripped
    if op == "hold" and len(tokens) == 3 and _valid_button_spec(tokens[1]) and _valid_nonneg_int(tokens[2]):
        return stripped
    if op == "stick" and len(tokens) == 5 and tokens[1].lower() in {"left", "right"}:
        if _valid_float(tokens[2]) and _valid_float(tokens[3]) and _valid_nonneg_int(tokens[4]):
            return stripped
    if op == "trigger" and len(tokens) == 4 and tokens[1].lower() in {"left", "right"}:
        if _valid_float(tokens[2]) and _valid_nonneg_int(tokens[3]):
            return stripped
    if op == "key" and len(tokens) in (2, 3) and _valid_vk(tokens[1]):
        if len(tokens) == 2 or _valid_nonneg_int(tokens[2]):
            return stripped
    raise ValueError(f"invalid TUXBOX_INPUT_SCRIPT command: {stripped!r}")


def send_commands(input_file: Path, commands: list[str]) -> list[str]:
    """Validate and append one or more live input commands for `GameInput.dll`."""
    validated: list[str] = []
    for raw in commands:
        norm = validate_command(raw)
        if norm is not None:
            validated.append(norm)
    if not validated:
        return validated
    input_file.parent.mkdir(parents=True, exist_ok=True)
    with input_file.open("a", encoding="utf-8") as handle:
        for cmd in validated:
            handle.write(cmd + "\n")
        handle.flush()
        os.fsync(handle.fileno())
    return validated


def _load_rgb_image(path: Path):
    if Image is None:  # pragma: no cover
        raise RuntimeError("Pillow (PIL) is required to inspect PNG frame pixels")
    with Image.open(path) as img:
        return img.convert("RGB")


def _diff_rgb_images(img_a, img_b) -> float:
    if img_a.size != img_b.size:
        return 255.0
    diff = ImageChops.difference(img_a, img_b)
    means = ImageStat.Stat(diff).mean
    return round(sum(means) / max(1, len(means)), 4)


def _inspect_rgb_image(path: Path, rgb, compare_img=None, compare_path: Path | None = None) -> dict:
    width, height = rgb.size
    total_pixels = max(1, width * height)
    r_mean, g_mean, b_mean = ImageStat.Stat(rgb).mean
    mean_luma = 0.2126 * r_mean + 0.7152 * g_mean + 0.0722 * b_mean
    r_band, g_band, b_band = rgb.split()
    max_band = ImageChops.lighter(ImageChops.lighter(r_band, g_band), b_band)
    non_black = sum(max_band.histogram()[13:])
    result: dict[str, object] = {
        "path": str(path),
        "width": width,
        "height": height,
        "mean_luma": round(mean_luma, 3),
        "non_black_ratio": round(non_black / total_pixels, 6),
        "sha256": hashlib.sha256(rgb.tobytes()).hexdigest(),
    }
    if compare_img is not None:
        if compare_path is not None:
            result["compare_path"] = str(compare_path)
        result["mean_abs_diff"] = _diff_rgb_images(rgb, compare_img)
    return result


def inspect_frame(path: Path, compare_path: Path | None = None) -> dict:
    """Measure frame pixel hash, luminance, non-black fraction, and optional diff."""
    rgb = _load_rgb_image(path)
    compare_img = _load_rgb_image(compare_path) if compare_path is not None else None
    return _inspect_rgb_image(path, rgb, compare_img=compare_img, compare_path=compare_path)


class LogTailer:
    """Incrementally read complete newline-delimited lines from a growing log file."""

    def __init__(self, path: Path | None) -> None:
        self.path = path
        self.offset = 0
        self.partial = ""
        self.lines: list[str] = []
        self.faults: list[str] = []
        self.summary_path: Path | None = None
        self.first_fault_at: float | None = None

    def record_line(self, line: str, now: float) -> list[str]:
        clean = line.rstrip("\r\n")
        self.lines.append(clean)
        if FAULT_PATTERN.search(clean):
            self.faults.append(clean)
            if self.first_fault_at is None:
                self.first_fault_at = now
        matched = SUMMARY_PATTERN.search(clean)
        if matched:
            candidate = Path(matched.group(1).strip())
            if candidate.suffix == ".json":
                self.summary_path = candidate
        return [clean]

    def poll(self, now: float) -> list[str]:
        if self.path is None or not self.path.is_file():
            return []
        try:
            size = self.path.stat().st_size
            if size < self.offset:
                self.offset = 0
                self.partial = ""
            if size == self.offset:
                return []
            with self.path.open("r", encoding="utf-8", errors="replace") as handle:
                handle.seek(self.offset)
                chunk = handle.read()
                self.offset = handle.tell()
        except OSError:
            return []
        if not chunk:
            return []
        combined = self.partial + chunk
        parts = combined.splitlines(keepends=True)
        emitted: list[str] = []
        self.partial = ""
        for part in parts:
            if part.endswith("\n"):
                emitted.extend(self.record_line(part, now))
            else:
                self.partial = part
        return emitted


def _frame_list(frames_dir: Path | None) -> list[Path]:
    if frames_dir is None or not frames_dir.is_dir():
        return []
    numbered = sorted(p for p in frames_dir.glob("frame-*.png") if p.is_file())
    if numbered:
        return numbered
    latest = frames_dir / "latest.png"
    return [latest] if latest.is_file() else []


def _latest_frame(frames_dir: Path | None) -> Path | None:
    if frames_dir is None or not frames_dir.is_dir():
        return None
    latest = frames_dir / "latest.png"
    if latest.is_file():
        return latest
    frames = _frame_list(frames_dir)
    return frames[-1] if frames else None


def _safe_snapshot_frame(path: Path, compare_img=None, compare_path: Path | None = None):
    try:
        rgb = _load_rgb_image(path)
        info = _inspect_rgb_image(path, rgb, compare_img=compare_img, compare_path=compare_path)
        return info, rgb
    except Exception:
        return None, None


def _safe_inspect_frame(path: Path, compare_path: Path | None = None) -> dict | None:
    try:
        return inspect_frame(path, compare_path=compare_path)
    except Exception:
        return None


def terminate_process_group(proc: subprocess.Popen, grace: float = 5.0) -> None:
    """Terminate the child process group cleanly, escalating to SIGKILL if needed."""
    if proc.poll() is not None:
        return
    try:
        os.killpg(proc.pid, signal.SIGTERM)
    except ProcessLookupError:
        return
    deadline = time.monotonic() + grace
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            return
        time.sleep(0.05)
    try:
        os.killpg(proc.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    try:
        proc.wait(timeout=2.0)
    except subprocess.TimeoutExpired:
        pass


def run_scenario(
    *,
    cmd: list[str],
    scenario: dict,
    input_file: Path,
    log_file: Path | None = None,
    frames_dir: Path | None = None,
    timeout: float = 900.0,
    stall_seconds: float = 0.0,
    abort_on_fault: bool = True,
    fault_grace_seconds: float = 10.0,
    report_path: Path | None = None,
) -> dict:
    """Launch a game/harness command, execute scenario steps, and return a report."""
    import threading

    input_file.parent.mkdir(parents=True, exist_ok=True)
    input_file.write_text("", encoding="utf-8")
    if frames_dir is not None:
        frames_dir.mkdir(parents=True, exist_ok=True)

    env = os.environ.copy()
    env["TUXBOX_INPUT_SCRIPT"] = str(input_file)

    start_wall = time.monotonic()
    proc = subprocess.Popen(
        cmd,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        encoding="utf-8",
        errors="replace",
        start_new_session=True,
        bufsize=1,
    )

    stdout_queue: deque[str] = deque()
    stdout_lock = threading.Lock()

    def _drain_stdout() -> None:
        assert proc.stdout is not None
        for line in proc.stdout:
            with stdout_lock:
                stdout_queue.append(line)

    reader = threading.Thread(target=_drain_stdout, daemon=True)
    reader.start()

    tailer = LogTailer(log_file)
    step_results: list[dict] = []
    status = "passed"
    failure_reason: str | None = None
    last_activity = start_wall
    last_line_count = 0
    last_frame_count = 0

    def pump_events(now: float) -> None:
        nonlocal last_activity, last_line_count, last_frame_count
        with stdout_lock:
            while stdout_queue:
                line = stdout_queue.popleft()
                if log_file is None:
                    tailer.record_line(line, now)
                else:
                    matched = SUMMARY_PATTERN.search(line)
                    if matched:
                        candidate = Path(matched.group(1).strip())
                        if candidate.suffix == ".json":
                            tailer.summary_path = candidate
        tailer.poll(now)
        frames_now = len(_frame_list(frames_dir))
        if len(tailer.lines) > last_line_count or frames_now > last_frame_count:
            last_activity = now
            last_line_count = len(tailer.lines)
            last_frame_count = frames_now

    def check_abort(now: float, step_deadline: float | None) -> str | None:
        if abort_on_fault and tailer.first_fault_at is not None:
            if now - tailer.first_fault_at >= fault_grace_seconds:
                return f"fault observed: {tailer.faults[0]}"
        if now - start_wall >= timeout:
            return f"global timeout exceeded ({timeout:.1f}s)"
        if stall_seconds > 0 and now - last_activity >= stall_seconds:
            return f"output stalled for {stall_seconds:.1f}s"
        if step_deadline is not None and now >= step_deadline:
            return "step timeout"
        return None

    cursor = 0
    for idx, step in enumerate(scenario.get("steps", [])):
        op = step["op"]
        t0 = time.monotonic()
        step_timeout = float(step.get("timeout", 60.0))
        deadline = t0 + step_timeout
        optional = bool(step.get("optional", False))
        step_status = "passed"
        detail: dict[str, object] = {}

        if op == "input":
            commands = list(step.get("commands", []))
            if "command" in step:
                commands.append(step["command"])
            sent = send_commands(input_file, commands)
            detail["commands"] = sent
        elif op == "sleep":
            target = t0 + float(step.get("seconds", 0.5))
            while time.monotonic() < target:
                now = time.monotonic()
                pump_events(now)
                err = check_abort(now, None)
                if err is not None:
                    step_status = "failed"
                    failure_reason = err
                    break
                if proc.poll() is not None:
                    break
                time.sleep(0.05)
        elif op == "wait_log":
            regex = re.compile(step["pattern"])
            while True:
                now = time.monotonic()
                pump_events(now)
                hit_index = None
                for i in range(cursor, len(tailer.lines)):
                    if regex.search(tailer.lines[i]):
                        hit_index = i
                        detail["matched_line"] = tailer.lines[i]
                        cursor = i + 1
                        break
                if hit_index is not None:
                    break
                err = check_abort(now, deadline)
                if err is not None:
                    if optional and err == "step timeout":
                        step_status = "skipped"
                        detail["reason"] = err
                        break
                    step_status = "failed"
                    failure_reason = f"wait_log {step['pattern']!r}: {err}"
                    break
                if proc.poll() is not None:
                    pump_events(time.monotonic())
                    for i in range(cursor, len(tailer.lines)):
                        if regex.search(tailer.lines[i]):
                            hit_index = i
                            detail["matched_line"] = tailer.lines[i]
                            cursor = i + 1
                            break
                    if hit_index is None:
                        step_status = "failed"
                        failure_reason = f"process exited ({proc.returncode}) before wait_log {step['pattern']!r}"
                    break
                time.sleep(0.05)
        elif op == "repeat_until_log":
            regex = re.compile(step["pattern"])
            command = str(step["command"])
            interval = float(step.get("interval", 1.0))
            max_attempts = int(step.get("max_attempts", 60))
            attempts = 0
            next_send = t0
            while True:
                now = time.monotonic()
                pump_events(now)
                matched = False
                for i in range(cursor, len(tailer.lines)):
                    if regex.search(tailer.lines[i]):
                        matched = True
                        detail["matched_line"] = tailer.lines[i]
                        cursor = i + 1
                        break
                if matched:
                    detail["attempts"] = attempts
                    break
                if attempts < max_attempts and now >= next_send:
                    send_commands(input_file, [command])
                    attempts += 1
                    next_send = now + interval
                err = check_abort(now, deadline)
                if err is not None:
                    step_status = "failed"
                    failure_reason = f"repeat_until_log {step['pattern']!r}: {err}"
                    detail["attempts"] = attempts
                    break
                if proc.poll() is not None:
                    step_status = "failed"
                    failure_reason = f"process exited ({proc.returncode}) before {step['pattern']!r}"
                    detail["attempts"] = attempts
                    break
                time.sleep(0.05)
        elif op == "wait_frame":
            min_frames = int(step.get("min_frames", 1))
            require_non_black = bool(step.get("non_black", False))
            while True:
                now = time.monotonic()
                pump_events(now)
                frames = _frame_list(frames_dir)
                if len(frames) >= min_frames:
                    latest = _latest_frame(frames_dir)
                    info = _safe_inspect_frame(latest) if latest is not None else None
                    if info is not None and (not require_non_black or info["non_black_ratio"] > 0.01):
                        detail["frame_count"] = len(frames)
                        detail["frame"] = info
                        break
                err = check_abort(now, deadline)
                if err is not None:
                    step_status = "failed"
                    failure_reason = f"wait_frame: {err}"
                    break
                if proc.poll() is not None:
                    pump_events(time.monotonic())
                    frames = _frame_list(frames_dir)
                    if len(frames) >= min_frames:
                        latest = _latest_frame(frames_dir)
                        info = _safe_inspect_frame(latest) if latest is not None else None
                        if info is not None and (not require_non_black or info["non_black_ratio"] > 0.01):
                            detail["frame_count"] = len(frames)
                            detail["frame"] = info
                            break
                    step_status = "failed"
                    failure_reason = f"process exited ({proc.returncode}) before wait_frame"
                    break
                time.sleep(0.05)
        elif op in {"wait_frame_change", "repeat_until_frame_change"}:
            min_diff = float(step.get("min_diff", 0.5))
            base_path = _latest_frame(frames_dir)
            base_info, base_img = _safe_snapshot_frame(base_path) if base_path is not None else (None, None)
            command = str(step.get("command", ""))
            interval = float(step.get("interval", 1.0))
            max_attempts = int(step.get("max_attempts", 60))
            attempts = 0
            next_send = t0

            def _changed_frame():
                nonlocal base_info, base_img, base_path
                cur_path = _latest_frame(frames_dir)
                cur_info, cur_img = _safe_snapshot_frame(cur_path) if cur_path is not None else (None, None)
                if cur_info is None or cur_img is None:
                    return None
                if base_info is None or base_img is None:
                    base_info, base_img, base_path = cur_info, cur_img, cur_path
                    return None
                if cur_info["sha256"] != base_info["sha256"]:
                    diff_info = _inspect_rgb_image(cur_path, cur_img, compare_img=base_img, compare_path=base_path)
                    if float(diff_info.get("mean_abs_diff", 255.0)) >= min_diff:
                        return diff_info
                return None

            while True:
                now = time.monotonic()
                pump_events(now)
                if (diff_info := _changed_frame()) is not None:
                    detail["attempts"] = attempts
                    detail["frame"] = diff_info
                    break
                if op == "repeat_until_frame_change" and attempts < max_attempts and now >= next_send:
                    send_commands(input_file, [command])
                    attempts += 1
                    next_send = now + interval
                err = check_abort(now, deadline)
                if err is not None:
                    step_status = "failed"
                    failure_reason = f"{op}: {err}"
                    detail["attempts"] = attempts
                    break
                if proc.poll() is not None:
                    pump_events(time.monotonic())
                    if (diff_info := _changed_frame()) is not None:
                        detail["attempts"] = attempts
                        detail["frame"] = diff_info
                        break
                    step_status = "failed"
                    failure_reason = f"process exited ({proc.returncode}) during {op}"
                    detail["attempts"] = attempts
                    break
                time.sleep(0.05)
        elif op == "wait_frame_stable":
            duration = float(step.get("duration", 2.0))
            stable_since: float | None = None
            last_sha: str | None = None
            while True:
                now = time.monotonic()
                pump_events(now)
                cur_path = _latest_frame(frames_dir)
                cur_info = _safe_inspect_frame(cur_path) if cur_path is not None else None
                if cur_info is not None:
                    if cur_info["sha256"] != last_sha:
                        last_sha = str(cur_info["sha256"])
                        stable_since = now
                    elif stable_since is not None and now - stable_since >= duration:
                        detail["frame"] = cur_info
                        break
                err = check_abort(now, deadline)
                if err is not None:
                    step_status = "failed"
                    failure_reason = f"wait_frame_stable: {err}"
                    break
                time.sleep(0.05)
        elif op == "assert_no_fault":
            hold_until = t0 + float(step.get("duration", 0.0))
            while True:
                now = time.monotonic()
                pump_events(now)
                if tailer.faults:
                    step_status = "failed"
                    failure_reason = f"assert_no_fault: {tailer.faults[0]}"
                    break
                if now >= hold_until:
                    break
                if proc.poll() is not None:
                    break
                time.sleep(0.05)
        else:
            step_status = "failed"
            failure_reason = f"unknown scenario op {op!r}"

        step_results.append({
            "step_index": idx,
            "op": op,
            "status": step_status,
            "elapsed_s": round(time.monotonic() - t0, 3),
            "detail": detail,
        })
        if step_status == "failed":
            status = "failed"
            break

    wait_before_kill = bool(scenario.get("wait_for_exit", False)) and status == "passed"
    if wait_before_kill:
        while proc.poll() is None:
            now = time.monotonic()
            pump_events(now)
            if now - start_wall >= timeout:
                status = "failed"
                failure_reason = f"exit timeout exceeded ({timeout:.1f}s)"
                break
            time.sleep(0.05)

    terminate_process_group(proc)
    reader.join(timeout=1.0)
    if proc.stdout is not None:
        proc.stdout.close()
    pump_events(time.monotonic())

    if abort_on_fault and tailer.faults and status == "passed":
        status = "failed"
        failure_reason = f"fault observed: {tailer.faults[0]}"

    mangohud_summary = None
    if tailer.summary_path is not None and tailer.summary_path.is_file():
        try:
            mangohud_summary = json.loads(tailer.summary_path.read_text(encoding="utf-8"))
        except Exception:
            mangohud_summary = None

    diagnosis = None
    diag_tool = ROOT / "tools/diagnose_scarlett_run.py"
    if log_file is not None and log_file.is_file() and diag_tool.is_file():
        try:
            with tempfile.NamedTemporaryFile(suffix=".json") as tmp:
                subprocess.run(
                    [sys.executable, str(diag_tool), "--json", tmp.name, str(log_file)],
                    check=False,
                    capture_output=True,
                    timeout=30,
                )
                diagnosis = json.loads(Path(tmp.name).read_text(encoding="utf-8"))
        except Exception:
            diagnosis = None

    report = {
        "scenario": scenario.get("name", "unnamed"),
        "status": status,
        "failure_reason": failure_reason,
        "exit_code": proc.returncode,
        "elapsed_s": round(time.monotonic() - start_wall, 3),
        "input_file": str(input_file),
        "log_file": str(log_file) if log_file is not None else None,
        "frames_dir": str(frames_dir) if frames_dir is not None else None,
        "frame_count": len(_frame_list(frames_dir)),
        "faults": tailer.faults,
        "steps": step_results,
        "mangohud": mangohud_summary,
        "diagnosis": diagnosis,
    }
    if report_path is not None:
        report_path.parent.mkdir(parents=True, exist_ok=True)
        report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    return report


def _build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="subcommand", required=True)

    p_send = sub.add_parser("send", help="Append live commands to a TUXBOX_INPUT_SCRIPT file")
    p_send.add_argument("input_file", type=Path)
    p_send.add_argument("commands", nargs="+", help='Script command strings, e.g. "tap a 120"')

    p_inspect = sub.add_parser("inspect-frame", help="Compute metrics and optional diff for a PNG frame")
    p_inspect.add_argument("frame", type=Path)
    p_inspect.add_argument("--compare", type=Path, help="Optional baseline PNG to diff against")

    p_run = sub.add_parser("run", help="Launch game or command and drive a JSON test scenario")
    launch = p_run.add_mutually_exclusive_group(required=True)
    launch.add_argument("--launch-script", type=Path, help="Bash launcher script (e.g. launch.sh)")
    launch.add_argument("--cmd", nargs="+", help="Explicit command argv to run instead of --launch-script")
    p_run.add_argument("--scenario", type=Path, required=True, help="JSON scenario file")
    p_run.add_argument("--input-file", type=Path, required=True, help="Path passed via TUXBOX_INPUT_SCRIPT")
    p_run.add_argument("--log-file", type=Path, help="Game log file to tail")
    p_run.add_argument("--frames-dir", type=Path, help="Captured PNG frames directory")
    p_run.add_argument("--timeout", type=float, default=900.0)
    p_run.add_argument("--stall-seconds", type=float, default=0.0)
    p_run.add_argument("--abort-on-fault", action=argparse.BooleanOptionalAction, default=True)
    p_run.add_argument("--fault-grace-seconds", type=float, default=10.0)
    p_run.add_argument("--report", type=Path, help="Write JSON report to this path")
    return parser


def main(argv: list[str] | None = None) -> int:
    args = _build_parser().parse_args(argv)
    if args.subcommand == "send":
        sent = send_commands(args.input_file, args.commands)
        print(json.dumps({"sent": sent, "input_file": str(args.input_file)}))
        return 0
    if args.subcommand == "inspect-frame":
        print(json.dumps(inspect_frame(args.frame, compare_path=args.compare), indent=2))
        return 0
    scenario = json.loads(args.scenario.read_text(encoding="utf-8"))
    cmd = ["bash", str(args.launch_script)] if args.launch_script is not None else list(args.cmd)
    report = run_scenario(
        cmd=cmd,
        scenario=scenario,
        input_file=args.input_file,
        log_file=args.log_file,
        frames_dir=args.frames_dir,
        timeout=args.timeout,
        stall_seconds=args.stall_seconds,
        abort_on_fault=args.abort_on_fault,
        fault_grace_seconds=args.fault_grace_seconds,
        report_path=args.report,
    )
    print(json.dumps({
        "scenario": report["scenario"],
        "status": report["status"],
        "elapsed_s": report["elapsed_s"],
        "frame_count": report["frame_count"],
        "failure_reason": report["failure_reason"],
    }))
    return 0 if report["status"] == "passed" else 1


if __name__ == "__main__":
    sys.exit(main())
