use crate::{ShaderExtract, Stage};

fn vop3(op: u32, vdst: u8, s0: u32, s1: u32, s2: u32) -> [u32; 2] {
    [0xd400_0000 | ((op & 0x3ff) << 16) | u32::from(vdst), (s0 & 511) | ((s1 & 511) << 9) | ((s2 & 511) << 18)]
}

fn translate_compute(words: &[u32]) -> String {
    let mut isa: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    isa.extend_from_slice(&0xbf81_0000u32.to_le_bytes()); // s_endpgm
    let ex = ShaderExtract {
        flat_inputs: Vec::new(),
        flat_outputs: Vec::new(),
        half_inputs: Vec::new(),
        stage: Stage::Compute,
        shader_model: (6, 0),
        required_features: None,
        bitcode_stripped: true,
        fspx_config: None,
        ps09_pixel_inputs: None,
        fssm: Vec::new(),
        entry: Some("main".into()),
        isa_data: isa.clone(),
        isa,
        isa_offset_in_fssm: 0,
        psv_threads: Some([64, 1, 1]),
        isa_preamble: [0, 64, 1, 1],
        has_input_sig: false,
        has_output_sig: false,
        has_psv0: false,
        has_root_sig: false,
        input_sig: Vec::new(),
        output_sig: Vec::new(),
        resources: Vec::new(),
        gs_info: None,
        mesh_info: None,
        primitive_sig: Vec::new(),
        root_sig: None,
    };
    crate::hlsl::translate(&ex).expect("FP64 arith shader should translate").hlsl
}

#[test]
fn soft_fp64_arith_and_div_helpers_translate() {
    let mut words = Vec::new();
    // VOP1 f64 unary: v_rcp_f64 v[10:11], v[2:3] (op 47), v_rsq_f64 (49), v_sqrt_f64 (52)
    words.push(0x7e00_0000 | (10 << 17) | (47 << 9) | 258);
    words.push(0x7e00_0000 | (12 << 17) | (49 << 9) | 258);
    words.push(0x7e00_0000 | (14 << 17) | (52 << 9) | 258);
    // VOP3: v_add_f64 (356), v_mul_f64 (357), v_fma_f64 (332)
    words.extend_from_slice(&vop3(356, 16, 258, 260, 0));
    words.extend_from_slice(&vop3(357, 18, 258, 260, 0));
    words.extend_from_slice(&vop3(332, 20, 258, 260, 262));
    // VOP3 div / trig ops with VOP3B sdst = vcc_lo (106 << 8) for div_scale
    let mut ds32 = vop3(365, 22, 258, 259, 260);
    ds32[0] |= 106 << 8;
    words.extend_from_slice(&ds32);
    let mut ds64 = vop3(366, 24, 258, 260, 262);
    ds64[0] |= 106 << 8;
    words.extend_from_slice(&ds64);
    words.extend_from_slice(&vop3(367, 26, 258, 259, 260)); // v_div_fmas_f32
    words.extend_from_slice(&vop3(368, 28, 258, 260, 262)); // v_div_fmas_f64
    words.extend_from_slice(&vop3(351, 30, 258, 259, 260)); // v_div_fixup_f32
    words.extend_from_slice(&vop3(352, 32, 258, 260, 262)); // v_div_fixup_f64
    words.extend_from_slice(&vop3(863, 34, 258, 259, 260)); // v_div_fixup_f16
    words.extend_from_slice(&vop3(372, 36, 258, 260, 0)); // v_trig_preop_f64

    let hlsl = translate_compute(&words);
    assert!(hlsl.contains("tb_f64_rcp("), "{hlsl}");
    assert!(hlsl.contains("tb_f64_rsq("), "{hlsl}");
    assert!(hlsl.contains("tb_f64_sqrt_bits("), "{hlsl}");
    assert!(hlsl.contains("tb_f64_add("), "{hlsl}");
    assert!(hlsl.contains("tb_f64_mul("), "{hlsl}");
    assert!(hlsl.contains("tb_f64_fma("), "{hlsl}");
    assert!(hlsl.contains("tb_div_scale_f32("), "{hlsl}");
    assert!(hlsl.contains("tb_div_scale_f64("), "{hlsl}");
    assert!(hlsl.contains("tb_div_fmas_f32("), "{hlsl}");
    assert!(hlsl.contains("tb_div_fmas_f64("), "{hlsl}");
    assert!(hlsl.contains("tb_div_fixup_f32("), "{hlsl}");
    assert!(hlsl.contains("tb_div_fixup_f64("), "{hlsl}");
    assert!(hlsl.contains("tb_div_fixup_f16("), "{hlsl}");
    assert!(hlsl.contains("tb_trig_preop_f64("), "{hlsl}");
    assert!(hlsl.contains("vcc_lo ="), "{hlsl}");
}

/// DXC's late inlining leaves a vector that is assigned on several paths as a
/// vector merge, which its validator refuses. The unpack helper is inlined
/// into every soft FP64 operation, so it joins two scalars instead.
#[test]
fn unpack_assigns_its_significand_once_from_scalars() {
    let hlsl = translate_compute(&vop3(356, 16, 258, 260, 0)); // v_add_f64
    let start = hlsl.find("void tb_f64_unpack(").expect("the helper is emitted");
    let body = &hlsl[start..start + hlsl[start..].find("\n}\n").expect("the helper ends")];
    assert_eq!(body.matches("sig = ").count(), 1, "{body}");
    assert!(body.contains("sig = uint2(low, high);"), "{body}");
    assert!(!body.contains("return;"), "an early return makes the out vector a merge again: {body}");
}

/// Native RDNA2 execution (tools/native_rdna2/check_translated.py) settled
/// these: V_DIV_FMAS scales by 2^±128 (f64) or 2^±64 (f32) by the exponent of
/// S2, the f64 form before its one rounding and keeping denormal sources; the fixup forms quiet a NaN
/// source only under MODE.IEEE; V_TRIG_PREOP_F64 flushes a denormal result
/// unless MODE allows f64 output denormals; a f16 dot product's NaN is quiet.
#[test]
fn division_steps_follow_the_measured_mode_rules() {
    let mut words = Vec::new();
    words.extend_from_slice(&vop3(367, 26, 258, 259, 260)); // v_div_fmas_f32
    words.extend_from_slice(&vop3(368, 28, 258, 260, 262)); // v_div_fmas_f64
    words.extend_from_slice(&vop3(351, 30, 258, 259, 260)); // v_div_fixup_f32
    words.extend_from_slice(&vop3(352, 32, 258, 260, 262)); // v_div_fixup_f64
    words.extend_from_slice(&vop3(863, 34, 258, 259, 260)); // v_div_fixup_f16
    words.extend_from_slice(&vop3(372, 36, 258, 260, 0)); // v_trig_preop_f64
    words.push(0x0400_0000 | (3 << 17) | (2 << 9) | 257); // v_dot2c_f32_f16 v3, v1, v2
    let hlsl = translate_compute(&words);
    assert!(hlsl.contains("tb_f64_fma_scaled(s0, s1, s2, k, mode | 0x40u)"), "{hlsl}");
    assert!(hlsl.contains(">= 1024u ? 128 : -128"), "{hlsl}");
    assert!(hlsl.contains(">= 128u ? 18446744073709551616.0 : 5.42101086242752217e-20"), "{hlsl}");
    assert!(!hlsl.contains("tb_f64_ldexp(r, 64, mode)"), "{hlsl}");
    assert!(hlsl.contains("tb_div_fixup_f32(v2, v3, v4, 0xc0u)"), "{hlsl}");
    assert!(hlsl.contains("((v4) & 0xffffu), 0xc0u)"), "{hlsl}");
    assert!(hlsl.contains("tb_div_fixup_f64(uint2(v2, v3), uint2(v4, v5), uint2(v6, v7), 0xc0u)"), "{hlsl}");
    assert!(hlsl.contains("uint quiet = (mode & 0x200u) != 0u ? 0x400000u : 0u;"), "{hlsl}");
    assert!(hlsl.contains("uint quiet = (mode & 0x200u) != 0u ? 0x200u : 0u;"), "{hlsl}");
    assert!(hlsl.contains("return tb_f64_qnan(s2, mode);"), "{hlsl}");
    assert!(!hlsl.contains("s2 | 0x200u") && !hlsl.contains("s2 | 0x400000u"), "{hlsl}");
    assert!(hlsl.contains("0x40u | (mode & 0x80u)"), "{hlsl}");
    assert!(hlsl.contains("tb_trig_preop_f64(uint2(v2, v3), v4, 0xc0u)"), "{hlsl}");
    assert!(hlsl.contains("? r | 0x400000u : r;"), "{hlsl}");
}
