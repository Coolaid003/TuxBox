# Console reference

Roadmap task [T5](ROADMAP.md#stage-a-know-what-is-correct): run the console's instructions natively on an RDNA 2 desktop card and compare. The first family recorded is float arithmetic, by two routes on one RX 6700 XT (Navi 22, gfx1031).

## Two routes

| | ROCm route (primary) | Vulkan route (second witness) |
| --- | --- | --- |
| Tool | [`check_float.py`](../tools/native_rdna2/check_float.py), [`float.hip`](../tools/native_rdna2/float.hip) | [`vulkan_float.py`](../tools/native_rdna2/vulkan_float.py), [`vulkan.c`](../tools/native_rdna2/vulkan.c) |
| Instruction | Written by hand in inline assembly, so the exact form runs | Chosen by Mesa's ACO compiler from GLSL; the tool refuses to record unless the driver's disassembly holds it |
| Float mode | Set with `s_setreg_b32`: all 1,024 MODE[9:0] values | The five SPIR-V float modes a Vulkan shader can ask for |
| Receipt | [`native-rdna2-float.json`](../evidence/native-rdna2-float.json) | [`native-rdna2-vulkan-float.json`](../evidence/native-rdna2-vulkan-float.json) |
| Test, no GPU | [`test_native_rdna2_float.py`](../tests/test_native_rdna2_float.py) | [`test_native_rdna2_vulkan.py`](../tests/test_native_rdna2_vulkan.py) |

Both use the same inputs: 28 f32 edge values against each other (signed zeros, denormals, the smallest and largest normals, infinities, quiet and signaling NaNs with payloads, ties and integer limits), 36 chosen triples where a fused multiply-add differs from a separate one or a result is tiny, then a seeded random block. The f16 instructions get the edge values of `check_half_exact_gpu.py` in both halves.

**The two routes agree on every recorded bit.** For each of the seventeen instructions both ran, the Vulkan default mode gave exactly the words of MODE `0xc0`, denormals preserved those of `0xf0`, and `DenormFlushToZero` those of `0x00`. `RoundingModeRTE` and `SignedZeroInfNanPreserve` changed nothing. Three runs of each route reproduced every bit.

Neither route is the console. One card, one driver (RADV, Mesa 26.3.1) and one ROCm build were measured. The console's compiler picks its own operand forms and neighbors, its starting MODE is [read from the title's data, not measured](#the-starting-mode), and its instruction set is not exactly gfx1030's (see [the DX9 forms](#the-dx9-multiply-forms)). The same card and driver also run the translated shaders under Proton, so agreement between the native and translated sides of one card is two routes through one driver.

## Regenerating

```sh
python tools/native_rdna2/check_float.py --work build/native-rdna2-float --output build/native-rdna2-float.json
python tools/native_rdna2/vulkan_float.py verify            # or: record --replace
python -m unittest tests.test_native_rdna2_float tests.test_native_rdna2_vulkan
python -m tests.test_native_rdna2_vulkan --table            # the rule table below
python tools/native_rdna2/check_float_forms.py --work build/native-rdna2-float-forms --output build/native-rdna2-float-forms.json
python -m unittest tests.test_native_rdna2_float_forms
python tools/native_rdna2/check_approx.py --work build/native-rdna2-approx --output build/native-rdna2-approx.json
python -m unittest tests.test_native_rdna2_approx
python -m tests.test_native_rdna2_approx --exhaustive       # every f16 table under every MODE value; about a minute
python tools/native_rdna2/vulkan_approx.py verify           # or: record --replace
python -m unittest tests.test_native_rdna2_vulkan_approx
```

The ROCm route needs ROCm under `/opt/rocm`. On an RDNA 2 card other than gfx1030 it sets `HSA_OVERRIDE_GFX_VERSION=10.3.0` for its runs and records that ([README](../tools/native_rdna2/README.md)). The Vulkan route needs `glslc`, `spirv-dis`, `spirv-as`, a C compiler, the Vulkan headers and RADV. It records only on a card whose PCI device ID is in Navi 21 to 24 or one of five RDNA 2 APUs, unless `--not-rdna2` marks the receipt otherwise. It reports a missing tool or card as `SKIP`.

## Instructions

Recorded by both routes: `v_add_f32`, `v_sub_f32`, `v_mul_f32`, `v_fmac_f32`, `v_fma_f32`, `v_min_f32`, `v_max_f32`, `v_rndne_f32`, `v_trunc_f32`, `v_floor_f32`, `v_ceil_f32`, `v_cvt_f32_i32`, `v_cvt_i32_f32`, `v_cvt_u32_f32`, `v_fma_mix_f32` (S0 an f16), `v_fma_mixlo_f16` and `v_pk_fmac_f16`. ACO emits each of them from plain GLSL.

ROCm route only: `v_mul_legacy_f32`, `v_fmac_legacy_f32` and `v_fma_legacy_f32`. The gfx1030 assembler refuses `v_mac_f32`, `v_mad_f32`, `v_madak_f32`, `v_madmk_f32`, `v_mac_legacy_f32` and `v_mad_legacy_f32`, which are RDNA 1 instructions, so they were not run.

## MODE bits that matter

A bit matters if setting it changes any result. DX10 clamp (bit 8) changed nothing, since no instruction here clamps. It does change [CLAMP](#clamp-and-omod).

| Instructions | Bits | Meaning |
| --- | --- | --- |
| add, sub, mul, fmac, fma, `v_mul_legacy_f32` | `0x233` | f32 rounding (1:0), f32 denormal sources kept (4), f32 denormal results kept (5), IEEE (9) |
| min, max, floor, ceil | `0x210` | f32 denormal sources kept, IEEE |
| rndne, trunc | `0x200` | IEEE only: a denormal rounds to a zero either way |
| `v_cvt_f32_i32` | `0x003` | f32 rounding |
| `v_cvt_i32_f32`, `v_cvt_u32_f32` | none | |
| `v_fma_mix_f32` | `0x273` | as fma, and f16 denormal sources kept (6) |
| `v_fma_mixlo_f16` | `0x09c` | f16 rounding (3:2), f32 denormal sources kept, f16 denormal results kept (7). Not IEEE: it always quiets |
| `v_pk_fmac_f16` | `0x2cc` | f16 rounding, f16 denormal sources and results kept, IEEE |
| `v_fmac_legacy_f32`, `v_fma_legacy_f32` | `0x203` | f32 rounding and IEEE. They flush every denormal whatever MODE says |

The rounding field is nearest even, toward +∞, toward −∞, toward zero. Toward zero, an overflow stops at the largest finite value. Toward −∞, an exact zero sum is −0. The flush judges tininess after rounding, in the field's direction.

MODE `0xc0`, the translator's starting value, therefore means: nearest even, f32 denormals flushed in and out, f16 denormals kept, IEEE off. It reproduces RADV's default compute mode exactly, for every instruction both routes ran.

## What IEEE (bit 9) changes

- A NaN result is quieted, sign and payload kept. With IEEE off, a NaN source comes back as it is, signaling NaNs included.
- `v_min_f32` and `v_max_f32` return a signaling NaN source, quieted, instead of the other operand. A quiet NaN is still ignored, and −0 is still below +0.
- Invalid operations give `0xffc00000` either way, and `v_fma_mixlo_f16` quiets either way.
- Signed zeros, rounding and denormals do not depend on it.

## What matched IEEE-754 and what did not

[`ieee_float.py`](../tools/native_rdna2/ieee_float.py) is an exact IEEE-754 model: fractions rounded once, denormals kept. Where IEEE-754 leaves a choice open it makes one and states it: the first NaN source quieted, the positive quiet NaN for an invalid operation, IEEE 754-2019 `minimumNumber` and `maximumNumber`, and saturating float to integer conversion with NaN as 0. [`rdna2_float.py`](../tools/native_rdna2/rdna2_float.py) adds MODE and five rules, and reproduces every result under every combination of the bits that matter: 329,728 comparisons, no mismatch. The tests recompute the hash of each combination's results from the model and require exactly these rules:

| Rule | What the card does |
| --- | --- |
| flush | Where MODE flushes a width, its denormal sources read as zeros of their sign, and a result that is tiny after rounding (below the smallest normal once rounded with an unbounded exponent) becomes a zero of its sign |
| nan-kept | With IEEE off, a NaN source comes back as it is: signaling NaNs are not quieted. `v_fma_mixlo_f16` quiets the NaN it converts to f16 |
| invalid-negative | An invalid operation such as 0 × ∞ or ∞ − ∞ gives the negative quiet NaN, `0xffc00000`, or `0xfe00` in f16 |
| invalid-first | 0 × ∞ in a multiply-add gives that NaN even when the addend is a NaN |
| sub-negates | `v_sub_f32` negates its second source, NaN included, and adds |

Results each rule explains under MODE `0xc0` and `0xf0` (the Vulkan default and denormals preserved), out of 1,024 lanes for f32 sources and 768 for f16:

| Instruction | flush | nan-kept | invalid-negative | invalid-first | sub-negates |
| --- | ---: | ---: | ---: | ---: | ---: |
| `v_fmac_f32` | 50 / 0 | 140 / 146 | 24 / 12 | 14 / 2 | 0 / 0 |
| `v_fma_f32` | 50 / 0 | 140 / 146 | 24 / 12 | 14 / 2 | 0 / 0 |
| `v_fma_mix_f32` | 24 / 0 | 162 / 162 | 16 / 10 | 1 / 1 | 0 / 0 |
| `v_fma_mixlo_f16` | 19 / 0 | 0 / 0 | 24 / 12 | 14 / 2 | 0 / 0 |
| `v_pk_fmac_f16` | 0 / 0 | 325 / 325 | 18 / 18 | 0 / 0 | 0 / 0 |
| `v_mul_f32` | 106 / 0 | 106 / 106 | 21 / 9 | 0 / 0 | 0 / 0 |
| `v_add_f32` | 33 / 0 | 106 / 106 | 2 / 2 | 0 / 0 | 0 / 0 |
| `v_sub_f32` | 30 / 0 | 106 / 106 | 2 / 2 | 0 / 0 | 97 / 97 |
| `v_min_f32` | 116 / 0 | 8 / 8 | 0 / 0 | 0 / 0 | 0 / 0 |
| `v_max_f32` | 79 / 0 | 8 / 8 | 0 / 0 | 0 / 0 | 0 / 0 |
| `v_rndne_f32` | 0 / 0 | 57 / 57 | 0 / 0 | 0 / 0 | 0 / 0 |
| `v_trunc_f32` | 0 / 0 | 57 / 57 | 0 / 0 | 0 / 0 | 0 / 0 |
| `v_floor_f32` | 28 / 0 | 57 / 57 | 0 / 0 | 0 / 0 | 0 / 0 |
| `v_ceil_f32` | 57 / 0 | 57 / 57 | 0 / 0 | 0 / 0 | 0 / 0 |
| `v_cvt_f32_i32` | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |
| `v_cvt_i32_f32` | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |
| `v_cvt_u32_f32` | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |

One result can need more than one rule. Examples, as sources, then the card's result and the model's:

- flush: `v_add_f32` 0 + `0x00000001` gives `0x00000000`, not `0x00000001`. `v_ceil_f32` of `0x00000001` gives +0, not 1.0. `v_mul_f32` `0x00800000` × `0x3f7fffff` gives 0 although IEEE-754 rounds it up to the smallest normal.
- nan-kept: `v_add_f32` 0 + `0x7f800001` gives `0x7f800001`, not `0x7fc00001`.
- invalid-negative: `v_add_f32` ∞ + −∞ gives `0xffc00000`, not `0x7fc00000`.
- invalid-first: `v_fma_f32` −0 × −∞ + `0x7fc00000` gives `0xffc00000`, not the addend.
- sub-negates: `v_sub_f32` 0 − `0x7fc00000` gives `0xffc00000`; 0 − `0x7f800001` gives `0xff800001`.

Everything else matched bit for bit: every rounding of a finite result in each direction, every zero sign, the three conversions on all inputs, the f16 forms, and `v_min_f32` and `v_max_f32`, which order −0 below +0.

## The DX9 multiply forms

`v_mul_legacy_f32` gives +0 when either source is a zero, whatever the other is, infinity and NaN included; it follows MODE otherwise. `v_fmac_legacy_f32` and `v_fma_legacy_f32` treat such a product as +0 too, round once, and flush every denormal whatever MODE says.

Their gfx1030 encodings are those of RDNA 1's `v_mac_legacy_f32` (VOP2 opcode 6) and `v_mad_legacy_f32` (VOP3 opcode 0x140), which is how the translator's decoder names them. On this card those bits round once: the 70 lanes where once and twice differ all gave the fused result. The ALU check expects that and tolerates rounding twice. Whether the console's hardware fuses them is not known: recorded shaders also use `v_mad_f32` and `v_madak_f32`, which gfx1030 lacks, so its instruction set is not gfx1030's.

## The ALU check's models

The [ALU check](../tools/check_basic_alu_gpu.py) runs its programs under MODE `0xc0`, since they never write MODE, and expects the words [`rdna2_float.py`](../tools/native_rdna2/rdna2_float.py) gives under it for every instruction the native routes ran: the f32 add, subtract, multiply, min, max, roundings, conversions to integer and multiply-adds, `v_mul_legacy_f32`, and the MIX forms without CLAMP. `v_subrev_f32`, `v_fmaak_f32` and the MIX source selections are derived from them. The tests require these models to give every recorded MODE `0xc0` word exactly. Its f32 edge values include this reference's, and its chosen triples follow them in each shader.

A translated result may differ from the reference only in a named way, which the receipt counts under `tolerated`:

| Name | Where | Why |
| --- | --- | --- |
| another NaN source | Any result the reference gives as a NaN | SPIR-V leaves which NaN operand comes back to the driver, and a compiler may swap the operands of a commutative operation. The RX 6700 XT gave `0x7fc00000 + 0xffc12345` = `0xffc12345` |
| console rounding unknown | `v_mad_f32`, `v_mac_f32`, `v_madak_f32`, `v_madmk_f32`, `v_mad_legacy_f32`, `v_mac_legacy_f32` | RDNA 1 rounds these twice and this card's legacy encodings round once; [the console's](#the-dx9-multiply-forms) is not known |
| unmeasured: a denormal source read as it is | Instructions the native routes did not run, such as `v_rcp_f32`, `v_med3_f32` and `v_cubesc_f32` | Their models take f32 sources flushed, as MODE says, or kept, until a native run decides |
| NVIDIA host: canonical NaN | On an NVIDIA adapter (PCI vendor `10de`) only: a result the reference, or a word already named for that lane, gives as a NaN of the result's width. The word is `0x7fffffff` for f32 and `0x7fff` for f16 results | SPIR-V leaves NaN bits to the host. One RTX 3090 (driver 615.78.08) returned these words whatever the sources' sign and payload, in 443 f32 and 213 f16 wrong lanes. It also covers the four lanes where the reference is a number and its only alternative is a NaN, such as `v_mad_legacy_f32` on `0x7f000000 × 0x7f000000 + 0xff800000`. Measured by a contributor; no maintainer NVIDIA run yet |
| translator fault on NVIDIA: a denormal source read as it is | `v_min_f32`, `v_max_f32`, `v_floor_f32`, `v_ceil_f32`, on an NVIDIA adapter only | The translator writes these as plain HLSL `min`, `max`, `floor` and `ceil` ([`vector.rs`](../tools/shader-compiler/src/hlsl/emitter/vector.rs)), with no flush of the f32 source. RADV flushes it; the 3090 did not (21 lanes). The word is the reference under MODE `0xf0`, which keeps f32 denormals. Measured by a contributor; no maintainer NVIDIA run yet |

No other slack is left for these instructions: no other NaN, no zero of the other sign from `v_min_f32` and `v_max_f32`, no unfused `v_fma_f32`. The two NVIDIA names apply only when the `--adapter` id starts with `10de`, so every AMD result stays exact, and a name counts only where it is seen: a fault that does not show on a host fails nothing.

On NVIDIA under DXVK the card can report as `1002:73df`, an RX 6700 XT id, until `DXVK_CONFIG="dxgi.hideNvidiaGpu = False"` is set. The check refuses a run when the id the guest reports differs from `--adapter`, and the NVIDIA tolerances follow `--adapter`, not the reported id. Pass the real `10de:` id and set the DXVK option. Passing the reported `1002:` id gets past the guard but gives an NVIDIA card the exact AMD rules. Reported by one contributor on one RTX 3090, who also set `VKD3D_FILTER_DEVICE_NAME` and `DXVK_FILTER_DEVICE_NAME` because that machine has no `vulkaninfo`.

Held to this, the translated side on the RX 6700 XT (RADV, Mesa 26.3.1) shows two translator faults, and an NVIDIA adapter a third. The check models each exactly and counts it under `tolerated` as a translator fault:

- `v_fma_f32` rounded twice on 8 of 128 lanes. The translator writes the fused forms as HLSL `mad` ([`vector.rs`](../tools/shader-compiler/src/hlsl/emitter/vector.rs)), which DXC emits as `FMad` and dxil-spirv as `Fma` without `NoContraction`, so the driver may round the product first. It did where a `v_mul_f32` of the same sources shared the shader; `v_fmac_f32` in another shader was fused on every lane.
- `v_min_f32`, `v_max_f32`, `v_floor_f32` and `v_ceil_f32` do not flush a denormal f32 source, which the console does. Seen on NVIDIA only. The fix is a flush in the translator; `v_min3_f32`, `v_max3_f32`, `v_cvt_flr_i32_f32`, `v_cubesc_f32`, `v_cubetc_f32` and `v_med3_f32` are not measured there and stay under the unmeasured name above.
- `v_mac_legacy_f32` is written as `v_mac_f32`'s `a * b + c`, without the DX9 rule, so ∞ × 0 + 1 gives `0xffc00000` and 0 × 1 + −0 gives −0, where the card gives 1 and +0. `v_mad_legacy_f32` keeps the rule.

## CLAMP and OMOD

[`float_forms.hip`](../tools/native_rdna2/float_forms.hip) and [`check_float_forms.py`](../tools/native_rdna2/check_float_forms.py) run the VOP3 result modifiers the same way, under all 1,024 MODE values. They use the kernel body of `float.hip`; only the instruction text differs. [Receipt](../evidence/native-rdna2-float-forms.json) · [Test, no GPU](../tests/test_native_rdna2_float_forms.py)

The 64 forms:

- `clamp`, `mul:2`, `mul:4`, `div:2`, and `clamp` with each OMOD, on `v_add_f32`, `v_sub_f32`, `v_mul_f32`, `v_mul_legacy_f32`, `v_fmac_f32` and `v_fma_f32`. `v_fmac_f32` is VOP2, so its VOP3 form `v_fmac_f32_e64` was used; `v_fma_f32` is VOP3 only.
- `clamp` on `v_min_f32` and `v_max_f32`, `mul:2` on `v_min_f32`, and `div:2` on `v_max_f32`.
- `v_fract_f32` plain, with `mul:2` and with `div:2`. Also `v_cvt_f32_ubyte0` with `mul:2`, `v_cvt_f32_ubyte2` with `div:2` and `v_cvt_f32_ubyte3` with `clamp`.
- `neg` and `abs` on `v_mul_legacy_f32`, alone and with `clamp`, and on `v_fmac_f32_e64` with `clamp`.
- The VOP3P clamp bit on `v_fma_mix_f32`, `v_fma_mixlo_f16` and `v_fma_mixhi_f16`.

The gfx1030 assembler accepts every one of these. It refuses `mul:2 clamp`, where `clamp mul:2` gives the same encoding, and it refuses OMOD on a VOP3P form. CLAMP is bit 15 of the first word, in VOP3 and VOP3P. OMOD is bits 28:27 of the second word: 1 is `mul:2`, 2 `mul:4`, 3 `div:2`. That is also how the translator's decoder reads them ([`operands.rs`](../runtime/dxbc/src/rdna2/operands.rs)).

The inputs are the 1,024 f32 lanes of `check_float.py`, plus 192 lanes aimed at the modifiers: NaN sources, quiet and signaling; ∞ − ∞, 0 × ∞, and the legacy 0 × ∞; results of −0 and +0; MAX × 2, 2^127 × 4, MIN_NORMAL / 2; results on both sides of 0, 1/2 and 1. The mix form gets the 768 mix lanes plus 448 lanes. `rdna2_float.form()` applies the source modifiers, then the plain instruction of `rdna2()`, then OMOD, then CLAMP. It matched all 3,503,296 comparisons. Three recordings were identical.

| Forms | MODE bits that matter |
| --- | --- |
| CLAMP on add, sub, mul, `v_mul_legacy_f32`, fmac, fma, with or without OMOD or a source modifier | `0x333`: the plain instruction's `0x233`, and DX10 clamp |
| CLAMP on min and max | `0x310`: `0x210`, and DX10 clamp |
| OMOD on those, on `v_min_f32` and on `v_fract_f32` | `0x233` |
| `div:2` on `v_max_f32` | `0x230`: halving never overflows, so rounding never decides |
| OMOD on `v_cvt_f32_ubyte*` | `0x220`: only the two bits that turn OMOD off |
| CLAMP on `v_cvt_f32_ubyte3` | none |
| VOP3P CLAMP on `v_fma_mix_f32` | `0x373`: `0x273`, and DX10 clamp |
| VOP3P CLAMP on `v_fma_mixlo_f16`, `v_fma_mixhi_f16` | `0x19c`: `0x09c`, and DX10 clamp |

**CLAMP** limits the result to [0, 1]. A NaN becomes +0 when DX10 clamp is set. When it is clear, the NaN passes through as the instruction made it: unquieted with IEEE off, quieted with IEEE on. IEEE doesn't change the clamp itself. −0 and every negative result give +0. +∞ and anything at or above 1 give 1.0. A positive denormal the instruction keeps is kept. The VOP3P clamp bit behaves the same way, on the f16 result for `mixlo` and `mixhi`.

**OMOD** does nothing at all when IEEE is set. That holds for every value, not only zeros. It also does nothing when f32 denormal results are kept (bit 5). Bit 4 doesn't matter. In every other mode, OMOD applies after the instruction's own rounding and flush, and before CLAMP. 0.75 `mul:2 clamp` is 1, and 2.0 `div:2 clamp` is 1.

- A zero result becomes +0, so −0 `mul:2` is +0. So does a denormal: `v_min_f32` returns one when it keeps denormal sources.
- A NaN or an infinity passes through unchanged. OMOD doesn't quiet a NaN.
- Any other value has its exponent adjusted exactly. A result that drops below the smallest normal becomes a zero of its sign: −MIN_NORMAL `div:2` is −0. OMOD is only active while results flush. An overflow follows the rounding field: MAX `mul:2` and 2^127 `mul:4` are +∞ under nearest even and toward +∞, and MAX toward zero and toward −∞. Scaling a 24-bit result by a power of two is exact until it leaves the normal range. So no input shows whether the result is rounded before it is scaled.

**Source modifiers** apply abs, then neg, before the instruction. `v_mul_legacy_f32` gives +0 for a zero source under every `neg` and `abs`. `v_fract_f32` gives `0x3f7fffff` where S0 − floor(S0) rounds to 1.0, such as for −2^-25 and −MIN_NORMAL. It gives +0 for −0, and `0xffc00000` for ±∞.

The tests require each of the model's four modifier rules (`FORM_RULES`), and hold it to every recorded hash.

### What this settles in the float forms check

[`check_float_forms_gpu.py`](../tools/check_float_forms_gpu.py) judges the translated side. Where the console's result is open, it accepts more than one candidate. The card's answer under MODE[7:0] = `0xc0`, for each setting of DX10 clamp (bit 8) and IEEE (bit 9):

| Candidate | `0x0c0` (DX10 clear, IEEE clear) | `0x1c0` (DX10 set, IEEE clear) | `0x2c0` (DX10 clear, IEEE set) | `0x3c0` (both set) |
| --- | --- | --- | --- | --- |
| CLAMP of a NaN, `clamped` ([line 188](../tools/check_float_forms_gpu.py#L188)) | NaN (first) | +0 (`NaN clamped to 0`) | NaN, quieted (first) | +0 (`NaN clamped to 0`) |
| OMOD of −0, `scaled` ([line 166](../tools/check_float_forms_gpu.py#L166)) | +0 (first) | +0 (first) | −0 (`OMOD kept -0`), and no other value is scaled: no candidate matches | as `0x2c0` |
| OMOD of a denormal (`denormal scaled`, [line 174](../tools/check_float_forms_gpu.py#L174)) | +0 (first) | +0 (first) | not scaled | not scaled |
| Sign of a clamped zero ([line 196](../tools/check_float_forms_gpu.py#L196)) | +0 | +0 | +0 | +0 |
| Sign of a legacy zero product, `legacy_product` ([line 116](../tools/check_float_forms_gpu.py#L116)) | +0 (first), with any `neg` or `abs` | +0 | +0 | +0 |
| Fraction rounded to 1.0, `fraction` ([line 141](../tools/check_float_forms_gpu.py#L141)) | `0x3f7fffff` (first) | same | same | same |
| Rounded twice, `fused_or_twice` ([line 130](../tools/check_float_forms_gpu.py#L130)) | once (first) | once | once | once |

The test runs the check's own models on the receipt's cases and requires exactly these answers. So the open question comes down to which of the four settings the console uses. DX10 clamp decides only a clamped NaN. IEEE decides OMOD. If the console sets IEEE, the check's OMOD models are wrong for every scaled value, not only for −0. Its docstring says the difference "only shows on a zero", and the card shows otherwise. Under `0xc0` no f32 result reaches OMOD as a denormal, because results flush first, so the `denormal scaled` candidate can't occur there.

The `KNOWN` entry the check once had for one host, `v_mul_legacy_f32 ... div:2` giving MAX for MAX × 2, was removed when the translator began applying OMOD as an exponent adjustment. The card gives +∞ under nearest even, the console's rounding. It gives MAX only when rounding toward zero or toward −∞.

### What the translator does today

- f32 VOP3 results ([`values.rs`](../tools/shader-compiler/src/hlsl/emitter/values.rs) `float_result`, lines 29 to 44) always apply `tb_omod`, then HLSL `saturate()`, whatever `tb_fp_mode` holds. The order is the card's. D3D defines `saturate()` of a NaN as 0, so CLAMP behaves as if DX10 clamp were set. OMOD behaves as if IEEE were clear. That makes MODE `0x1c0` the closest setting, with one difference: `tb_omod` ([`helper_code.rs`](../tools/shader-compiler/src/hlsl/text/helper_code.rs), line 134) returns a zero or denormal as a zero of its own sign. The card gives +0 there, so −0 `mul:2` differs if the host keeps the −0. Its overflow to infinity matches the card under nearest even, and its underflow to a signed zero matches too.
- `v_fma_mix*` with the clamp bit ([`vector_half.rs`](../tools/shader-compiler/src/hlsl/emitter/vector_half.rs), lines 40 to 42) uses `saturate()` as well, so it matches DX10 clamp set.
- f16 results go through `tb_half_output` ([`output.rs`](../tools/shader-compiler/src/hlsl/emitter/output.rs), lines 109 to 118). It reads `tb_fp_mode`: a NaN becomes 0 only with bit 8, and OMOD is off with bit 7 or 9, the f16 analogue of what the card does in f32. f16 wasn't measured here. Starting from `0xc0`, these clamps pass a NaN through while the f32 and mix clamps give 0. So the translator's f16 and f32 paths assume different DX10 clamp settings.

### Title evidence on bits 8 and 9

Nothing in the repository settles it. [`INSTRUCTIONS.md`](INSTRUCTIONS.md) counts `s_setreg_imm32_b32` in 28,190 of the 44,938 recorded shaders. No recorded shader uses `s_setreg_b32` or `s_getreg_b32`. The repository doesn't record which fields those writes set. The one write it names is in the ray tracing translation ([`continuation.rs`](../tools/shader-compiler/src/ray/continuation.rs), line 58): `hwreg(MODE, 2, 2)` set to 0, the f16 and f64 rounding field, not bits 8 or 9. The general translator already applies any MODE write to `tb_fp_mode` (mask `0x3ff`), so a shader that set bit 8 or 9 would be honored for the f16 paths but not for the f32 `saturate()` and `tb_omod` above. A survey of the fields that `s_setreg_imm32_b32` writes in the recorded shaders would show whether any of them touches bit 8 or 9. It wouldn't show the starting value.

## The approximate instructions

The ISA document gives `v_rcp_f32`, `v_rsq_f32`, `v_sqrt_f32`, `v_log_f32`, `v_exp_f32`, `v_sin_f32`, `v_cos_f32` and their f16 forms only a precision bound, so the card is the only source for their exact bits. [`approx.hip`](../tools/native_rdna2/approx.hip) and [`check_approx.py`](../tools/native_rdna2/check_approx.py) run them, `v_rcp_iflag_f32` and `v_ldexp_f32` the same way as the float family, under all 1,024 MODE values. [Receipt](../evidence/native-rdna2-approx.json) · [Test, no GPU](../tests/test_native_rdna2_approx.py)

The recorded shaders use every one of these f32 forms: `v_rcp_f32` in 31,124 of them, `v_rsq_f32` 29,630, `v_sqrt_f32` 26,727, `v_cos_f32` 22,517, `v_sin_f32` 21,688, `v_exp_f32` 16,953, `v_log_f32` 16,592 and `v_rcp_iflag_f32` 16,547 ([inventory](INSTRUCTIONS.md)). The f16 forms are rare: `v_rsq_f16` 202, `v_rcp_f16` 90, `v_exp_f16` 12, `v_sqrt_f16` 8, `v_sin_f16` and `v_cos_f16` 2 each. `v_log_f16` and `v_ldexp_f32` appear in none, and the translator has no `v_log_f16`. The gfx1030 assembler refuses `v_rcp_legacy_f32`, `v_rsq_legacy_f32`, `v_log_legacy_f32`, `v_exp_legacy_f32`, `v_rcp_clamp_f32` and `v_rsq_clamp_f32`. `v_frexp_mant_f32` and `v_frexp_exp_i32_f32` are already in the [f64 receipt](../evidence/native-rdna2-f64-modes.json), and the f16 frexp and ldexp forms in the [half receipt](../evidence/native-rdna2-half.json), so they were not run again.

Inputs ([`approx_inputs.py`](../tools/native_rdna2/approx_inputs.py)): 9,280 fixed f32 words (the float family's edges, more NaN payloads and denormals, every power of two from 2^-149 to 2^127 with its neighbors, the negatives of a quarter of them, 1 ± 32 units, exact squares and their neighbors, every integer and half-integer from -160 to 130 with neighbors and the exp thresholds, every sixteenth of a turn from -8 to 8 turns with neighbors, angles up to and beyond 2^24 and FLT_MAX of both signs, and 4,096 seeded random words). `v_ldexp_f32` gets 20 sources against every exponent from -300 to 300 and the integer extremes. The f16 forms get all 65,536 halves. Dense sweeps take every float of a range: [1, 2) for rcp, `rcp_iflag` and log (8,388,608 each), [1, 4) for rsq and sqrt, [0.5, 1) and [-1, -0.5) for exp, and [1/8, 1/2) turns for sin and cos (16,777,216 each). They run under every combination of the MODE bits that matter.

**A second witness through RADV.** [`vulkan_approx.py`](../tools/native_rdna2/vulkan_approx.py) runs the same inputs on the same card through GLSL compute shaders (RADV, Mesa 26.3.1), under the five SPIR-V float modes, and keeps what the driver emitted for each. Where the shader runs the instruction alone (`v_rcp_f32`, `v_rsq_f32`, `v_sqrt_f32`, `v_log_f32`, `v_exp_f32`, `v_ldexp_f32` and the f16 forms of the first five) every word is the ROCm route's under the MODE value the float mode gives (`0xc0`, `0xf0` or `0x00`), by hash: the fixed inputs, all 65,536 halves and the 67,108,864 lanes of the five dense sweeps. The driver multiplies an angle by 1/(2π) (`0x3e22f983`, `0x3118` in f16) before a sine or cosine, so those shaders are a `v_mul` and the instruction: the test feeds the model the rounded product, which reproduces every f16 word and holds every f32 word to the bound. Under `DenormPreserve` the driver multiplies a denormal source of `v_rcp_f32`, `v_rsq_f32`, `v_sqrt_f32` and `v_log_f32` by 2^24 and multiplies the result by a constant to undo it; those three-instruction sequences change results for denormal sources alone. For `log2` the constant is −24, so the driver's logarithm of a denormal is not one: 2^-149 gives 3000, not −149. No GLSL reaches `v_rcp_iflag_f32`. [Receipt](../evidence/native-rdna2-vulkan-approx.json) · [Test, no GPU](../tests/test_native_rdna2_vulkan_approx.py)

### MODE bits

| Instructions | Bits | Meaning |
| --- | --- | --- |
| `v_rcp_f32`, `v_rcp_iflag_f32`, `v_rsq_f32`, `v_sqrt_f32`, `v_log_f32`, `v_exp_f32`, `v_cos_f32` | `0x200` | IEEE only. Rounding and the f32 denormal controls change nothing: denormal sources read as zeros of their sign and results below the smallest normal become zeros of their sign, whatever MODE says |
| `v_sin_f32` | `0x230` | IEEE, and the f32 denormal controls: it keeps a denormal source or result when MODE says so |
| `v_ldexp_f32` | `0x233` | as `v_mul_f32` |
| `v_rcp_f16`, `v_sin_f16` | `0x2c0` | IEEE, f16 denormal sources and results kept |
| `v_rsq_f16`, `v_sqrt_f16`, `v_log_f16` | `0x240` | IEEE, f16 denormal sources kept; no result of theirs is denormal |
| `v_exp_f16` | `0x280` | IEEE, f16 denormal results kept; a denormal source gives 1.0 either way |
| `v_cos_f16` | `0x200` | IEEE only |

IEEE does what it does for the float family: with it clear a NaN source, signaling or not, comes back as it is; with it set it is quieted. No instruction here reads the rounding field. The f16 forms keep the high half of the destination.

### Exact or not

**The f16 forms are correctly rounded.** `v_rcp_f16`, `v_rsq_f16`, `v_sqrt_f16`, `v_log_f16` and `v_exp_f16` give the correctly rounded f16 (nearest even) for every one of the 65,536 halves. `v_sin_f16` and `v_cos_f16` give the f16 nearest the card's own `v_sin_f32` and `v_cos_f32` of the same angle, which is correctly rounded except for 14 and 4 halves whose exact value lies within 2^-12 of a unit of a midpoint ([`SINE_F16_MISSES`](../tools/native_rdna2/rdna2_float.py)). The model reproduces every recorded f16 word under every combination of the MODE bits that matter.

**`v_ldexp_f32` is exact**: the source times 2^S1, rounded and flushed as MODE says, like a product.

**The f32 forms are not correctly rounded, and match no simple model.** Each result depends only on the significand of the source (and the parity of its exponent for rsq and sqrt), so the dense sweeps of one or two binades fix every normal source whose result is normal. Over the sweeps:

| Instruction | Lanes | Correctly rounded | One unit below | One unit above | Error range (ulp of the exact value) | Mean \|error\| |
| --- | ---: | ---: | ---: | ---: | --- | ---: |
| `v_rcp_f32` ([1, 2)) | 8,388,608 | 7,490,933 (89.3%) | 761,701 | 135,974 | −0.833 to +0.882 | 0.267 |
| `v_rsq_f32` ([1, 4)) | 16,777,216 | 14,925,661 (89.0%) | 1,641,595 | 209,960 | −0.864 to +0.821 | 0.268 |
| `v_sqrt_f32` ([1, 4)) | 16,777,216 | 14,241,764 (84.9%) | 2,534,470 | 982 | −0.924 to +0.550 | 0.280 |
| `v_log_f32` ([1, 2)) | 8,388,608 | 6,435,138 (76.7%) | 1,823,302 | 130,168 | −0.998 to +0.971 | 0.328 |
| `v_exp_f32` (±[0.5, 1)) | 16,777,216 | 16,045,857 (95.6%) | 577,997 | 153,362 | −0.783 to +0.739 | 0.254 |

"Below" and "above" are in magnitude. Every one of these results, and every result on the fixed inputs, is one of the two floats either side of the exact value: the five are faithfully rounded, never more than one unit from the correctly rounded word. The errors are two-sided, but `v_sqrt_f32` is almost always low. `v_rcp_iflag_f32` gave the words of `v_rcp_f32` for every input, sweeps included.

`v_sin_f32` and `v_cos_f32` are within 2^-22.9 of the exact value over their sweeps and the fixed inputs, an absolute bound: in units of the result they are off by up to 9.8 near a zero crossing, and 48% and 36% of the sweep are correctly rounded. For a tiny angle `v_sin_f32` gives the angle times `0x40c90fd5` (6.2831826), six units below 2π rounded to f32.

Tests that found no model: rsq is not `v_rcp_f32` of `v_sqrt_f32` (68% agree), nor sqrt `v_rcp_f32` of rsq (66%) or the source times rsq (70%). A quadratic fitted to each of the 128 pieces of [1, 2) leaves `v_rcp_f32` up to 0.93 units off, where the exact reciprocal fits within 0.38, so whatever table and polynomial the card uses truncates along the way. [`rdna2_float.approx()`](../tools/native_rdna2/rdna2_float.py) therefore gives the card's word only where it is fixed, and `within()` holds the rest to the bound above. Both hold for every recorded word. The receipt keeps a hash of each sweep under each combination of the MODE bits, and the words of 1,920 of the fixed inputs (edges, powers of two, values around 1, turns and large angles) under MODE `0xc0`.

### Special cases

Under every MODE value (denormal sources of the f32 forms other than `v_sin_f32` read as zeros of their sign first):

| Source | rcp | rsq | sqrt | log | exp | sin | cos |
| --- | --- | --- | --- | --- | --- | --- | --- |
| +0 | +∞ | +∞ | +0 | −∞ | 1 | +0 | 1 |
| −0 | −∞ | −∞ | −0 | −∞ | 1 | −0 | 1 |
| +∞ | +0 | +0 | +∞ | +∞ | +∞ | `0xffc00000` | `0xffc00000` |
| −∞ | −0 | `0xffc00000` | `0xffc00000` | `0xffc00000` | +0 | `0xffc00000` | `0xffc00000` |
| negative | | `0xffc00000` | `0xffc00000` | `0xffc00000` | | | |

- A result below 2^-126 is a zero of its sign: rcp(FLT_MAX) is +0, exp(−127) is +0 while exp(−126) is 2^-126, sqrt and rsq of a denormal are 0 and ∞, and log of one is −∞.
- Exact results come out exact: rcp, rsq and sqrt of powers of two (rsq and sqrt of even powers), log of powers of two, exp of integers from −126 to 127; exp of 128 or more is +∞.
- `v_rcp_iflag_f32` is `v_rcp_f32`, bit for bit, on every input recorded. The difference the ISA describes, which exception flags it raises, isn't visible in the result.

**Angles are in turns.** sin(1/4) is 1 and cos(1/2) is −1. The fraction of the angle is taken exactly at every magnitude: no 256-turn limit shows on this card, every integer angle recorded, up to FLT_MAX, gives sin +0 and cos 1, and sin(1,000,000.25) is 1. `v_sin_f32` is odd and `v_cos_f32` even bit for bit, and cos(t) is sin(t + 1/4) wherever that sum is exact. A zero result is +0 whatever the sign of the angle (sin(−1) and sin(−1/2) are +0) unless the source is −0 or a flushed negative denormal. sin(1/8) is `0x3f3504f4` and sin(3/8) `0x3f3504f3`: the card does not mirror the quarter turn.

### What the translator does

What it emits ([`vector.rs`](../tools/shader-compiler/src/hlsl/emitter/vector.rs), lines 599 to 611; f16 at lines 242 to 277) and where an exact IEEE-754 host computing that HLSL must differ from the card, with f32 operations correctly rounded:

| Instruction | Emitted | Inputs where the result must differ |
| --- | --- | --- |
| `v_rcp_f32`, `v_rcp_iflag_f32` | `1.0 / x` | Wherever the card is not correctly rounded (10.7% of [1, 2)), by one unit: rcp(3) is `0x3eaaaaaa` on the card, `0x3eaaaaab` correctly rounded. A host that keeps denormals also gives rcp(`0x007fffff`) = `0x7e800001`, where the card gives +∞, and rcp(FLT_MAX) = `0x00200000`, where it gives +0 |
| `v_rsq_f32` | `rsqrt(x)` | Where the card is not correctly rounded, by one unit. With denormals kept: rsq(`0x00000001`) is 2^74.5, `0x64b504f3`, on the host and +∞ on the card; rsq of a negative denormal is NaN on the host and −∞ on the card |
| `v_sqrt_f32` | `sqrt(x)` | 15.1% of [1, 4), by one unit. With denormals kept: sqrt(`0x00000001`) is `0x1a3504f3` on the host and +0 on the card; sqrt(`0x807fffff`) is NaN on the host and −0 on the card |
| `v_log_f32` | `tb_log2(x)` ([`helper_code.rs`](../tools/shader-compiler/src/hlsl/text/helper_code.rs), line 34) | Its series between 0.75 and 1.5 is computed in f32: log2(`0x3f7fffff`) is `0xb3b8aa3b`, the card `0xb3b8aa3c`; log2(`0x3f400001`) is `0xbed47fc6`, the card `0xbed47fc8`. With denormals kept, log2 of a denormal is finite on the host and −∞ on the card |
| `v_exp_f32` | `exp2(x)` | Where the card is not correctly rounded; with denormals kept, exp(−127) is 2^-127 on the host and +0 on the card |
| `v_sin_f32`, `v_cos_f32` | `sin((x - round(x)) * 6.28318530718)` | sin(−0) is +0, the card −0. sin(1/2) is `0xb3bbbd2e` (−8.7 × 10^-8) and sin(−1/2) `0x33bbbd2e`, cos(1/4) and cos(3/4) `0xb33bbd2e`; the card gives +0 for all four. For a tiny angle the host's slope is 2π rounded, `0x40c90fdb`, six units above the card's: sin(2^-20) is `0x36c90fdb`, the card `0x36c90fd5`. sin(1/8) is `0x3f3504f3`, the card `0x3f3504f4` |
| `v_exp_f16` | `exp2(a)` in f32, then rounded to f16 | Rounding twice: exp(`0x11c5`) gives the f32 `0x3f801000`, a tie that rounds to `0x3c00`; the card gives `0x3c01` |
| `v_rcp_f16`, `v_sqrt_f16`, `v_rsq_f16` | `1.0 / a`, `sqrt(a)`, `rsqrt(a)` in f32, rounded to f16 | None, if the host's f32 result is correctly rounded: rounding it again to f16 gives the card's word for every half |
| `v_sin_f16`, `v_cos_f16` | `tb_trig_f16` (line 103), the host's `sin` rounded to f16 | Where the card misses: sin(`0x10d4`) is `0x1b95` correctly rounded and `0x1b96` on the card, and the other 17 of `SINE_F16_MISSES` |

Real hosts add their own error: `rsqrt`, `exp2`, `log2`, `sin` and `cos` are approximations in D3D, and a division may be one too. The table is a lower bound of the difference. Whether the host keeps f32 denormals is its own choice; MODE `0xc0` flushes them, and the card's approximate instructions flush them under every MODE.

The ray tracing translation ([`alu.rs`](../tools/shader-compiler/src/ray/alu.rs), lines 550 to 559) writes `rcp`, `rsqrt`, `sqrt`, `log2` and `exp2` directly, and sine and cosine as `sin(x * 6.283185307179586f)` without dropping whole turns, so a large angle loses its fraction there: the main translator fixed that in 2a22586 after NVIDIA gave NaN for the sine of FLT_MAX.

### The ALU check's tolerances

[`check_basic_alu_gpu.py`](../tools/check_basic_alu_gpu.py) allows each approximate f32 instruction an error against the correctly rounded result: 1 unit for rcp, `rcp_iflag`, rsq and sqrt (lines 562, 582 to 605), 4 for log and exp (lines 565 and 566), and an absolute 2^-20 for sine and cosine (`TRIG_ERROR`, line 560). The f16 forms get 1 unit and sine and cosine 2^-9 (lines 756 to 799).

- The 1-unit bounds are as tight as they can be: the card is up to one unit from the correctly rounded word.
- The 4-unit bounds for log and exp, and the trigonometric bound, are looser than the card needs: it stays within one unit, and within 2^-22.9 for sine and cosine, eight times tighter. The comment at line 563 says the extra room is for the hosts' own functions, not the console.
- The f16 bounds are looser than needed: the card is correctly rounded but for 18 sine and cosine halves.
- On the card's words for the receipt's fixed subset under MODE `0xc0`, the models reject only denormal sources: 10 for rcp (the denormals whose reciprocal IEEE-754 gives as finite), and all 81 nonzero denormals of either sign for rsq, sqrt and log, where they compute from the denormal and the card reads a zero. That is the `Float` limit described [above](#the-alu-checks-models). The check's inputs hold no denormal, so it never meets these.
- The f16 models accept every word the card gives.

## The starting MODE

The translator starts every program with MODE = `0xc0` ([`output.rs`](../tools/shader-compiler/src/hlsl/emitter/output.rs), where it declares `tb_fp_mode`). That value comes from the title: every ProjectScarlett stage descriptor sampled holds `0xc0` at offset 0x44 ([#333](https://github.com/brcly/TuxBox/issues/333), and the note at the top of [`check_float_forms_gpu.py`](../tools/check_float_forms_gpu.py)). It covers MODE[7:0], the rounding and denormal fields. Nothing shows what the console sets in bits 8 and 9, DX10 clamp and IEEE.

On this card `0xc0` is exactly RADV's default compute mode. The ROCm receipts hold the results under every combination of the bits that matter, bits 8 and 9 included. A later answer for those bits can be checked against them, and [CLAMP and OMOD](#what-this-settles-in-the-float-forms-check) lists what each answer would mean.

A lead, not checked: on desktop RDNA 2 a wave's starting MODE comes from its program's `PGM_RSRC1` register. `FLOAT_MODE` is bits 19:12 of that register, `DX10_CLAMP` bit 21 and `IEEE_MODE` bit 23. If the console's stage descriptor keeps a word like it near offset 0x44, the two unknown bits may already be in the sampled descriptors.
