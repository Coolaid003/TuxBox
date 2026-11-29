//! Unit tests for newly covered RDNA 2 ALU, dot-product, permute, and relative-move instructions.

use crate::hlsl::translate;
use crate::{ShaderExtract, Stage};

fn compute(words: &[u32]) -> ShaderExtract {
    let mut isa: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    isa.extend_from_slice(&0xbf81_0000u32.to_le_bytes()); // s_endpgm
    ShaderExtract {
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
        psv_threads: None,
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
    }
}

#[test]
fn packed_dot_products_translate_across_all_types_and_clamp() {
    // v_dot2c_f32_f16 v3, v1, v2
    let hlsl = translate(&compute(&[0x0406_0501])).unwrap().hlsl;
    assert!(hlsl.contains("tb_dot2_f16(v1, v2, v3)"), "{hlsl}");

    // v_dot2_f32_f16 v3, v1, v2, v4 (default op_sel_hi = 3)
    let hlsl = translate(&compute(&[0xcc13_4003, 0x1c12_0501])).unwrap().hlsl;
    assert!(hlsl.contains("tb_dot2_f16(v1, v2, v4)"), "{hlsl}");

    // v_dot2_f32_f16 v3, v1, v2, v4 neg_lo:[1,0,1] neg_hi:[0,1,0] clamp
    let hlsl = translate(&compute(&[0xcc13_c203, 0xbc12_0501])).unwrap().hlsl;
    assert!(hlsl.contains("saturate(") && hlsl.contains("(-f16tof32"), "{hlsl}");

    // v_dot2_i32_i16 v3, v1, v2, v4; v_dot2_u32_u16 v3, v1, v2, v4 clamp
    let hlsl = translate(&compute(&[0xcc14_4003, 0x1c12_0501])).unwrap().hlsl;
    assert!(hlsl.contains("tb_dot2_i16(v1, v2, v4, false)"), "{hlsl}");
    let hlsl = translate(&compute(&[0xcc15_c003, 0x1c12_0501])).unwrap().hlsl;
    assert!(hlsl.contains("tb_dot2_u16(v1, v2, v4, true)"), "{hlsl}");

    // v_dot4_i32_i8 clamp, v_dot4_u32_u8, v_dot8_i32_i4, v_dot8_u32_u4
    let hlsl = translate(&compute(&[0xcc16_c003, 0x1c12_0501])).unwrap().hlsl;
    assert!(hlsl.contains("tb_dot4_i8_sat(v1, v2, v4)"), "{hlsl}");
    let hlsl = translate(&compute(&[0xcc17_4003, 0x1c12_0501])).unwrap().hlsl;
    assert!(hlsl.contains("tb_dot4_u8(v1, v2, v4, false)"), "{hlsl}");
    let hlsl = translate(&compute(&[0xcc18_4003, 0x1c12_0501])).unwrap().hlsl;
    assert!(hlsl.contains("tb_dot8_i4(v1, v2, v4, false)"), "{hlsl}");
    let hlsl = translate(&compute(&[0xcc19_c003, 0x1c12_0501])).unwrap().hlsl;
    assert!(hlsl.contains("tb_dot8_u4(v1, v2, v4, true)"), "{hlsl}");
}

#[test]
fn log_f16_and_signed_mad64_carry_and_permlane16_translate() {
    // v_log_f16_e32 v3, v1
    let hlsl = translate(&compute(&[0x7e06_af01])).unwrap().hlsl;
    assert!(hlsl.contains("log2(f16tof32((v1) & 0xffffu))"), "{hlsl}");

    // v_mad_i64_i32 v[4:5], s0, v1, v2, v[8:9]
    let hlsl = translate(&compute(&[0xd577_0004, 0x0422_0501])).unwrap().hlsl;
    assert!(hlsl.contains("tb_mulhi_i32(v1, v2)"), "{hlsl}");
    assert!(hlsl.contains("s0 ="), "{hlsl}");

    // v_permlane16_b32 v3, v1, 0, 0 (intra-row, no ^ 16u)
    let hlsl = translate(&compute(&[0xd777_0003, 0x0201_0101])).unwrap().hlsl;
    assert!(hlsl.contains("WaveReadLaneAt(") && !hlsl.contains("^ 16u"), "{hlsl}");
}

#[test]
fn relative_vgpr_and_sgpr_moves_emit_register_arrays() {
    // v_movrelsd_2_b32 v3, v1; v_swaprel_b32 v3, v1
    let hlsl = translate(&compute(&[0x7e06_9101, 0x7e06_d101])).unwrap().hlsl;
    assert!(hlsl.contains("uint tb_v[256] = (uint[256])0;"), "{hlsl}");
    assert!(hlsl.contains("tb_v[(3u + ((m0 >> 16) & 0x3ffu)) & 255u]"), "{hlsl}");

    // s_movrels_b32 s3, s1; s_movrels_b64 s[4:5], s[2:3]; s_movreld_b32 s3, s1;
    // s_movreld_b64 s[4:5], s[2:3]; s_movrelsd_2_b32 s3, s1
    let hlsl = translate(&compute(&[
        0xbe83_2e01,
        0xbe84_2f02,
        0xbe83_3001,
        0xbe84_3102,
        0xbe83_4901,
    ]))
    .unwrap()
    .hlsl;
    assert!(hlsl.contains("uint tb_s[128] = (uint[128])0;"), "{hlsl}");
    assert!(hlsl.contains("#define s0 tb_s[0]"), "{hlsl}");
    assert!(hlsl.contains("tb_s[(1u + m0) & 127u]"), "{hlsl}");
    assert!(hlsl.contains("tb_s[(3u + ((m0 >> 16) & 0x3ffu)) & 127u]"), "{hlsl}");
}
