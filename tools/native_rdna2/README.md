# Native RDNA2 reference checks

These files run single RDNA2 instructions natively on a gfx1030 GPU (RX 6800/6900/6950 series), or another RDNA2 card told to report itself as one, so a reference model can be compared with the hardware itself instead of only with the ISA documentation or LLVM.

`kernels.hip` has one kernel per instruction. Each lane reads a synthetic input record, writes MODE[9:0] with `s_setreg_b32`, executes the instruction and stores the result. `host.c` loads the code object through the HSA runtime and runs a kernel once for each MODE value. It does not use the HIP runtime, because some packaged HIP runtimes fault while loading code objects.

`check_model.py` runs every instruction under all 1024 MODE values and works out which MODE bits change any result. It then compares the reference model of `tools/check_f64_modes_gpu.py` on every combination of those bits:

```
python tools/native_rdna2/check_model.py --work build/native-rdna2 --output build/native-rdna2.json
```

It needs ROCm (`hipcc`, `clang-offload-bundler` and `libhsa-runtime64`), by default under `/opt/rocm`. [Example receipt](../../evidence/native-rdna2-f64-modes.json)

`sad.hip` and `check_sad.py` do the same for the byte SAD forms (`v_msad_u8`, `v_qsad_pk_u16_u8`, `v_mqsad_pk_u16_u8`, `v_mqsad_u32_u8`). They compare the model of `tools/check_byte_sad_gpu.py` under MODE 0 and 0x3ff:

```
python tools/native_rdna2/check_sad.py --work build/native-rdna2-sad --output build/native-rdna2-sad.json
```

[Example receipt](../../evidence/native-rdna2-byte-sad.json)

`half.hip` and `check_half.py` do the same for the f16 frexp and ldexp forms and the normalized 16-bit packs, against the model of `tools/check_half_exact_gpu.py`:

```
python tools/native_rdna2/check_half.py --work build/native-rdna2-half --output build/native-rdna2-half.json
```

[Example receipt](../../evidence/native-rdna2-half.json)

`float.hip` and `check_float.py` do the same for the float arithmetic family: `v_add_f32` to `v_cvt_u32_f32`, the mixed and packed f16 multiply-adds, and the DX9 forms gfx1030 assembles (`v_mul_legacy_f32`, `v_fmac_legacy_f32`, `v_fma_legacy_f32`). Its inputs are those of the Vulkan receipt below, so the two routes can be compared. It compares `rdna2_float.py`, the exact model of `ieee_float.py` plus the card's documented departures, on every combination of the MODE bits that matter, and keeps a hash of each combination's results and the words under MODE 0xc0, so `tests/test_native_rdna2_float.py` can check them without a GPU:

```
python tools/native_rdna2/check_float.py --work build/native-rdna2-float --output build/native-rdna2-float.json
```

[Example receipt](../../evidence/native-rdna2-float.json) · [What it found](../../docs/CONSOLE_REFERENCE.md)

`float_forms.hip` and `check_float_forms.py` do the same for the VOP3 result and source modifiers: CLAMP, the output modifiers `mul:2`, `mul:4` and `div:2` alone and with CLAMP, abs and neg, and the VOP3P clamp bit of the mixed multiply-adds. They reuse `check_float.py`'s runner, over its inputs plus lanes aimed at the modifiers. The model is `rdna2_float.form()`. The receipt keeps, for each form, the MODE bits that matter, hashes and a few cases under MODE `0xc0` with each value of DX10 clamp and IEEE. `tests/test_native_rdna2_float_forms.py` checks the model against it without a GPU:

```
python tools/native_rdna2/check_float_forms.py --work build/native-rdna2-float-forms --output build/native-rdna2-float-forms.json
```

[Example receipt](../../evidence/native-rdna2-float-forms.json) · [What it found](../../docs/CONSOLE_REFERENCE.md#clamp-and-omod)

`host.c` looks for a gfx1030 agent. Other RDNA2 parts (gfx1031 to gfx1036, such as the RX 6700 XT) have the same instruction set, and HSA reports them as gfx1030 when `HSA_OVERRIDE_GFX_VERSION=10.3.0` is set. `check_float.py` and `check_float_forms.py` read each GPU's `gfx_target_version` from `/sys/class/kfd/kfd/topology/nodes` and set it for their runs when no gfx1030 is present, and the receipt says so. Set it yourself for the other scripts.

`vulkan_float.py` takes another route, which needs no ROCm: GLSL compute shaders compiled by the card's Vulkan driver (RADV), run by the headless runner `vulkan.c`, for the float arithmetic family under each SPIR-V float mode. It refuses to record unless the driver's disassembly holds the instruction, and saves the raw output words, which `tests/test_native_rdna2_vulkan.py` compares with an exact IEEE-754 model and with the models of `tools/check_basic_alu_gpu.py`, with no GPU:

```
python tools/native_rdna2/vulkan_float.py verify
```

[Receipt](../../evidence/native-rdna2-vulkan-float.json). It is a second, independent witness for the same family: the instructions as the driver's own compiler emits them, under the float modes a Vulkan shader can ask for.
