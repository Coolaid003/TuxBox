#!/usr/bin/env python3
"""Check pixel programs that branch on a count over the quad, with GPU readback.

The `counted` program takes the sum of a per-pixel value over its quad where
the quad has no helper pixel, and the pixel's own value otherwise. The full
draw covers the target, so every quad is complete and takes the quad arm. The
scissored draw starts and ends on odd pixels, so the quads along its edges have
two helper pixels and those at its corners three: they take the own-value arm.
Each read-back pixel is compared with that rule for its quad.

The `vestigial` program has the same guard around a quad sum of zero and must
write zero from both arms. `one-row`, whose guard differs within a quad, must
be refused by the translator.

The draws reuse the straight-pixel-quads guest, which reads the two programs
under its own shader names.
"""
import argparse
import hashlib
import json
from pathlib import Path
import struct
import subprocess
import sys
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from tools.frosty_gpu_guest import run_gpu_guest

SIDE = 16
GUARD = (17, 29, 43, 71)
# The guest's scissor rectangle, and its names for the two programs it draws.
LOW, HIGH = 3, 11
GUEST_NAMES = {"counted": "copy", "vestigial": "inplace"}


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def value(x, y):
    return 99 + x + 32 * y


def expected(variant, clipped):
    """Little-endian RGBA uints of one draw, by the per-quad rule."""
    def drawn(x, y):
        return not clipped or (LOW <= x < HIGH and LOW <= y < HIGH)

    pixels = []
    for y in range(SIDE):
        for x in range(SIDE):
            quad = [(x & ~1) + dx for dx in (0, 1)], [(y & ~1) + dy for dy in (0, 1)]
            members = [(qx, qy) for qy in quad[1] for qx in quad[0]]
            complete = all(drawn(qx, qy) for qx, qy in members)
            if not drawn(x, y):
                color = GUARD
            elif variant == "vestigial":
                color = (0, 0, 0, value(x, y))
            elif complete:
                color = (sum(value(qx, qy) for qx, qy in members), 0, 0, value(x, y))
            else:
                color = (value(x, y), 1, 0, value(x, y))
            pixels.append(struct.pack("<4I", *color))
    return b"".join(pixels)


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__)
    for name in ("emitter", "provider", "proton", "prefix", "compiler-dir", "dxc", "dxv", "work", "output"):
        ap.add_argument("--" + name, type=Path, required=True)
    ap.add_argument("--adapter", required=True)
    a = ap.parse_args(argv)
    if a.work.exists() or a.output.exists():
        ap.error("fresh work/output required")
    a.work.mkdir(parents=True)
    fingerprints = {name: sha(getattr(a, name)) for name in ("emitter", "provider", "dxc", "dxv")}
    rows, shaders = [], {}
    with TemporaryDirectory(dir=a.work) as tmp:
        trial = Path(tmp)
        negative = subprocess.run([a.emitter, "one-row"], capture_output=True, text=True, timeout=15)
        refused = negative.returncode == 1 and not negative.stdout and (
            "quad exchange behind a conditional branch s_cbranch_vccnz" in negative.stderr)
        sources = {"vertex": "float4 main(uint id:SV_VertexID):SV_Position { return float4(id==2?3:-1,id==1?3:-1,0.5,1); }"}
        for variant, guest_name in GUEST_NAMES.items():
            sources[guest_name] = subprocess.check_output([a.emitter, variant], text=True, timeout=15)
        for name, source in sources.items():
            hlsl = trial / (name + ".hlsl")
            hlsl.write_text(source)
            blob = trial / (name + ".cso")
            subprocess.run([a.dxc, "-T", "vs_6_0" if name == "vertex" else "ps_6_6", "-E", "main", "-O3", "-Fo", blob, hlsl],
                           check=True, timeout=30)
            subprocess.run([a.dxv, blob], check=True, timeout=30)
            shaders[name] = {"hlsl_sha256": sha(hlsl), "dxil_sha256": sha(blob)}
        exe, status, fields = run_gpu_guest(
            ROOT / "tools/reference/straight-pixel-quads/main.cpp", "quad-guard.exe",
            trial, a.work, a.proton, a.prefix, a.provider, a.compiler_dir,
            extra_env={"TUXBOX_NULL_PIPELINES": "0"})
        arms = {"quad": 0, "own": 0}
        for variant, guest_name in GUEST_NAMES.items():
            for clipped in (False, True):
                name = variant + ("_clipped" if clipped else "_full")
                want = expected(variant, clipped)
                path = trial / (guest_name + ("_clipped" if clipped else "_full") + ".bin")
                data = path.read_bytes() if path.is_file() else b""
                row = dict(case=name, matched=data == want, expected_sha256=hashlib.sha256(want).hexdigest(),
                           actual_sha256=hashlib.sha256(data).hexdigest(), actual_bytes=len(data))
                if variant == "counted":
                    for offset in range(0, len(want), 16):
                        color = struct.unpack_from("<4I", want, offset)
                        if color != GUARD:
                            arms["own" if color[1] else "quad"] += 1
                if len(data) == len(want) and data != want:
                    offset = next(i for i in range(0, len(want), 16) if data[i:i+16] != want[i:i+16])
                    row.update(first_mismatch_pixel=[offset // 16 % SIDE, offset // 16 // SIDE],
                               expected=list(struct.unpack_from("<4I", want, offset)),
                               actual=list(struct.unpack_from("<4I", data, offset)))
                rows.append(row)
        unchanged = fingerprints == {name: sha(getattr(a, name)) for name in fingerprints}
        report = dict(schema=1, scope="Synthetic pixel guards on a count over the quad; scissor edges give quads with two and "
                                      "three helper pixels, none with one",
                      passed=status == 0 and fields.get("adapter") == a.adapter.lower() and unchanged
                             and refused and arms["quad"] > 0 and arms["own"] > 0 and all(row["matched"] for row in rows),
                      adapter=fields.get("adapter"), guest_exit=status, cases=len(rows), pixels=SIDE*SIDE*len(rows),
                      quad_arm_pixels=arms["quad"], own_arm_pixels=arms["own"],
                      one_row_refused=refused, one_row_exit=negative.returncode, one_row_error=negative.stderr.strip(),
                      tools_unchanged=unchanged, tools_sha256=fingerprints, guest_sha256=sha(exe), shaders=shaders, rows=rows)
        if fields.get("error"):
            report["error"] = fields["error"]
        with a.output.open("x") as stream:
            json.dump(report, stream, indent=2)
            stream.write("\n")
    print(report["passed"], report["cases"], report["pixels"], "one_row_refused", refused,
          "quad", arms["quad"], "own", arms["own"], "failures", sum(not row["matched"] for row in rows), report.get("error", ""))
    return int(not report["passed"])


if __name__ == "__main__":
    raise SystemExit(main())
