# Expected instruction formats

`stats/` holds the expected instruction-format counts of six small test programs,
next to each program's stage and instruction words. The test
`runtime/dxbc/src/tests/rdna2/format_stats.rs` decodes those words and requires
the counts to match, so a decoder change that moves an instruction between
formats fails there.

The point is the formats a mnemonic count cannot see. A DPP row move, a DPP8
exchange and an SDWA sub-dword read are modifiers on a VOP instruction, and
packed-math opcodes occupy a separate range, so `evidence/shader-instructions/`
records all of them under the base mnemonic (a DPP row add appears as
`v_add_nc_u32`). These expected counts name the formats separately.

## What the expected counts pin

Two rules of these counts are not visible in the instruction encoding alone, and
the test states both where it classifies an instruction:

- Every program starts with a no-op that carries data. The counts cover executed
  instructions, so that no-op is not counted; an `s_nop` in the body is.
- The VOP3-encoded lane transfers (`v_readlane_b32`, `v_writelane_b32`) count as
  the two-operand vector format. `v_readfirstlane_b32`, which uses the
  one-operand encoding, counts as VOP1.

The programs cover 17 of the 20 formats, 157 instructions in all. SOPK, MTBUF and
FLAT stay at zero: ordinary HLSL for this target does not reach them, so the test
compares those three without a non-zero case.

## Files

- `shaders/` holds the source of each program, next to the comment that says what
  it exercises. `RS` is the root signature the program was compiled with.
- `stats/` holds, per program, `stage`, `words` (the instruction bytes in stream
  order, hexadecimal) and `formats` (the expected instruction count for each of
  the 20 formats). The words are what the test decodes; nothing else is needed to
  run it.
