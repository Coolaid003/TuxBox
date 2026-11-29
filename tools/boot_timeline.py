#!/usr/bin/env python3
"""Boot milestones and where loading time went, from one ProjectScarlett game log.

  python tools/boot_timeline.py build/scarlett.log [--window 30] [--json]

Times are seconds since the first vkd3d log line (device creation), on the
QPC clock that vkd3d timestamps and TuxBox `qpc_us=` fields share. Launcher
time before the game starts is reported separately from its `[TuxBox ...]`
wall-clock lines.

With TUXBOX_WAIT_REPORT=1 the log also carries one `wait report` per second.
Each window then sums title-thread time per row: `pso_create` is time inside
pipeline creation calls, `shader_load` loading translations from disk, and
the rest are waits inside TuxBox. Rows are thread-seconds, so 5 threads busy
for a 30 s window give 150 s.
"""
import argparse
from datetime import datetime
import json
import re
import sys

MILESTONES = (
    ("first_frame", re.compile(r"PresentX presented first frame")),
    ("profile_selected", re.compile(r"save: enumerate containers")),
    ("first_3d_draw", re.compile(r"recorded Xbox DispatchMesh")),
    ("world_import_16", re.compile(r"root view wide import #16\b")),
    ("device_lost", re.compile(r"d3d12_device_mark_as_removed|VK_ERROR_DEVICE_LOST")),
)
VKD3D_TIME = re.compile(r"^(\d{4,8}\.\d{3}):")
QPC = re.compile(r"qpc_us=(\d+)")
WALL = re.compile(r"^\[TuxBox (\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d)")
HUD = re.compile(r"HUD shaders ready=(\d+) .*?building=(\d+) built=(\d+)")
WAIT = re.compile(r"wait report [\d.]+s title\[([^\]]*)\]")
ROW = re.compile(r"(\w+)=(\d+)x ([\d.]+)ms")
PSO_END = re.compile(r"profile PSO end attempt=\d+ start_us=(\d+) end_us=(\d+)")


def timeline(lines, window=30.0):
    start = None
    now = None
    launcher = {}
    found = {}
    hud = []
    waits = {}
    native = {}
    for number, line in enumerate(lines, 1):
        if wall := WALL.match(line):
            stamp = datetime.fromisoformat(wall.group(1))
            launcher.setdefault("launcher_start", stamp)
            if "Starting game" in line:
                launcher.setdefault("game_start", stamp)
        if match := VKD3D_TIME.match(line):
            now = float(match.group(1))
            if start is None:
                start = now
        if start is None:
            continue
        if qpc := QPC.search(line):
            now = max(now, int(qpc.group(1)) / 1e6)
        elapsed = now - start
        for name, pattern in MILESTONES:
            if name not in found and pattern.search(line):
                found[name] = {"seconds": round(elapsed, 1), "line": number}
        if match := HUD.search(line):
            hud.append((elapsed, int(match.group(1)), int(match.group(2)), int(match.group(3))))
        if match := WAIT.search(line):
            bucket = waits.setdefault(int(elapsed // window), {})
            for name, _calls, ms in ROW.findall(match.group(1)):
                bucket[name] = bucket.get(name, 0.0) + float(ms) / 1000
        if match := PSO_END.search(line):
            began, ended = (int(value) / 1e6 for value in match.groups())
            bucket = int((began - start) // window)
            native[bucket] = native.get(bucket, 0.0) + ended - began
    report = {"milestones": found, "window_seconds": window}
    if "launcher_start" in launcher and "game_start" in launcher:
        report["launcher_seconds"] = (launcher["game_start"] - launcher["launcher_start"]).total_seconds()
    report["windows"] = []
    last = max([*waits, *native, *(int(t // window) for t, *_ in hud)], default=-1)
    for index in range(last + 1):
        samples = [row for row in hud if index * window <= row[0] < (index + 1) * window]
        entry = {"start": index * window, "native_pso_seconds": round(native.get(index, 0.0), 1)}
        if samples:
            entry["shaders_ready"] = samples[-1][1]
            entry["pipelines_built"] = samples[-1][3]
            entry["max_building"] = max(row[2] for row in samples)
        if index in waits:
            entry["title_wait_seconds"] = {name: round(value, 1) for name, value in sorted(
                waits[index].items(), key=lambda item: -item[1])}
        report["windows"].append(entry)
    return report


def render(report):
    out = []
    if "launcher_seconds" in report:
        out.append(f"launcher before game start: {report['launcher_seconds']:.0f}s")
    for name, _ in MILESTONES:
        if name in report["milestones"]:
            item = report["milestones"][name]
            out.append(f"{name:18} {item['seconds']:8.1f}s  (line {item['line']})")
    out.append("")
    out.append(f"{'window':>8} {'ready':>7} {'built':>7} {'bld':>3} {'native':>7}  title thread-seconds")
    for entry in report["windows"]:
        waits = " ".join(f"{name}={value}" for name, value in entry.get("title_wait_seconds", {}).items())
        out.append(f"{entry['start']:7.0f}s {entry.get('shaders_ready', ''):>7} {entry.get('pipelines_built', ''):>7} "
                   f"{entry.get('max_building', ''):>3} {entry['native_pso_seconds']:6.1f}s  {waits}")
    return "\n".join(out)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("log")
    parser.add_argument("--window", type=float, default=30.0)
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args(argv)
    with open(args.log, encoding="utf-8", errors="replace") as stream:
        report = timeline(stream, args.window)
    print(json.dumps(report, indent=2) if args.json else render(report))
    return 0


if __name__ == "__main__":
    sys.exit(main())
