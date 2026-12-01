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

    // v_dot2_f32_f16 v3, v1, v2, v4 neg_lo:[1,0,1] neg_hi:[0,1,0] clamp. Native RDNA2
    // execution (tools/native_rdna2/check_translated.py) found that clamp changes nothing.
    let hlsl = translate(&compute(&[0xcc13_c203, 0xbc12_0501])).unwrap().hlsl;
    assert!(
        hlsl.contains(
            "tb_dot2_f16(((((v1) & 0xffffu) ^ 0x8000u) | (((v1) >> 16) << 16)), \
             (((v2) & 0xffffu) | ((((v2) >> 16) ^ 0x8000u) << 16)), (v4 ^ 0x80000000u))"
        ),
        "{hlsl}"
    );
    assert!(!hlsl.contains("saturate("), "{hlsl}");

    // op_sel:[1,0,0] op_sel_hi:[0,1,1] neg_lo:[0,0,1] neg_hi:[0,0,1]: S0's high half in the
    // first product, its low half in the second, and -|S2|.
    let hlsl = translate(&compute(&[0xcc13_4c03, 0x9412_0501])).unwrap().hlsl;
    assert!(
        hlsl.contains(
            "tb_dot2_f16((((v1) >> 16) | (((v1) & 0xffffu) << 16)), (((v2) & 0xffffu) | (((v2) >> 16) << 16)), \
             ((v4 & 0x7fffffffu) ^ 0x80000000u))"
        ),
        "{hlsl}"
    );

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
    let hlsl = translate(&compute(&[0xbe83_2e01, 0xbe84_2f02, 0xbe83_3001, 0xbe84_3102, 0xbe83_4901])).unwrap().hlsl;
    assert!(hlsl.contains("uint tb_s[128] = (uint[128])0;"), "{hlsl}");
    assert!(hlsl.contains("#define s0 tb_s[0]"), "{hlsl}");
    assert!(hlsl.contains("tb_s[(1u + m0) & 127u]"), "{hlsl}");
    assert!(hlsl.contains("tb_s[(3u + ((m0 >> 16) & 0x3ffu)) & 127u]"), "{hlsl}");
}

#[test]
fn tier1_noop_cache_hint_call_and_subvector_loop_translate() {
    // Tier 1 no-op / cache / hint encodings + wait_idle + ordered endpgm
    let hlsl = translate(&compute(&[
        0xd850_0000,
        0x0000_0000, // ds_nop
        0x7e00_3600, // v_pipeflush
        0x7e00_8200, // v_clrexcp
        0xf47c_0000,
        0x0000_0000, // s_gl1_inv
        0xf480_0000,
        0x0000_0000, // s_dcache_inv
        0xbf8e_0001, // s_sleep 1
        0xbf8f_0001, // s_setprio 1
        0xbf93_0000, // s_icache_inv
        0xbfa2_0000, // s_wait_idle
        0xbf9e_0000, // s_endpgm_ordered_ps_done
    ]))
    .unwrap()
    .hlsl;
    assert!(hlsl.contains("DeviceMemoryBarrier();"), "{hlsl}");
    assert!(hlsl.contains("AllMemoryBarrier();"), "{hlsl}");

    // s_call_b64 s[4:5], 1 (skips s_nop at +4 and transfers to +8)
    let hlsl = translate(&compute(&[0xbb04_0001, 0xbf80_0000, 0xbf80_0000])).unwrap().hlsl;
    assert!(hlsl.contains("s4 ="), "{hlsl}");
    assert!(hlsl.contains("s5 ="), "{hlsl}");

    // Out-of-bounds s_call_b64 fails explicitly
    let err = translate(&compute(&[0xbb04_0010])).err().expect("out-of-bounds s_call_b64 should fail");
    assert!(err.contains("s_call_b64"), "{err}");

    // s_subvector_loop_begin s4, 0; s_nop 0; s_subvector_loop_end s4, 0
    let hlsl = translate(&compute(&[0xbd84_0000, 0xbf80_0000, 0xbe04_0000])).unwrap().hlsl;
    assert!(hlsl.contains("s4 = exec_hi;"), "{hlsl}");
    assert!(hlsl.contains("exec_hi = 0u;"), "{hlsl}");
    assert!(hlsl.contains("if (exec_hi != 0u) exec_lo = s4;"), "{hlsl}");
}

#[test]
fn mac_legacy_keeps_the_dx9_multiply() {
    // gfx1013: v_mac_legacy_f32 v4, v1, v2, in both encodings. As a plain `a * b + v4`,
    // inf * 2^-127 + v4 came out as NaN where the console's zero product gives v4.
    for words in [&[0x0c08_0501][..], &[0xd506_0004, 0x0202_0501]] {
        let hlsl = translate(&compute(words)).unwrap().hlsl;
        assert!(hlsl.contains("tb_mull(asfloat(v1), asfloat(v2)) + asfloat(v4)"), "{hlsl}");
    }
}

/// The exact f16 dot helper calls the f64 arithmetic helpers, which only the
/// f16 dot products bring in. A program with only the integer dot products
/// must not get it, or DXC rejects the undeclared names it calls.
#[test]
fn integer_dot_products_leave_out_the_f16_dot_helper() {
    // v_dot2_i32_i16 v3, v1, v2, v4
    let hlsl = translate(&compute(&[0xcc14_4003, 0x1c12_0501])).unwrap().hlsl;
    assert!(hlsl.contains("tb_dot2_i16("), "{hlsl}");
    assert!(!hlsl.contains("tb_dot2_f16("), "{hlsl}");

    // v_dot2c_f32_f16 v3, v1, v2 still gets the helper and what it calls.
    let hlsl = translate(&compute(&[0x0406_0501])).unwrap().hlsl;
    assert!(hlsl.contains("uint tb_dot2_f16(") && hlsl.contains("tb_u128_sub("), "{hlsl}");
}

/// `select` with two untyped literals is a double in HLSL, so `tb_cubeid` once made
/// every program with `v_cubeid_f32` need double-precision shader support, which a
/// host without doubles refuses. Its face numbers are floats.
#[test]
fn cube_face_ids_need_no_doubles() {
    // v_cubeid_f32 v3, v1, v2, v4
    let hlsl = translate(&compute(&[0xd544_0003, 0x0412_0501])).unwrap().hlsl;
    assert!(hlsl.contains("tb_cubeid(asfloat(v1), asfloat(v2), asfloat(v4))"), "{hlsl}");
    assert!(hlsl.contains("select(z < 0.0, 5.0f, 4.0f)"), "{hlsl}");
    for pair in ["5.0, 4.0", "3.0, 2.0", "1.0, 0.0"] {
        assert!(!hlsl.contains(pair), "{pair}\n{hlsl}");
    }
    // With DXC at hand, the compiled program declares no double-precision use.
    let Some(dxc) = std::env::var_os("DXC") else { return };
    let dir = std::env::temp_dir().join(format!("tuxbox-cubeid-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (source, listing) = (dir.join("cubeid.hlsl"), dir.join("cubeid.ll"));
    std::fs::write(&source, &hlsl).unwrap();
    let run = std::process::Command::new(dxc)
        .args(["-T", "cs_6_0", "-E", "main", "-Fc"])
        .arg(&listing)
        .arg(&source)
        .output()
        .unwrap();
    let text = std::fs::read_to_string(&listing).unwrap_or_default();
    std::fs::remove_dir_all(&dir).ok();
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    assert!(!text.contains("Double-precision floating point"), "{text}");
}

/// The cube helpers come only with a program that calls them.
#[test]
fn cube_helpers_come_only_with_cube_instructions() {
    // v_mul_f32_e64 v3, v1, v2
    let hlsl = translate(&compute(&[0xd508_0003, 0x0002_0501])).unwrap().hlsl;
    assert!(!hlsl.contains("tb_cube"), "{hlsl}");
    assert!(hlsl.contains("uint tb_perm_byte("), "{hlsl}");
    // v_cubeid_f32 v3, v1, v2, v4
    let hlsl = translate(&compute(&[0xd544_0003, 0x0412_0501])).unwrap().hlsl;
    assert!(hlsl.contains("float tb_cubeid(") && hlsl.contains("float3 tb_cube_dir("), "{hlsl}");
}
