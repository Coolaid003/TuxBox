//! The compiler's inline BVH64 walks lowered to native ray queries.
//! Encodings are from llvm-mc `-mcpu=gfx1030`.
use super::*;
use crate::hlsl::translate;
use crate::meta::{RootParam, RootParamKind, RootRange, RootSig};
use crate::psv::PsvResource;

/// A closest-hit walk over the scene in table slot 0; the nearest distance
/// (v7) is stored to the raw buffer in slot 1.
const WALK: [u32; 45] = [
    0xf4080202, 0xfa000000, // s_load_dwordx4 s[8:11], s[4:5], 0x0
    0xf4080402, 0xfa000020, // s_load_dwordx4 s[16:19], s[4:5], 0x20
    0xbf8cc07f, // s_waitcnt lgkmcnt(0)
    0x8702ff08, 0xffffff00, // 0x14 s_and_b32 s2, s8, 0xffffff00
    0x8803b002, // s_or_b32 s3, s2, 48
    0x7e280203, // v_mov_b32 v20, s3
    0x7e2a0209, // v_mov_b32 v21, s9
    0xdc300000, 0x167d0014, // flat_load_dword v22, v[20:21]
    0xd8340000, 0x00001600, // ds_write_b32 v0, v22
    0x7e0e02ff, 0x47c35000, // v_mov_b32 v7, 100000.0
    // 0x40: the walk pops a node, then intersects it
    0xd8d80000, 0x18000000, // ds_read_b32 v24, v0
    0xbf8cc07f, // s_waitcnt lgkmcnt(0)
    0xf19c9f07, 0x00031e18, 0x02010719, 0x06050403, 0x000a0908, // image_bvh64_intersect_ray v[30:33], [v24, v25, v7, v1, v2, v3, v4, v5, v6, v8, v9, v10], s[12:15]
    0xbf8c3f70, // s_waitcnt vmcnt(0)
    0xdc380000, 0x287d0014, // flat_load_dwordx4 v[40:43], v[20:21]
    0x7da45886, // v_cmpx_eq_u32 6, v44
    0x2c5a5098, // v_lshrrev_b32 v45, 24, v40
    0x125c5c81, // v_mul_i32_i24 v46, 1, v46
    0xd771002e, 0x04bd072e, // v_and_or_b32 v46, v46, 3, v47
    0x7e60551f, // v_rcp_f32 v48, v31
    0x10623d30, // v_mul_f32 v49, v48, v30
    0x7c086280, // v_cmp_gt_f32 vcc_lo, 0, v49
    0x7c0c0f31, // v_cmp_ge_f32 vcc_lo, v49, v7
    0xbe863c6a, // s_and_saveexec_b32 s6, vcc_lo
    0x7e0e0331, // v_mov_b32 v7, v49
    0x7e640318, // v_mov_b32 v50, v24
    0xbefe0306, // s_mov_b32 exec_lo, s6
    0xbf068007, // s_cmp_eq_u32 s7, 0
    0xbf85ffe6, // s_cbranch_scc1 0x40
    0xe0700000, 0x80040700, // buffer_store_dword v7, off, s[16:19], 0
    0xbf810000, // s_endpgm
];

/// A compute program under one table: the scene at t0 (`scene_register`)
/// and a raw UAV at u0.
fn extract(words: &[u32], scene_register: u32) -> ShaderExtract {
    let isa: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let ranges = vec![
        RootRange { range_type: 0, num: 1, base_register: scene_register, space: 1, offset_in_table: 0 },
        RootRange { range_type: 1, num: 1, base_register: 0, space: 0, offset_in_table: 1 },
    ];
    ShaderExtract { flat_inputs: Vec::new(), flat_outputs: Vec::new(), half_inputs: Vec::new(),
        stage: Stage::Compute, shader_model: (6, 0), required_features: None,
        bitcode_stripped: true, fspx_config: None, ps09_pixel_inputs: None,
        fssm: Vec::new(), entry: Some("main".into()), isa_data: isa.clone(),
        isa, isa_offset_in_fssm: 0, psv_threads: Some([32, 1, 1]), isa_preamble: [0, 32, 1, 1],
        has_input_sig: false, has_output_sig: false, has_psv0: true, has_root_sig: true,
        input_sig: Vec::new(), output_sig: Vec::new(),
        resources: vec![
            PsvResource { res_type: 4, space: 1, lower: 354, upper: 354 },
            PsvResource { res_type: 4, space: 1, lower: scene_register, upper: scene_register },
            PsvResource { res_type: 7, space: 0, lower: 0, upper: 0 },
        ],
        gs_info: None, mesh_info: None, primitive_sig: Vec::new(),
        root_sig: Some(RootSig { version: 1, flags: 0, num_static_samplers: 0, static_samplers: Vec::new(),
            params: vec![RootParam { visibility: 0, kind: RootParamKind::Table(ranges) }] }),
    }
}

#[test]
fn bvh64_walk_for_the_gpu_check() {
    let hlsl = translate(&extract(&WALK, 355)).expect("translates").hlsl;
    println!("BEGIN_HLSL\n{hlsl}\nEND_HLSL");
}

#[test]
fn a_closest_hit_bvh64_walk_becomes_one_native_query() {
    let hlsl = translate(&extract(&WALK, 355)).expect("translates").hlsl;
    // The title's second structure, t355 space1, is private scene 1.
    assert!(hlsl.contains("RaytracingAccelerationStructure tbScarlettScene1 : register(t1, space900);"), "{hlsl}");
    assert!(!hlsl.contains("tbScarlettScene0 "), "{hlsl}");
    assert!(hlsl.contains("RayQuery<RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES | RAY_FLAG_FORCE_OPAQUE | RAY_FLAG_CULL_BACK_FACING_TRIANGLES>"), "{hlsl}");
    assert!(hlsl.contains(".TraceRayInline(tbScarlettScene1, RAY_FLAG_NONE, 0x1u, "), "{hlsl}");
    assert!(hlsl.contains("v7 = asuint(tb_rq0.CommittedRayT());"), "{hlsl}");
    assert!(hlsl.contains("v50 = 1u;"), "{hlsl}");
    // The walk, its stack and its root-node load are gone.
    assert!(!hlsl.contains("image_bvh64"), "{hlsl}");
    assert!(!hlsl.contains("flat_load"), "{hlsl}");
    assert!(!hlsl.contains("ds_write"), "{hlsl}");
}

#[test]
fn a_walk_whose_scene_is_not_an_acceleration_structure_is_refused() {
    let mut ex = extract(&WALK, 355);
    ex.resources.retain(|r| r.lower != 355);
    let reason = translate(&ex).err().expect("refused");
    assert!(reason.contains("t355 space1 is not a title acceleration structure"), "{reason}");
}

#[test]
fn a_walk_that_reads_other_memory_is_left_alone() {
    let isa = |words: &[u32]| words.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<_>>();
    let mut ops = crate::rdna2::disassemble(&isa(&WALK));
    assert_eq!(prepare(&extract(&WALK, 355), &mut ops).queries.len(), 1);
    // A buffer load inside the loop is candidate code, not a pure query.
    let mut words = WALK.to_vec();
    words.splice(24..25, [0xe0300000, 0x80040000]); // buffer_load_dword v0, off, s[16:19], 0
    words[42] = 0xbf85ffe5; // s_cbranch_scc1 0x40, one word further back
    let mut ops = crate::rdna2::disassemble(&isa(&words));
    assert!(prepare(&extract(&words, 355), &mut ops).queries.is_empty());
}

#[test]
fn committed_accessors_after_the_walk_read_the_query() {
    // `| 52` then a load: CommittedInstanceContributionToHitGroupIndex().
    let ops = vec![
        insn(0x00, "v_or_b32", vec![Opnd::Vgpr(20)], vec![Opnd::ConstInt(52), Opnd::Vgpr(21)]),
        insn(0x04, "flat_load_dword", vec![Opnd::Vgpr(10)], vec![Opnd::Vgpr(20)]),
        insn(0x08, "s_nop", vec![], vec![]),
        insn(0x0c, "v_or_b32", vec![Opnd::Vgpr(22)], vec![Opnd::ConstInt(48), Opnd::Vgpr(23)]),
        insn(0x10, "flat_load_dword", vec![Opnd::Vgpr(11)], vec![Opnd::Vgpr(22)]),
    ];
    // The bound keeps the first walk's scan out of the second walk's block.
    let first = find_postloop_attrs(&ops, 0, 3, 0x100);
    assert!(matches!(first[..], [PostFlatEdit::Attr(1, AttrRead { query_offset: 0x100, kind: AttrKind::InstanceContribution, dst: 10 })]));
    let second = find_postloop_attrs(&ops, 3, ops.len(), 0x200);
    assert!(matches!(second[..], [PostFlatEdit::Attr(4, AttrRead { query_offset: 0x200, kind: AttrKind::InstanceID, dst: 11 })]));
}

#[test]
fn instance_masks_and_cull_modes_are_read_from_the_walk() {
    let header = |test: Insn| vec![
        insn(0x00, "image_bvh64_intersect_ray", vec![Opnd::Vgpr(32)], vec![]),
        insn(0x10, "flat_load_dwordx4", vec![Opnd::Vgpr(19)], vec![Opnd::Vgpr(19)]),
        insn(0x20, "v_cmpx_eq_u32", vec![Opnd::VccLo], vec![Opnd::ConstInt(6), Opnd::Vgpr(37)]),
        test,
    ];
    let bit30 = header(insn(0x24, "v_lshrrev_b32", vec![Opnd::Vgpr(29)], vec![Opnd::ConstInt(30), Opnd::Vgpr(19)]));
    assert_eq!(extract_instance_mask(&bit30, 0), Some(Opnd::Literal(0x40)));
    let top = header(insn(0x24, "v_cmp_lt_u32", vec![Opnd::Sgpr(2)], vec![Opnd::Literal(0x3fff_ffff), Opnd::Vgpr(19)]));
    assert_eq!(extract_instance_mask(&top, 0), Some(Opnd::Literal(0xC0)));
    for (imm, expected) in [(0, CullMode::None), (1, CullMode::Back), (-1, CullMode::Front)] {
        let body = vec![
            insn(0x00, "image_bvh64_intersect_ray", vec![Opnd::Vgpr(32)], vec![]),
            insn(0x10, "v_mul_i32_i24", vec![Opnd::Vgpr(25)], vec![Opnd::ConstInt(imm), Opnd::Vgpr(25)]),
            insn(0x14, "v_and_or_b32", vec![Opnd::Vgpr(25)], vec![Opnd::Vgpr(25), Opnd::ConstInt(3), Opnd::Vgpr(26)]),
        ];
        assert_eq!(extract_cull_mode(&body, 0), Some(expected));
    }
}

fn insn(offset: usize, mnemonic: &str, dst: Vec<Opnd>, src: Vec<Opnd>) -> Insn {
    Insn { offset, dwords: 1, enc: Enc::Vop1, op: 0, mnemonic: mnemonic.into(), dst, src, aux: Default::default(), raw: Vec::new() }
}

