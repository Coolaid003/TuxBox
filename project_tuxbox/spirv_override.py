"""Let vkd3d-proton load replacement SPIR-V modules from a folder (opt-in).

`TUXBOX_SPIRV_OVERRIDE=DIR` sets vkd3d-proton's `VKD3D_SHADER_OVERRIDE`, which
replaces a shader with `DIR/<vkd3d hash>.spv` (see vkd3d_hash.py and
tools/check_vkd3d_override.py). It is a debugging route, not a product path:
a replaced shader loses the metadata vkd3d-proton reads from its DXIL, such as
its required wave size, and while the variable is set vkd3d-proton ignores
the SPIR-V in its pipeline cache and caches no replaced shader.
"""
from pathlib import Path

from .console_cbv import prepend


def configure_spirv_override(backend, env, report):
    folder = env.get("TUXBOX_SPIRV_OVERRIDE")
    if not folder or backend not in ("proton", "wine"):
        return
    if env.get("VKD3D_SHADER_OVERRIDE"):
        report(f"TUXBOX_SPIRV_OVERRIDE ignored: VKD3D_SHADER_OVERRIDE is already {env['VKD3D_SHADER_OVERRIDE']}")
        return
    path = Path(folder).expanduser().resolve()
    if not path.is_dir():
        report(f"TUXBOX_SPIRV_OVERRIDE ignored: {path} is not a folder")
        return
    env["VKD3D_SHADER_OVERRIDE"] = str(path)
    if backend == "proton":
        # pressure-vessel must show the folder inside its container.
        prepend(env, "PRESSURE_VESSEL_FILESYSTEMS_RO", str(path), ":")
    report(f"SPIR-V override: {path}. vkd3d-proton now ignores the SPIR-V in its pipeline cache and "
           "caches no replaced shader, so pipelines compile again")
