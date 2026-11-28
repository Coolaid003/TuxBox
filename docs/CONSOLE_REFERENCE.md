# Console reference

Roadmap task [T5](ROADMAP.md#stage-a-know-what-is-correct): run the console's instructions natively on an RDNA 2 desktop card and compare. The first family recorded is float arithmetic.

## What it is, and what it is not

[`tools/native_rdna2/vulkan_float.py`](../tools/native_rdna2/vulkan_float.py) compiles one small GLSL compute shader per instruction, runs it through the card's Vulkan driver with [a headless runner](../tools/native_rdna2/vulkan.c) and saves the raw words the card wrote. It reads the driver's disassembly (`RADV_DEBUG=shaders`) and refuses to record unless the instruction it is after is there, so each result comes from that instruction on RDNA 2 hardware.

It is not the console:

- **The driver picks the instructions.** These are the forms Mesa's ACO compiler emits from GLSL, such as `v_fmac_f32_e32 v4, v2, v3`. A console shader may use the same instruction with other modifiers, operand kinds or neighbors.
- **The driver sets the float mode.** The SPIR-V execution modes below are all a Vulkan shader can ask for. The console's starting MODE register is [an open question](#the-float-mode-question).
- **One card, one driver.** The receipt is from an RX 6700 XT (Navi 22) on RADV in Mesa 26.3.1, in 64-lane waves.
- **The same card and driver run the translated shaders** when the [translator checks](../tools/check_translator_gpu.py) run on it under Proton. Native and translated results that agree are two routes through one driver agreeing, not proof of what a console computes.

[`check_model.py`](../tools/native_rdna2/README.md) and its siblings go further for the instructions they cover: they set MODE themselves with `s_setreg_b32` through ROCm, under all 1,024 values.

## Regenerating

It needs Linux, an RDNA 2 card on RADV, `glslc`, `spirv-dis`, `spirv-as`, a C compiler and the Vulkan headers. A missing tool or card is reported as `SKIP` and nothing is written.

```sh
python tools/native_rdna2/vulkan_float.py verify            # run again and compare bit for bit
python tools/native_rdna2/vulkan_float.py record --replace  # rewrite the receipt
python -m unittest tests.test_native_rdna2_vulkan           # compare with the models; no GPU
python -m tests.test_native_rdna2_vulkan --table            # the table below
```

The card is chosen by its PCI device ID, which must be in Navi 21 to 24 (`0x73a0`-`0x73ff`, `0x7420`-`0x743f`) or one of five RDNA 2 APUs. `--not-rdna2` records another card, and the receipt says so. `--device N` picks a Vulkan device and `--only NAME` one instruction.

The [receipt](../evidence/native-rdna2-vulkan-float.json) holds the card, driver and version, the Vulkan float controls the driver offers, the wave size `gl_SubgroupSize` reported, and for each instruction and mode its GLSL, the float instructions in the compiled program, the target's disassembly line and the output words. A mode whose words equal an earlier mode's says so instead of repeating them. The inputs are fixed: 28 f32 edge values against each other (signed zeros, denormals, the smallest and largest normals, infinities, quiet and signaling NaNs with payloads, ties and integer limits), 36 chosen triples where a fused multiply-add differs from a separate one or a result is tiny, then a seeded random block. The f16 instructions get the edge values of `check_half_exact_gpu.py` in both halves. Three runs of `verify` reproduced every recorded bit.

## Instructions

All seventeen the task named came out of ACO from plain GLSL, in every mode: `v_fmac_f32` (`fma`), `v_fma_f32` (`fma` with the addend used again, so it can't be overwritten), `v_fma_mix_f32` (`fma` of a widened f16), `v_fma_mixlo_f16` (`fma` rounded to f16), `v_pk_fmac_f16` (`fma` of `f16vec2`), `v_mul_f32`, `v_add_f32`, `v_sub_f32`, `v_min_f32`, `v_max_f32`, `v_rndne_f32` (`roundEven`), `v_trunc_f32`, `v_floor_f32`, `v_ceil_f32`, `v_cvt_f32_i32`, `v_cvt_i32_f32` and `v_cvt_u32_f32`.

## Float modes

| Mode | Execution modes added | What changed |
| --- | --- | --- |
| `default` | none | f32 denormals flushed, f16 denormals kept |
| `denorm-preserve` | `DenormPreserve` 32 and 16 | f32 denormals kept |
| `denorm-flush` | `DenormFlushToZero` 32 and 16 | f16 denormals flushed too; f32 results as `default` |
| `rte` | `RoundingModeRTE` 32 and 16 | nothing |
| `signed-zero-inf-nan` | `SignedZeroInfNanPreserve` 32 and 16 | nothing |

## What matched and what did not

[The test](../tests/test_native_rdna2_vulkan.py) compares every result with an exact IEEE-754 model, [`ieee_float.py`](../tools/native_rdna2/ieee_float.py): fractions rounded once, to nearest even, denormals kept. Where IEEE-754 leaves a choice open the model makes one, and states it: the first NaN source quieted, the positive quiet NaN for an invalid operation, IEEE 754-2019 `minimumNumber` and `maximumNumber`, and saturating float to integer conversion with NaN as 0.

Every result that disagrees is explained by five rules, and the test requires exactly these rules and the number of results each accounts for:

| Rule | What the card does |
| --- | --- |
| flush | In a mode that flushes a width, its denormal sources read as zeros of their sign, and a result that is tiny after rounding (below the smallest normal once rounded with an unbounded exponent) becomes a zero of its sign |
| nan-kept | A NaN source comes back as it is: signaling NaNs are not quieted. `v_fma_mixlo_f16` does quiet the NaN it converts to f16 |
| invalid-negative | An invalid operation such as 0 × ∞ or ∞ − ∞ gives the negative quiet NaN, `0xffc00000`, or `0xfe00` in f16 |
| invalid-first | 0 × ∞ in a multiply-add gives that NaN even when the addend is a NaN |
| sub-negates | `v_sub_f32` negates its second source, NaN included, and adds |

Results each rule explains, in the default mode and with denormals preserved (default / preserve), out of 1,024 lanes for f32 sources and 768 for f16:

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

Everything else matched the model bit for bit: every rounding of a finite result, every zero sign, the three conversions on all inputs, the f16 forms, and `v_min_f32` and `v_max_f32`, which ignore a NaN of either kind and order −0 below +0. The NaN results agree with MODE.IEEE clear, the setting the translator assumes; the driver's MODE value is not printed, so this is an inference.

## The ALU check's models

The [ALU check](../tools/check_basic_alu_gpu.py) judges the translated side with models of its own. On these results they reject 250 results in the default mode and none with denormals preserved. The test requires each rejection to be one the flush rule explains:

- `Float` lets a denormal *result* be flushed, but its models compute from the denormal *sources*. A mode that flushes sources gives `v_ceil_f32(0x00000001)` = +0, where the model wants 1.0. `v_floor_f32`, `v_mul_f32`, `v_add_f32`, `v_sub_f32` and the multiply-adds behave alike with a denormal f32 source.
- `Float` lets a result flush only if IEEE-754 rounds it to a denormal, so it rejects the tie above that the card flushes.
- The check's float edge values (`FLOAT_EDGE`) hold no f32 denormal and its random values lie between 2^-30 and 2^30, so it never feeds a denormal to these instructions and can't see either point.

They also accept more than the card does: any NaN for a NaN, either zero from `v_min_f32` and `v_max_f32`, and a multiply-add rounded twice (`multiply_add`), which the translator relies on because it writes `v_fma_f32` as HLSL `mad`.

## Replaying the inputs on the translated side

The ALU check draws its lanes inside `main()` from one generator shared by every dispatch, so the lanes depend on which instructions the translator accepts and on their order. It can't replay this receipt's lanes as it stands; that needs the lane generator split out, or a mode that reads lanes from the receipt.

## The float mode question

The translator starts every program with MODE = `0xc0` ([`output.rs`](../tools/shader-compiler/src/hlsl/emitter/output.rs), where it declares `tb_fp_mode`): round to nearest even, f32 denormals flushed, f16 and f64 denormals kept, IEEE and DX10 clamp off. RADV's default compute mode matches that for f32 and f16 denormals, and the NaN results agree with IEEE off. Nothing in the repository measures the console's starting MODE. Both the default and denormal-preserving results are recorded, so either answer can be checked against them.
