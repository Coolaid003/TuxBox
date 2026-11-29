use super::*;
use crate::rdna2::disassemble;

/// The 64-lane exclusive prefix sum of v18 into v2 from a ProjectScarlett culling
/// program (9dfb6122 at 0x31dc): v3 takes the lower rows' totals and s50 the lower
/// half's, and neither is read again.
const SCAN: [u32; 28] = [
    0xbeb0_25c1,              // s_or_saveexec_b64 s[48:49], -1
    0xd501_0001, 0x00c2_2480, // v_cndmask_b32 v1, 0, v18, s[48:49]
    0x7e04_0301,              // v_mov_b32 v2, v1
    0x4a04_04fa, 0xff09_1102, // v_add_nc_u32 v2, row_shr:1 bound_ctrl
    0x4a04_04fa, 0xff01_1202, // row_shr:2
    0x4a04_04fa, 0xff01_1402, // row_shr:4
    0x4a04_04fa, 0xff01_1802, // row_shr:8
    0xbefe_03ff, 0xffff_0000, // s_mov_b32 exec_lo, 0xffff0000
    0xbeff_03ff, 0xffff_0000, // s_mov_b32 exec_hi, 0xffff0000
    0xd778_4803, 0x0305_8302, // v_permlanex16_b32 v3, v2, -1, -1 fi
    0x4a04_0503,              // v_add_nc_u32 v2, v3, v2
    0xd760_0032, 0x0001_3f02, // v_readlane_b32 s50, v2, 31
    0xbefe_0380,              // s_mov_b32 exec_lo, 0
    0xbeff_03c1,              // s_mov_b32 exec_hi, -1
    0x4a04_0432,              // v_add_nc_u32 v2, s50, v2
    0xbefe_03c1, 0xbeff_03c1, // s_mov_b32 exec_lo, -1; s_mov_b32 exec_hi, -1
    0x4c04_0302,              // v_sub_nc_u32 v2, v2, v1
    0xbefe_0430,              // s_mov_b64 exec, s[48:49]
];

fn program(before: &[u32], after: &[u32]) -> Vec<Insn> {
    let words = [before, &SCAN[..], after, &[0xbf81_0000]].concat();
    disassemble(&words.iter().flat_map(|word| word.to_le_bytes()).collect::<Vec<u8>>())
}

/// Whether the scan becomes one prefix sum over the wave.
fn lowered(before: &[u32], after: &[u32]) -> bool {
    let mut insns = program(before, after);
    let width = prepare(&mut insns, Stage::Compute).unwrap();
    let found = insns.iter().any(|i| i.mnemonic == PREFIX);
    assert_eq!(width, found.then_some(64));
    assert_eq!(found, !insns.iter().any(|i| i.mnemonic == "v_permlanex16_b32"));
    found
}

#[test]
fn a_scan_whose_scratch_dies_is_a_prefix_sum() {
    assert!(lowered(&[], &[]));
    // The cross-row temporary and the half-wave total are read afterwards.
    assert!(!lowered(&[], &[0x7e08_0303])); // v_mov_b32 v4, v3
    assert!(!lowered(&[], &[0x8014_8132])); // s_add_u32 s20, s50, 1
}

#[test]
fn a_scan_in_a_loop_reads_only_the_temporary_it_wrote() {
    // s_add_u32 s20, s20, 1; s_cmp_lt_u32 s20, 3; s_cbranch_scc1 back to the scan.
    // On the way round, the scan's own add reads v3 in the lanes its permute wrote.
    let back = 0xbf85_0000 | (-(SCAN.len() as i32 + 3) as u16 as u32);
    assert!(lowered(&[], &[0x8014_8114, 0xbf0a_8314, back]));
    // A write under the saved EXEC defines v3 only while that EXEC lasts.
    let partial = 0x7e06_0301; // v_mov_b32 v3, v1
    assert!(lowered(&[], &[partial, 0x7e08_0303]));
    assert!(!lowered(&[], &[partial, 0xbefe_04c1, 0x7e08_0303])); // s_mov_b64 exec, -1 between
    // A lane read by number may name a lane that EXEC did not have.
    assert!(!lowered(&[], &[partial, 0xd760_0014, 0x0001_0b03])); // v_readlane_b32 s20, v3, 5
}

#[test]
fn operands_beside_the_scratch_do_not_keep_it_alive() {
    // The address in v0 of a 32-bit LDS read and of an indexed buffer atomic is one register.
    assert!(lowered(&[], &[0xd8dc_0100, 0x0600_0000])); // ds_read2_b32 v[6:7], v0
    assert!(lowered(&[], &[0xe0e8_2000, 0x8000_0700])); // buffer_atomic_or v7, v0, s[0:3], 0 idxen
    // An index and an offset are two.
    let reads = |r, words: &[u32]| reads(&program(&[], words)[SCAN_INSNS], r, true);
    assert!(reads(Reg::V(0), &[0xe0e8_2000, 0x8000_0700]));
    assert!(!reads(Reg::V(1), &[0xe0e8_2000, 0x8000_0700]));
    assert!(reads(Reg::V(1), &[0xe0e8_3000, 0x8000_0700])); // idxen offen
    assert!(!reads(Reg::V(2), &[0xe0e8_3000, 0x8000_0700]));
    // The scalar addend s49 of a vector instruction is not the first word of a mask...
    assert!(lowered(&[], &[0xd746_0007, 0x00c5_0506])); // v_lshl_add_u32 v7, v6, 2, s49
    // ...as the third source of a select is.
    assert!(!lowered(&[], &[0xd501_0007, 0x00c6_0d07])); // v_cndmask_b32 v7, v7, v6, s[49:50]
    // A scalar load's address is a pair, whatever it loads, as in f5f2b800 at 0x408
    // (s_load_dwordx4 s[0:3], s[16:17] after its scan's half total in s19)...
    assert!(lowered(&[], &[0xf408_0018, 0xfa00_00e0])); // s_load_dwordx4 s[0:3], s[48:49], 0xe0
    // ...and a buffer load's is a four-word descriptor.
    assert!(!lowered(&[], &[0xf420_0518, 0xfa00_0000])); // s_buffer_load_dword s20, s[48:51], 0
}

/// Instructions in `SCAN`.
const SCAN_INSNS: usize = 19;

fn insn(mnemonic: &str, enc: Enc, op: u32, dst: Vec<Opnd>, src: Vec<Opnd>) -> Insn {
    Insn { offset: 0, dwords: 1, enc, op, raw: vec![0], mnemonic: mnemonic.into(), dst, src,
        aux: Default::default() }
}

/// A marked 32-lane reduction of v0 into s7 through the masked select, with a
/// branch on a per-lane predicate past it, so its control flow is rejected.
fn divergent_reduction(operation: &str) -> Vec<Insn> {
    // The identity the compiler selects for a lane the guest had inactive.
    let identity = match operation {
        "v_add_nc_u32" | "v_or_b32" | "v_xor_b32" | "v_max_u32" => Opnd::ConstInt(0),
        "v_min_u32" | "v_and_b32" => Opnd::ConstInt(-1),
        "v_min_i32" => Opnd::Literal(i32::MAX as u32),
        "v_max_i32" => Opnd::Literal(i32::MIN as u32),
        "v_min_f32" => Opnd::Literal(f32::INFINITY.to_bits()),
        "v_max_f32" => Opnd::Literal(f32::NEG_INFINITY.to_bits()),
        // A float or half sum selects zero; it has no whole-wave form.
        _ => Opnd::ConstInt(0),
    };
    let mut ops = vec![
        // s_cbranch_vccnz past the whole reduction.
        insn("v_cmp_eq_u32", Enc::Vopc, 0, vec![Opnd::VccLo], vec![Opnd::Vgpr(1), Opnd::Vgpr(1)]),
        insn("s_cbranch_vccnz", Enc::Sopp, 7, vec![], vec![]),
        insn("s_or_saveexec_b32", Enc::Sop1, 0, vec![Opnd::Sgpr(0)], vec![Opnd::ConstInt(-1)]),
        insn("v_cndmask_b32", Enc::Vop2, 0, vec![Opnd::Vgpr(2)], vec![identity, Opnd::Vgpr(0), Opnd::Sgpr(0)]),
    ];
    for step in 0..4 {
        let mut dpp = insn(operation, Enc::Vop2, wave_sum::DPP_REDUCE, vec![Opnd::Vgpr(2)], vec![Opnd::Vgpr(2)]);
        dpp.aux.imm = step;
        ops.push(dpp);
    }
    ops.extend([
        insn("v_permlanex16_b32", Enc::Vop1, 0, vec![Opnd::Vgpr(3)],
            vec![Opnd::Vgpr(2), Opnd::ConstInt(0), Opnd::ConstInt(0)]),
        insn(operation, Enc::Vop2, 0, vec![Opnd::Vgpr(2)], vec![Opnd::Vgpr(3), Opnd::Vgpr(2)]),
        insn("v_readlane_b32", Enc::Vop3, wave_sum::READ_LANE, vec![Opnd::Sgpr(7)],
            vec![Opnd::Vgpr(2), Opnd::ConstInt(0)]),
        insn("s_mov_b32", Enc::Sop1, 0, vec![Opnd::ExecLo], vec![Opnd::Sgpr(0)]),
        insn("s_endpgm", Enc::Sopp, 1, vec![], vec![]),
    ]);
    for (index, op) in ops.iter_mut().enumerate() {
        op.offset = index * 4;
    }
    // The branch skips every instruction of the reduction.
    ops[1].aux.imm = 10;
    ops
}

#[test]
fn a_divergent_reduction_becomes_the_whole_wave_intrinsic_of_its_operation() {
    for (operation, mnemonic, hlsl) in [
        ("v_add_nc_u32", TOTAL, "WaveActiveSum(v2)"),
        ("v_min_u32", "tb_wave_active_umin", "WaveActiveMin(v2)"),
        ("v_max_u32", "tb_wave_active_umax", "WaveActiveMax(v2)"),
        ("v_min_i32", "tb_wave_active_imin", "asuint(WaveActiveMin(asint(v2)))"),
        ("v_max_i32", "tb_wave_active_imax", "asuint(WaveActiveMax(asint(v2)))"),
        ("v_min_f32", "tb_wave_active_fmin", "asuint(WaveActiveMin(asfloat(v2)))"),
        ("v_max_f32", "tb_wave_active_fmax", "asuint(WaveActiveMax(asfloat(v2)))"),
        ("v_and_b32", "tb_wave_active_and", "WaveActiveBitAnd(v2)"),
        ("v_or_b32", "tb_wave_active_or", "WaveActiveBitOr(v2)"),
        ("v_xor_b32", "tb_wave_active_xor", "WaveActiveBitXor(v2)"),
    ] {
        let mut ops = divergent_reduction(operation);
        assert!(wave_sum::check_control_flow(&ops, 32).is_err(), "{operation} must be divergent");
        lower_divergent_reductions(&mut ops, 32).unwrap_or_else(|e| panic!("{operation}: {e}"));
        // The lane-0 read became the reduction, and the accumulator survived with
        // the values the select gave the inactive lanes.
        let reduced = ops.iter().find(|i| i.mnemonic == mnemonic).unwrap_or_else(|| {
            panic!("{operation}: no {mnemonic} in {:?}", ops.iter().map(|i| &i.mnemonic).collect::<Vec<_>>())
        });
        assert_eq!(reduced.dst, [Opnd::Sgpr(7)], "{operation}");
        assert_eq!(reduced.src, [Opnd::Vgpr(2)], "{operation}");
        assert_eq!(ops[3].mnemonic, "v_cndmask_b32", "{operation}: the select is kept");
        assert_eq!(wave_active_expression(mnemonic.strip_prefix(WAVE_ACTIVE).unwrap_or("sum"), "v2").as_deref(),
            Some(hlsl), "{operation}");
        assert!(wave_sum::check_control_flow(&ops, 32).is_ok(), "{operation}: no region left");
    }
}

#[test]
fn floating_point_sums_keep_their_own_order_and_rounding() {
    // A float sum depends on the order of the tree, and a half sum rounds at every
    // add, so neither is one host intrinsic. Both keep their per-lane lowering.
    for operation in ["v_add_f32", "v_add_f16"] {
        let mut ops = divergent_reduction(operation);
        assert!(lower_divergent_reductions(&mut ops, 32).is_err(), "{operation}");
        assert!(!ops.iter().any(|i| i.mnemonic.starts_with(WAVE_ACTIVE) || i.mnemonic == TOTAL), "{operation}");
    }
}

#[test]
fn a_float_extrema_in_a_guest_floating_point_mode_is_left_alone() {
    // `s_setreg` of the mode changes how the emulated extrema flush and round, and
    // a host intrinsic cannot follow it.
    let mut ops = divergent_reduction("v_min_f32");
    ops.insert(0, insn("s_setreg_b32", Enc::Sopp, 0x25, vec![], vec![]));
    for (index, op) in ops.iter_mut().enumerate() {
        op.offset = index * 4;
    }
    assert!(lower_divergent_reductions(&mut ops, 32).is_err());
}

#[test]
fn a_reduction_whose_scratch_is_read_later_keeps_the_refusal() {
    // The permute temporary holds a partial sum afterwards, so nopping it would
    // change what a later instruction reads.
    let mut ops = divergent_reduction("v_min_u32");
    let end = ops.len() - 1;
    ops.insert(end, insn("v_mov_b32", Enc::Vop2, 0, vec![Opnd::Vgpr(4)], vec![Opnd::Vgpr(3)]));
    for (index, op) in ops.iter_mut().enumerate() {
        op.offset = index * 4;
    }
    assert!(lower_divergent_reductions(&mut ops, 32).is_err());
}
