# Console container fixture

Two small shaders as a console reference compiler built them, and the hardware
code that reference's container interfaces report for each:

| File | Contents |
| --- | --- |
| `compute.dxbc` | `compute.hlsl` compiled for `cs_6_0`: a container holding one compute program |
| `compute.0.code` | the code the reference reports for that program |
| `pixel.dxbc` | `pixel.hlsl` compiled for `ps_6_0`: a container holding one pixel program |
| `pixel.0.code` | the code the reference reports for that program |
| `expected.txt` | the shader count and stage name the reference reports, with the stage number the container's DXIL part declares |

The `runtime/dxbc` tests read these files on every run, so the container reader
is checked against the producer of the bytes instead of against our own
assumptions: the number of programs, the stage number in the DXIL part and the
instruction bytes each have a recorded answer. The reported code is the
instruction span followed by `0xbf9f0000` dwords up to a whole 256-byte block,
which the tests also require.

## Regenerate

```sh
TUXBOX_CONSOLE_ROOT=<installation> python tools/check_console_container.py --update
```

The tool compiles the two shaders, reads each container through the declared
container and hardware shader interfaces of the installation, and rewrites the
files here. The stage number is not one of the reference's answers: the tool
derives it from the container's DXIL part and refuses a stage name that
contradicts it. Without `--update` the tool compiles and reads them again and
reports every difference with what is recorded, so a changed reference is
visible rather than silently adopted. It changes nothing and reports a skip when
`TUXBOX_CONSOLE_ROOT` is unset; no file from the installation, and no path into it,
belongs in this repository.
