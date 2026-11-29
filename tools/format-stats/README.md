# Expected instruction formats

Three small programs pin how the decoder sorts instructions into formats. The
programs and their expected counts live in
`runtime/dxbc/src/tests/rdna2/format_stats.rs`: each is a handful of instruction
words with the number of instructions expected in each format, and the test
fails when the decoded counts differ.

The point is the formats a mnemonic count cannot see. A DPP row move, a DPP8
exchange and an SDWA sub-dword read are modifiers on a VOP instruction, and
packed-math opcodes occupy a separate range, so `evidence/shader-instructions/`
records all of them under the base mnemonic (a DPP row add appears as
`v_add_nc_u32`). These programs name the formats separately.

## Reproducing the words

Each word in the test is what LLVM's assembler produces for the mnemonic in its
comment. Save the mnemonics below into `program.s` and run:

```sh
llvm-mc -triple=amdgcn-amd-amdhsa -mcpu=gfx1030 -show-encoding program.s
```

The assembler prints the bytes of each instruction; they are the words the test
holds, in stream order and little-endian.

## The programs

`packed-and-crossed` — packed math, a sub-dword read and a DPP row move, with one
plain three-operand instruction for contrast. Two VOP3P, one SDWA, one DPP, one
VOP2, one VOP3, one SOPP.

```
v_pk_add_f16 v1, v2, v3
v_pk_mul_f16 v4, v2, v3
v_add_f32_sdwa v5, v2, v3 dst_sel:DWORD dst_unused:UNUSED_PRESERVE src0_sel:BYTE_1 src1_sel:DWORD
v_add_nc_u32_dpp v6, v6, v6 quad_perm:[1,2,3,0] row_mask:0xf bank_mask:0xf
v_add_nc_u32 v7, v7, v1
v_lshl_add_u32 v8, v2, 3, v1
s_endpgm
```

`no-ops-and-lanes` — the two counting rules. Two SOPP, two VOP2, one VOP1.

```
v_nop
s_nop 0
v_readlane_b32 s0, v0, 1
v_writelane_b32 v1, s0, 2
v_readfirstlane_b32 s2, v3
s_endpgm
```

The leading `v_nop` is in the stream and is not counted: the counts cover
executed instructions, so a no-op that only carries data holds no format, while
the `s_nop` counts as SOPP. The head no-op that carries data is a longer encoding
of the same instruction, but no public assembler emits it, so the program uses
the plain form. The two VOP3-encoded lane transfers count as the two-operand
format; the VOP1-encoded `v_readfirstlane_b32` counts as VOP1.

`scalar-and-memory` — one instruction of each remaining format: SOP1, SOP2,
SOPC, SOPK, two SOPP, SMRD, VOP1, two VOP2, VOPC, VINTRP, DS, MUBUF, MTBUF,
MIMG, EXP and FLAT.

```
s_mov_b32 s0, 1
s_add_u32 s0, s0, 2
s_cmp_eq_u32 s0, 3
s_cbranch_scc0 4
s_movk_i32 s1, 0x1234
s_load_dword s2, s[0:1], 0x10
v_mov_b32 v1, 1.0
v_add_f32 v2, v1, v1
v_cmp_eq_u32 vcc_lo, v1, v2
v_lshlrev_b32 v3, 2, v1
v_interp_p1_f32 v4, v1, attr0.x
ds_write_b32 v1, v2
buffer_load_dword v5, v1, s[0:3], 0 offen
tbuffer_load_format_x v6, v1, s[0:3], 0 format:[BUF_FMT_32_FLOAT] offen
image_load v7, v1, s[0:7] dmask:0x1 dim:2d a16
exp mrt0, v0, v0, v0, v0 done
flat_load_dword v8, v[0:1]
s_endpgm
```

Together the three programs hold at least one instruction of all 20 formats: 31
instructions in all, 30 of them counted and one (`v_nop`) holding no format.
