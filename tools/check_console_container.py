#!/usr/bin/env python3
"""Compare this project's console container reader with a local console reference.

The installation named by TUXBOX_CONSOLE_ROOT supplies a compiler and the header that
declares the console container interfaces. This tool builds the shaders in
fixtures/console-container with that compiler, reads each container through the
declared interfaces, and compares the shader count, stage name and hardware code
with the values recorded beside the containers. Without TUXBOX_CONSOLE_ROOT it reports
that it skipped, so no reference is needed to build or test this project; a
TUXBOX_CONSOLE_ROOT that is not a directory is an error, not a skip.

The interfaces used, as the installed header declares them:

* the container object, DxcCreateInstance(CLSID_DxcXboxContainer), with
  Load(blob, pdb), GetNumShaders(&count) and GetShader(index, riid, &out);
* IDxcXboxHwShader, with GetStageName(&utf8), GetCode(&blob) and
  GetShaderStats(class, flag, &blob).

Only the documented DirectX container layout is read on this side: a DXBC
header, its part directory, and the first word of the DXIL part, whose high half
is the stage number. That number is ours, not the reference's, so it is checked
against the stage name the reference gives the same program. The hardware
shader's code is compared with the container's own program by the runtime/dxbc
tests, which read the same fixture on every run.

Regenerate the fixture after a reference update:

    python tools/check_console_container.py --update
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import struct
import sys
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from build import Toolchain
from project_tuxbox.host import Host
from project_tuxbox.inspect import digest

FIXTURE = ROOT / "fixtures/console-container"

# One shader per name in fixtures/console-container/<name>.hlsl, with the shader
# model its entry point is compiled for, the stage number the container then
# declares, and the name the reference gives that stage.
SOURCES = {
    "compute": ("cs_6_0", 5, "CS"),
    "pixel": ("ps_6_0", 0, "PS"),
}

# A hardware shader's code is padded with whole 256-byte blocks.
CODE_PADDING_BYTES = 256


def reference():
    """The installation named by TUXBOX_CONSOLE_ROOT, or None and why there is none to use."""
    root = os.environ.get("TUXBOX_CONSOLE_ROOT")
    if not root:
        return None, None
    path = Path(root).expanduser()
    if not path.is_dir():
        return None, f"TUXBOX_CONSOLE_ROOT is not a directory: {root}"
    return path, None


def installed(path):
    """Where the interface header and a usable compiler live, or None for each."""
    header = next(iter(sorted(path.rglob("dxcapi_xs.h"))), None)
    # More than one copy can be installed; the first that can compile and run wins.
    compilers = sorted({dll.parent for dll in path.rglob("dxcompiler_xs.dll")
                        if (dll.parent / "dxc.exe").is_file()},
                       key=lambda directory: (len(directory.parts), str(directory)))
    return (header.parent if header else None), compilers


def wine_path(path):
    """A guest-visible path for a host file: Wine maps the root as the Z: drive."""
    return "Z:" + str(Path(path).resolve()).replace("/", "\\")


def stage_number(container):
    """The stage number and DXIL payload a container's first DXIL part declares."""
    count, = struct.unpack_from("<I", container, 28)
    for index in range(count):
        start, = struct.unpack_from("<I", container, 32 + 4 * index)
        if container[start:start + 4] == b"DXIL":
            size, = struct.unpack_from("<I", container, start + 4)
            payload = container[start + 8:start + 8 + size]
            version, = struct.unpack_from("<I", payload, 0)
            return version >> 16, payload
    raise ValueError("container has no DXIL part")

def read_report(text):
    """The abi lines and one entry per container and shader the guest printed."""
    abi, containers, current = {}, {}, None
    for line in text.splitlines():
        fields = line.split()
        if not fields:
            continue
        if fields[0] == "error":
            raise RuntimeError(line)
        if fields[0] == "abi":
            abi[fields[1]] = " ".join(fields[2:])
        elif fields[0] == "container":
            current = containers[fields[1]] = {"shaders": int(fields[3]), "shaders_list": []}
        elif fields[0] == "shader":
            if current is None:
                raise RuntimeError(f"shader line before a container line: {line}")
            current["shaders_list"].append({"index": int(fields[1]), "stage": fields[3],
                                            "code_bytes": int(fields[5])})
    return abi, containers


def expected_text(abi, containers):
    """The recorded reference answer, in the order the fixture names its shaders."""
    lines = ["# The console reference's answer for the containers beside this file.",
             "# Regenerate with python tools/check_console_container.py --update"]
    for key in sorted(abi):
        lines.append(f"abi {key} {abi[key]}")
    for name in SOURCES:
        facts = containers[name]
        lines.append(f"container {name} shaders {facts['shaders']}")
        for entry in facts["shaders_list"]:
            lines.append(f"shader {entry['index']} stage {entry['stage']} kind {entry['kind']} "
                         f"code_bytes {entry['code_bytes']}")
    return "\n".join(lines) + "\n"


def recorded(text):
    """The abi entries and container blocks of a recorded expected.txt."""
    abi, containers, current = {}, {}, None
    for line in text.splitlines():
        fields = line.split()
        if not fields or fields[0].startswith("#"):
            continue
        if fields[0] == "abi":
            abi[fields[1]] = " ".join(fields[2:])
        elif fields[0] == "container":
            current = containers[fields[1]] = {"shaders": int(fields[3]), "shaders_list": []}
        elif fields[0] == "shader":
            current["shaders_list"].append({"index": int(fields[1]), "stage": fields[3],
                                            "kind": int(fields[5]), "code_bytes": int(fields[7])})
    return abi, containers


def read_reference(host, tools, compiler, header, work):
    """Compile the fixture shaders and read them back through the interfaces."""
    # Nothing from an earlier attempt may stand in for this one's answers.
    stale = [*(work / f"{name}.dxbc" for name in SOURCES), *work.glob("*.code"), work / "report.txt"]
    for path in stale:
        path.unlink(missing_ok=True)
    for name, (profile, _, _) in SOURCES.items():
        target = work / f"{name}.dxbc"
        log = work / f"{name}.log"
        run = host.run(compiler / "dxc.exe",
                       ["-T", profile, "-E", "main", "-rootsig-define", "RS",
                        "-Fo", wine_path(target), wine_path(FIXTURE / f"{name}.hlsl")],
                       timeout=300, output=log)
        if run.returncode or not target.is_file():
            raise RuntimeError(f"could not compile {name}.hlsl ({run.returncode}):\n"
                               f"{log.read_text(errors='replace')[-2000:]}")
    # The reader runs beside the compiler's DLLs, which it loads by name. Another
    # attempt may have left this directory behind, so start it empty.
    stage = work / "reader"
    shutil.rmtree(stage, ignore_errors=True)
    stage.mkdir()
    for name in ("dxcompiler_xs.dll", "newbe_xs.dll"):
        if (compiler / name).is_file():
            shutil.copyfile(compiler / name, stage / name)
    obj = tools.compile(ROOT / "tools/reference/console-container/guest.cpp", stage,
                        "/W4", "/WX", f"/I{header}")
    exe = stage / "container-read.exe"
    tools.link(exe, obj, "kernel32.lib")
    arguments = [wine_path(work)]
    for name in SOURCES:
        arguments += [name, wine_path(work / f"{name}.dxbc")]
    log = work / "reader.log"
    run = host.run(exe, arguments, timeout=180, output=log)
    # The guest writes its own report, because a distribution's launcher does not
    # relay a console program's standard output to the host.
    report = work / "report.txt"
    text = report.read_text(errors="replace") if report.is_file() else ""
    if run.returncode:
        raise RuntimeError(f"the reader failed ({run.returncode}):\n{text[-2000:]}"
                           f"\n{log.read_text(errors='replace')[-2000:]}")
    return read_report(text)


def check_against_sources(containers):
    """The reference's stage name and declared stage number must agree with ours."""
    for name, (_, kind, stage_name) in SOURCES.items():
        facts = containers.get(name)
        if facts is None:
            raise ValueError(f"the reference reported no container for {name}")
        if facts["shaders"] < 1:
            raise ValueError(f"the reference reports no shader in {name}")
        for entry in facts["shaders_list"]:
            if entry["stage"] != stage_name:
                raise ValueError(f"{name}: the reference names stage {entry['stage']!r}, "
                                 f"expected {stage_name!r} for shader model {SOURCES[name][0]}")
            if entry["kind"] != kind:
                raise ValueError(f"{name}: the container declares stage {entry['kind']}, "
                                 f"expected {kind} for {stage_name}")


def code_problems(name, entry, code):
    """Why a reported program's code is not a whole number of padded blocks."""
    if not code:
        return [f"{name} shader {entry['index']}: the reference reported no code"]
    if len(code) % CODE_PADDING_BYTES:
        return [f"{name} shader {entry['index']}: {len(code)} code bytes are not a multiple "
                f"of {CODE_PADDING_BYTES}"]
    return []


def field_differences(containers, recorded_containers):
    """Every recorded field of the reference's answer that this run disagrees with."""
    differences = []
    for name in SOURCES:
        facts, saved = containers[name], recorded_containers.get(name, {})
        if facts["shaders"] != saved.get("shaders"):
            differences.append(f"{name}: {saved.get('shaders')} shaders recorded, "
                               f"{facts['shaders']} read")
        for entry, prior in zip(facts["shaders_list"], saved.get("shaders_list", [])):
            for field in ("index", "stage", "kind", "code_bytes"):
                if entry[field] != prior.get(field):
                    differences.append(f"{name} shader {entry['index']}: {field} "
                                       f"{prior.get(field)} recorded, {entry[field]} read")
    return differences


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--update", action="store_true",
                        help="record the reference's answer as the fixture instead of comparing")
    parser.add_argument("--proton", type=Path, help="Proton distribution to run the reference with")
    parser.add_argument("--prefix", type=Path, help="Wine prefix the reference runs in")
    args = parser.parse_args(argv)

    root, problem = reference()
    if root is None:
        if problem:
            print(f"error {problem}", file=sys.stderr)
            return 1
        print("skipped: set TUXBOX_CONSOLE_ROOT to a local console reference", file=sys.stderr)
        return 0
    header, compilers = installed(root)
    if header is None or not compilers:
        missing = " or ".join(name for name, found in (("interface header", header),
                                                       ("compiler", compilers)) if not found)
        print(f"skipped: TUXBOX_CONSOLE_ROOT has no {missing}", file=sys.stderr)
        return 0

    host = Host(None, args.proton, args.prefix)
    tools = Toolchain()
    # A distribution refuses some parents for the drive it maps the game to, so
    # stage the reader under the build directory instead of the system temporary one.
    scratch = ROOT / "build"
    scratch.mkdir(exist_ok=True)
    with TemporaryDirectory(prefix="console-container-", dir=scratch) as folder:
        work = Path(folder)
        error, abi, containers = None, {}, {}
        for compiler in compilers:
            try:
                abi, containers = read_reference(host, tools, compiler, header, work)
                break
            except (RuntimeError, ValueError, OSError) as failure:
                # Report the first failure, which names the reason the rest will not help.
                if error is None:
                    error = failure
        if not containers:
            raise RuntimeError(f"no installed compiler could read the shaders: {error}")

        # The stage number this side derives from the container, which the header
        # does not state, so the reference's stage name can be checked against it.
        for name in SOURCES:
            kind, _ = stage_number((work / f"{name}.dxbc").read_bytes())
            for entry in containers[name]["shaders_list"]:
                entry["kind"] = kind
        check_against_sources(containers)

        # A reported program is only usable whole: refusing here keeps an
        # unpadded or empty answer out of the recording and out of a pass.
        problems = []
        for name in SOURCES:
            for entry in containers[name]["shaders_list"]:
                code = work / f"{name}.{entry['index']}.code"
                problems += code_problems(name, entry, code.read_bytes() if code.is_file() else b"")
        if problems and args.update:
            raise RuntimeError("refusing to record the reference's answer:\n" + "\n".join(problems))

        if args.update:
            FIXTURE.mkdir(parents=True, exist_ok=True)
            for name in SOURCES:
                shutil.copyfile(work / f"{name}.dxbc", FIXTURE / f"{name}.dxbc")
                for entry in containers[name]["shaders_list"]:
                    shutil.copyfile(work / f"{name}.{entry['index']}.code",
                                    FIXTURE / f"{name}.{entry['index']}.code")
            (FIXTURE / "expected.txt").write_text(expected_text(abi, containers))
            recorded_abi, recorded_containers = abi, containers
        else:
            recorded_abi, recorded_containers = recorded((FIXTURE / "expected.txt").read_text())

        differences = problems + field_differences(containers, recorded_containers)
        if abi != recorded_abi:
            differences.append(f"interface layout: {recorded_abi} recorded, {abi} read")
        for name in SOURCES:
            facts = containers[name]
            container = (work / f"{name}.dxbc").read_bytes()
            if not args.update and container != (FIXTURE / f"{name}.dxbc").read_bytes():
                differences.append(f"{name}: the reference now produces other container bytes "
                                   f"({digest(work / f'{name}.dxbc')})")
            for entry in facts["shaders_list"]:
                code = work / f"{name}.{entry['index']}.code"
                saved_code = FIXTURE / f"{name}.{entry['index']}.code"
                if not args.update and code.read_bytes() != saved_code.read_bytes():
                    differences.append(f"{name} shader {entry['index']}: other hardware code "
                                       f"({digest(code)})")

        result = {"host": host.version, "abi": abi,
                  "containers": {name: {"shaders": facts["shaders"],
                                        "stages": [entry["stage"] for entry in facts["shaders_list"]],
                                        "code_bytes": [entry["code_bytes"] for entry in facts["shaders_list"]],
                                        "container_sha256": digest(work / f"{name}.dxbc")}
                                 for name, facts in containers.items()}}
        print(json.dumps(result, indent=2))
        if differences:
            print("\n".join(f"mismatch: {line}" for line in differences), file=sys.stderr)
        return 0 if args.update or not differences else 1


if __name__ == "__main__":
    sys.exit(main())
