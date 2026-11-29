#!/usr/bin/env python3
"""List the vkd3d-proton hash of every .cso file under the given folders.

The hash is the name vkd3d-proton gives the shader in `VKD3D_SHADER_DUMP_PATH`
and looks up in `VKD3D_SHADER_OVERRIDE` (see project_tuxbox/vkd3d_hash.py).
Each line is `<hash> <path relative to its folder>`. Point it at a runtime
cache such as tuxbox_shader_cache/runtime/<fingerprint>. Shader files are only
read, and the output holds hashes and names, no shader bytes.
"""
import argparse
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from project_tuxbox.vkd3d_hash import file_hash  # noqa: E402


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("folders", nargs="+", type=Path, help="folders to search for .cso files")
    args = parser.parse_args(argv)
    status = 0
    for folder in args.folders:
        if not folder.is_dir():
            print(f"not a folder: {folder}", file=sys.stderr)
            status = 1
            continue
        for path in sorted(folder.rglob("*.cso")):
            print(file_hash(path), path.relative_to(folder).as_posix())
    return status


if __name__ == "__main__":
    sys.exit(main())
