"""The hash vkd3d-proton gives a shader.

vkd3d-proton names a shader by a 64-bit FNV-1 hash of its whole bytecode
blob: the full DXBC container, not one chunk of it, and not the root
signature. `VKD3D_SHADER_DUMP_PATH` writes files under that name, and
`VKD3D_SHADER_OVERRIDE` looks for `<name>.spv` (vkd3d-proton 71cae09,
libs/vkd3d-shader/vkd3d_shader_main.c and include/private/hashmap.h). Its
source comment calls the hash FNV-1a, but the code multiplies before it XORs
each byte, which is FNV-1; the test vectors tell the two apart.
"""
from pathlib import Path

_OFFSET = 0xcbf29ce484222325
_PRIME = 0x100000001b3
_MASK = (1 << 64) - 1


def vkd3d_hash(data: bytes) -> int:
    h = _OFFSET
    for byte in data:
        h = ((h * _PRIME) & _MASK) ^ byte
    return h


def vkd3d_hash_name(data: bytes) -> str:
    """The hash as vkd3d-proton prints it in file names (`%016llx`)."""
    return f"{vkd3d_hash(data):016x}"


def file_hash(path: Path) -> str:
    return vkd3d_hash_name(Path(path).read_bytes())
