#!/usr/bin/env python3
"""Check that Proton's vkd3d-proton takes a SPIR-V module through VKD3D_SHADER_OVERRIDE.

One synthetic compute program (`out[i] = i * 3 + 7` over 64 threads, no title
code) runs four times under Proton through umu-run, so pressure-vessel is in
the path:

1. with VKD3D_SHADER_DUMP_PATH, which writes the program's SPIR-V as
   `<vkd3d hash>.spv`;
2. with VKD3D_SHADER_OVERRIDE pointing at a copy of that module (Unix path);
3. the same with a sentinel module whose constant 7 is 1000007 (Unix path);
4. the sentinel again, through a Z:\\ path.

Each override run must log `Overriding shader hash <hash>`, and the words
read back must be the original ones for the copy and the sentinel ones for
the sentinel. Everything stays in the work folder (default build/vkd3d-override).
"""
import argparse
from pathlib import Path
import shutil
import struct
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
sys.path.insert(0, str(ROOT / "tools"))

from project_tuxbox.console_cbv import prepend  # noqa: E402
from project_tuxbox.vkd3d_hash import file_hash  # noqa: E402

GUEST = ROOT / "tools/reference/execute-shaders/guest.cpp"
THREADS, ADD, SENTINEL = 64, 7, 1000007
NAME = "override"
HEAD = """#define RS "DescriptorTable(UAV(u0))"
RWStructuredBuffer<uint> output : register(u0);
[RootSignature(RS)]
"""
# `lanes` writes i * 3 + 7. `wave32` asks for 32-lane waves and writes the lane
# count * 3 + 7, so a replaced module that loses the pin shows it in the words.
PROGRAMS = {
    "lanes": (HEAD + f"[numthreads({THREADS}, 1, 1)]\n"
              f"void main(uint id : SV_DispatchThreadID) {{ output[id] = id * 3 + {ADD}; }}\n", "cs_6_0"),
    "wave32": (HEAD + f"[WaveSize(32)]\n[numthreads({THREADS}, 1, 1)]\n"
               f"void main(uint id : SV_DispatchThreadID) {{ output[id] = WaveGetLaneCount() * 3 + {ADD}; }}\n",
               "cs_6_6"),
}
OP_TYPE_INT, OP_CONSTANT = 21, 43


def windows_path(path):
    return "Z:" + str(path).replace("/", "\\")


def override_env(base, *, dump=None, override=None, windows=False):
    env = dict(base)
    env["VKD3D_DEBUG"] = "info"
    # The override message comes from libs/vkd3d-shader, which has its own log level.
    env["VKD3D_SHADER_DEBUG"] = "info"
    # A cached pipeline would skip the conversion that writes or replaces the module.
    env["VKD3D_SHADER_CACHE_PATH"] = "0"
    for key in ("VKD3D_SHADER_DUMP_PATH", "VKD3D_SHADER_OVERRIDE"):
        env.pop(key, None)
    if dump:
        env["VKD3D_SHADER_DUMP_PATH"] = str(dump)
        # vkd3d-proton writes there, so the container must see it writable.
        prepend(env, "PRESSURE_VESSEL_FILESYSTEMS_RW", str(dump), ":")
    if override:
        env["VKD3D_SHADER_OVERRIDE"] = windows_path(override) if windows else str(override)
        prepend(env, "PRESSURE_VESSEL_FILESYSTEMS_RO", str(override), ":")
    return env


def replace_constant(spirv, old, new):
    """Change the one 32-bit integer OpConstant holding `old` to `new`."""
    if len(spirv) < 20 or len(spirv) % 4 or struct.unpack_from("<I", spirv)[0] != 0x07230203:
        raise ValueError("not a SPIR-V module")
    words = list(struct.unpack(f"<{len(spirv) // 4}I", spirv))
    ints, found, at = set(), [], 5
    while at < len(words):
        count, opcode = words[at] >> 16, words[at] & 0xFFFF
        if count == 0:
            raise ValueError("malformed SPIR-V instruction")
        if opcode == OP_TYPE_INT and words[at + 2] == 32:
            ints.add(words[at + 1])
        elif opcode == OP_CONSTANT and count == 4 and words[at + 1] in ints and words[at + 3] == old:
            found.append(at + 3)
        at += count
    if len(found) != 1:
        raise ValueError(f"expected one integer constant {old}, found {len(found)}")
    words[found[0]] = new
    return struct.pack(f"<{len(words)}I", *words)


def expected_words(count, add=ADD, lanes=None):
    return [(lanes if lanes else i) * 3 + add for i in range(count)]


def lanes_seen(words, add):
    """The lane counts the wave program wrote."""
    return {(word - add) // 3 for word in words or ()}


def overridden(log, hash_name):
    return f"Overriding shader hash {hash_name}" in log


def compile_program(work, dxc, program):
    text, profile = PROGRAMS[program]
    source = work / f"{NAME}.hlsl"
    source.write_text(text)
    output = work / f"{NAME}.cso"
    subprocess.run([str(dxc), "-T", profile, "-E", "main", "-Fo", str(output), str(source)], check=True,
                   stdout=subprocess.DEVNULL)
    return output


def build_guest(work):
    from build import Toolchain
    tools = Toolchain()
    obj = tools.compile(GUEST, work, "/W4", "/WX", f"/I{ROOT / 'runtime/d3d12'}")
    exe = work / "execute-shaders.exe"
    tools.link(exe, obj, "d3d12.lib", "dxgi.lib", "kernel32.lib")
    return exe


def stage_case(run, exe, cso):
    run.mkdir(parents=True)
    shutil.copyfile(exe, run / exe.name)
    shutil.copyfile(cso, run / cso.name)
    (run / "cases.txt").write_text(f"{NAME}\n")
    (run / f"{NAME}.bind").write_text(f"uav_struct - 0 1 {THREADS} 0 0 4\n")
    (run / f"{NAME}.grid").write_text("1 1 1\n")
    (run / f"{NAME}.r0.e0.seed").write_bytes(bytes(THREADS * 4))
    return run / exe.name


def read_words(run):
    data = (run / f"{NAME}.u0.e0.bin")
    if not data.is_file():
        return None
    raw = data.read_bytes()
    return list(struct.unpack(f"<{len(raw) // 4}I", raw))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--proton", type=Path, required=True, help="Proton installation to run under")
    parser.add_argument("--dxc", type=Path, required=True, help="DXC that writes signed DXIL")
    parser.add_argument("--work", type=Path, default=ROOT / "build/vkd3d-override")
    parser.add_argument("--timeout", type=int, default=300)
    parser.add_argument("--program", choices=sorted(PROGRAMS), default="lanes",
                        help="wave32 asks for 32-lane waves; its override runs report the lane count they got")
    parser.add_argument("--subgroup-log", action="store_true",
                        help="log each pipeline stage's subgroup settings (tools/reference/subgroup-layer)")
    args = parser.parse_args(argv)

    from project_tuxbox.host import Host
    import subgroup_layer
    work = args.work.resolve()
    if work.exists():
        shutil.rmtree(work)
    work.mkdir(parents=True)
    cso = compile_program(work, args.dxc, args.program)
    hash_name = file_hash(cso)
    exe = build_guest(work)
    layer = subgroup_layer.build_layer(work / "subgroup-layer") if args.subgroup_log else None
    host = Host("proton", args.proton, work / "prefix")
    base = dict(host.env)
    print(f"program {args.program} hash {hash_name}")
    wave = args.program == "wave32"

    def launch(label, env):
        run = work / label
        guest = stage_case(run, exe, cso)
        if layer:
            env = subgroup_layer.layer_env(env, layer, run / "subgroups.log")
        host.env = env
        try:
            result = host.run(guest, [], timeout=args.timeout, capture=True)
            log = result.stdout.decode(errors="replace") if isinstance(result.stdout, bytes) else result.stdout or ""
        except subprocess.TimeoutExpired:
            log = "timed out\n"
        (run / "launch.log").write_text(log)
        subgroups = run / "subgroups.log"
        if subgroups.is_file():
            device, stages = subgroup_layer.parse(subgroups.read_text())
            if device:
                print(f"{label}: device subgroup {device['min']}..{device['max']} required stages "
                      f"0x{device['stages']:x}, size control {device['control']}, full {device['full']}")
            for stage in stages:
                if stage["kind"] == "compute":
                    print(f"{label}: compute stage flags 0x{stage['flags']:x}, required size {stage['required']}, "
                          f"inline module {stage['code']} bytes")
        return run, log

    failures = []

    def check(label, condition, detail):
        print(f"{label}: {'ok' if condition else 'FAILED'} ({detail})")
        if not condition:
            failures.append(label)

    dump = work / "dump"
    dump.mkdir()
    run, log = launch("1-dump", override_env(base, dump=dump))
    build = next((line.split("build: ", 1)[1] for line in log.splitlines() if "vkd3d-proton - build: " in line), "?")
    print(f"vkd3d-proton build {build.strip()}")
    words = read_words(run)
    check("dump: original words", words == expected_words(THREADS, lanes=32 if wave else None),
          f"first {words[:4] if words else None}")
    dumped = dump / f"{hash_name}.spv"
    check("dump: module named by hash", dumped.is_file(),
          ", ".join(sorted(p.name for p in dump.iterdir())) or "nothing dumped")
    if not dumped.is_file():
        return 1

    same, sentinel = work / "spv-same", work / "spv-sentinel"
    same.mkdir()
    sentinel.mkdir()
    shutil.copyfile(dumped, same / dumped.name)
    (sentinel / dumped.name).write_bytes(replace_constant(dumped.read_bytes(), ADD, SENTINEL))

    for label, folder, windows, add in (("2-same-unix", same, False, ADD),
                                        ("3-sentinel-unix", sentinel, False, SENTINEL),
                                        ("4-sentinel-drive", sentinel, True, SENTINEL)):
        run, log = launch(label, override_env(base, override=folder, windows=windows))
        words = read_words(run)
        check(f"{label}: override logged", overridden(log, hash_name), "see " + str(run / "launch.log"))
        if wave:
            # Which wave size a replaced module gets is what this program measures, not a pass condition.
            seen = lanes_seen(words, add)
            check(f"{label}: one lane count", len(seen) == 1, f"lanes {sorted(seen)}")
        else:
            check(f"{label}: words", words == expected_words(THREADS, add), f"first {words[:4] if words else None}")

    print("all checks passed" if not failures else f"{len(failures)} checks failed")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
