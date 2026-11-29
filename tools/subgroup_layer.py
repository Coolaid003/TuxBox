"""Build and enable the subgroup log layer (tools/reference/subgroup-layer).

The layer writes one line per pipeline stage with its subgroup flags and any
required subgroup size, and one line per device with its subgroup limits. It
only reads, so it can sit under any run. See layer.c for the line format.
"""
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from project_tuxbox.console_cbv import prepend  # noqa: E402

REFERENCE = ROOT / "tools/reference/subgroup-layer"
LAYER = "VK_LAYER_TUXBOX_subgroup_log"


def build_layer(folder):
    folder.mkdir(parents=True, exist_ok=True)
    library = folder / "subgroup_log.so"
    source = REFERENCE / "layer.c"
    if not library.is_file() or library.stat().st_mtime < source.stat().st_mtime:
        subprocess.run([os.environ.get("CC", "cc"), "-std=c11", "-Wall", "-Wextra", "-Werror", "-O2", "-fPIC",
                        "-shared", "-pthread", str(source), "-o", str(library)], check=True)
    shutil.copyfile(REFERENCE / "layer.json", folder / "subgroup_log.json")
    return folder


def layer_env(base, layer, log):
    env = dict(base)
    path_key = "VK_LAYER_PATH" if env.get("VK_LAYER_PATH") else "VK_ADD_LAYER_PATH"
    prepend(env, path_key, str(layer), ":")
    prepend(env, "VK_INSTANCE_LAYERS", LAYER, ":")
    env["TUXBOX_SUBGROUP_LOG"] = str(log)
    # Inside pressure-vessel the layer is read and the log written.
    prepend(env, "PRESSURE_VESSEL_FILESYSTEMS_RO", str(layer), ":")
    prepend(env, "PRESSURE_VESSEL_FILESYSTEMS_RW", str(Path(log).parent), ":")
    return env


DEVICE = re.compile(r"^device subgroup=(\d+)\.\.(\d+) stages=0x([0-9a-f]+) control=([01]) full=([01])$")
STAGE = re.compile(r"^stage (\w+) 0x([0-9a-f]+) flags=0x([0-9a-f]+) required=(\d+|none) code=(\d+|-)$")


def parse(text):
    """The last device line and every stage line, as dictionaries."""
    device, stages = None, []
    for line in text.splitlines():
        if found := DEVICE.match(line):
            low, high, mask, control, full = found.groups()
            device = {"min": int(low), "max": int(high), "stages": int(mask, 16), "control": control == "1",
                      "full": full == "1"}
        elif found := STAGE.match(line):
            kind, stage, flags, required, code = found.groups()
            stages.append({"kind": kind, "stage": int(stage, 16), "flags": int(flags, 16),
                           "required": None if required == "none" else int(required),
                           "code": None if code == "-" else int(code)})
    return device, stages
