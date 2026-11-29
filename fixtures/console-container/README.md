# Console container fixture

Two small containers in the console's shader container format, with the
hardware code and stage each program's own records describe:

| File | Contents |
| --- | --- |
| `compute.dxbc` | `compute.hlsl` compiled for `cs_6_0`: a container holding one compute program |
| `compute.0.code` | the hardware code for that program |
| `pixel.dxbc` | `pixel.hlsl` compiled for `ps_6_0`: a container holding one pixel program |
| `pixel.0.code` | the hardware code for that program |
| `expected.txt` | the shader count and stage name for each container, with the stage number the container's DXIL part declares |

The `runtime/dxbc` tests read these files on every run, so the container reader
is checked against committed expected values rather than against its own
assumptions: the number of programs, the stage number in the DXIL part and the
instruction bytes each have an answer recorded here. The stored code is the
instruction span followed by `0xbf9f0000` dwords up to a whole 256-byte block,
which the tests also require.

These files are the expected values for the reader. A change to the reader that
disagrees with them is a change to how a container is interpreted, so update the
expectation deliberately, in the same commit and with the reason in its message.
