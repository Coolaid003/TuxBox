use super::*;
use crate::hlsl::{
    group_loops::tests::{mesh, LOOP_67},
    translate,
};

/// The lines of `evaluate` that write a register inside a branch on a skip.
fn merged(hlsl: &str) -> Vec<String> {
    let mut found = Vec::new();
    for line in hlsl.lines().map(str::trim).filter(|line| line.starts_with("if (tb_g") || line.starts_with("if (tb_w") || line.starts_with("if (tb_skip <")) {
        let body = &line[line.find('{').unwrap_or(0)..];
        for part in body.split([';', '{']) {
            let part = part.trim();
            // What an `if (exec_lo & 1u)` in the branch guards.
            let part = part.strip_prefix("if (exec_lo & 1u) ").unwrap_or(part);
            if assignment(part).is_some_and(|(name, _)| register(name).is_some()) {
                found.push(line.to_owned());
            }
        }
        if line.ends_with('{') {
            found.push(line.to_owned());
        }
    }
    found
}

#[test]
fn a_register_written_in_a_skipped_block_is_selected() {
    let body = "    if (any(page_vcc7)) tb_skip = max(tb_skip, 9u);\n    if (tb_skip < 9u) {\n    // 0x0 s_load\n    uint t1 = 0xcu;\n    uint t1_0 = raw_sbuf5.Load(t1 + 0u);\n    s1 = t1_0;\n    v2 = select((exec_lo & 1u) != 0u, v3, v2);\n    }\n    s4 = s1;\n";
    assert_eq!(
        select(body),
        "    tb_skip = select(bool(any(page_vcc7)), max(tb_skip, 9u), tb_skip);\n    bool tb_g0 = tb_skip < 9u;\n    // 0x0 s_load\n    uint t1 = 0xcu;\n    uint t1_0 = (uint)0;\n    if (tb_g0) { t1_0 = raw_sbuf5.Load(t1 + 0u); }\n    s1 = select(tb_g0, uint(t1_0), s1);\n    v2 = select(tb_g0, uint(select((exec_lo & 1u) != 0u, v3, v2)), v2);\n    s4 = s1;\n"
    );
}

#[test]
fn a_read_gated_on_exec_stays_behind_the_skip() {
    let out = select("    if (tb_skip < 9u) {\n    uint t1_0 = 0u; if (exec_lo & 1u) t1_0 = raw_sbuf5.Load(raw_addr1 + 0u);\n    s1 = raw_sbuf5.Load(s2);\n    }\n");
    assert!(out.contains("    if (tb_g0) { if (exec_lo & 1u) t1_0 = raw_sbuf5.Load(raw_addr1 + 0u); tb_r0 = raw_sbuf5.Load(s2); }\n"), "{out}");
    assert!(out.contains("    s1 = select(tb_g0, tb_r0, s1);\n"), "{out}");
}

#[test]
fn what_touches_memory_or_has_effects_keeps_a_branch() {
    for effect in ["tb_out.Store(s1, s2);", "InterlockedAdd(tb_lds[s1], s2);", "if (exec_lo & 1u) tb_lds_store(s1, s2);", "for (uint k = 0; k < 4u; ++k) { tb_out.Store(k, s2); }"] {
        let out = select(&format!("    if (tb_skip < 9u) {{\n    {effect}\n    }}\n"));
        assert_eq!(out, format!("    bool tb_g0 = tb_skip < 9u;\n    if (tb_g0) {{ {effect} }}\n"));
    }
    // A group read, a constant buffer, an unknown call and a divisor that may be zero.
    for value in ["tb_lds[s1]", "cb0[0].x", "tb_unknown(s1)", "s1 / s2", "s1 % s2"] {
        let out = select(&format!("    if (tb_skip < 9u) {{\n    s3 = {value};\n    }}\n"));
        assert_eq!(out, format!("    bool tb_g0 = tb_skip < 9u;\n    uint tb_r0 = (uint)0;\n    if (tb_g0) {{ tb_r0 = {value}; }}\n    s3 = select(tb_g0, tb_r0, s3);\n"));
    }
}

#[test]
fn a_heap_handle_is_assigned_in_each_branch_that_uses_it() {
    let out = select("    if (tb_skip < 9u) {\n    tb_heap_t2_0 = ResourceDescriptorHeap[s0];\n    float4 t1 = tb_heap_t2_0.Load(int3(v1, v2, 0));\n    s5 = 1u;\n    float4 t2 = tb_heap_t2_0.Load(int3(v3, v4, 0));\n    }\n");
    assert_eq!(out.matches("{ tb_heap_t2_0 = ResourceDescriptorHeap[s0]; t").count(), 2, "{out}");
    assert!(!out.contains("\n    tb_heap_t2_0 ="), "{out}");
}

#[test]
fn a_conditional_write_in_a_block_selects_on_both() {
    let out = select("    if (tb_skip < 9u) {\n    if (scc != 0u) tb_skip = max(tb_skip, 12u);\n    s1 |= 4u;\n    }\n");
    assert_eq!(
        out,
        "    bool tb_g0 = tb_skip < 9u;\n    bool tb_w0 = and(tb_g0, bool(scc != 0u));\n    tb_skip = select(tb_w0, uint(max(tb_skip, 12u)), tb_skip);\n    s1 = select(tb_g0, uint((s1 | (4u))), s1);\n"
    );
}

#[test]
fn a_block_inside_a_block_is_selected_too() {
    let out = select("    if (tb_skip < 9u) {\n    if (tb_dsel0 == 4u) {\n    float4 t1 = tex3.SampleLevel(samp0, v1, 0.0);\n    v2 = select((exec_lo & 1u) != 0u, asuint(t1.x), v2);\n    }\n    s1 = 2u;\n    }\n    s3 = s1;\n");
    assert_eq!(
        out,
        "    bool tb_g0 = tb_skip < 9u;\n    bool tb_w0 = and(tb_g0, bool(tb_dsel0 == 4u));\n    float4 t1 = (float4)0;\n    if (tb_w0) { t1 = tex3.SampleLevel(samp0, v1, 0.0); }\n    v2 = select(tb_w0, uint(select((exec_lo & 1u) != 0u, asuint(t1.x), v2)), v2);\n    s1 = select(tb_g0, uint(2u), s1);\n    s3 = s1;\n"
    );
}

#[test]
fn a_local_written_in_an_inner_block_keeps_its_value_elsewhere() {
    let out = select("    if (tb_skip < 9u) {\n    uint q = 1u;\n    if (scc != 0u) {\n    q = s2;\n    }\n    s1 = q;\n    }\n");
    assert!(out.contains("    q = select(tb_w0, uint(s2), q);\n"), "{out}");
}

#[test]
fn an_else_arm_runs_where_the_first_does_not() {
    let out = select("    if (tb_skip < 9u) {\n    if (tb_dsel0 == 4u) {\n    tb_dsel0 = 5u;\n    }\n    else if (tb_dsel0 == 5u) {\n    s1 = 2u;\n    }\n    }\n");
    assert_eq!(
        out,
        "    bool tb_g0 = tb_skip < 9u;\n    bool tb_w0 = and(tb_g0, bool(tb_dsel0 == 4u));\n    bool tb_w1 = and(tb_g0, !tb_w0);\n    tb_dsel0 = select(tb_w0, uint(5u), tb_dsel0);\n    bool tb_w2 = and(tb_w1, bool(tb_dsel0 == 5u));\n    s1 = select(tb_w2, uint(2u), s1);\n"
    );
}

#[test]
fn a_block_that_declares_something_unknown_is_left_alone() {
    for declaration in ["uint q[2] = {s1, s2};", "precise float q = asfloat(s1);", "const uint q = 1u;", "RayQuery<0> q;"] {
        let body = format!("    if (tb_skip < 9u) {{\n    {declaration}\n    s3 = 1u;\n    }}\n");
        assert_eq!(select(&body), body);
        let nested = format!("    if (tb_skip < 9u) {{\n    if (scc != 0u) {{\n    {declaration}\n    }}\n    }}\n");
        assert_eq!(select(&nested), nested);
    }
    let out = select("    if (tb_skip < 9u) {\n    uint64_t t1 = 0ULL; InterlockedOr64(t2, 0ULL, t1);\n    s3 = (uint)t1;\n    }\n");
    assert_eq!(
        out,
        "    bool tb_g0 = tb_skip < 9u;\n    uint64_t t1 = 0ULL;\n    if (tb_g0) { InterlockedOr64(t2, 0ULL, t1); }\n    s3 = select(tb_g0, uint((uint)t1), s3);\n"
    );
}

#[test]
fn a_block_whose_locals_would_clash_is_left_alone() {
    let body = "    if (tb_skip < 9u) {\n    uint q = s1;\n    }\n    if (tb_skip < 9u) {\n    uint q = s2;\n    }\n";
    assert_eq!(select(body), body);
    let odd = "    if (tb_skip < 9u) {\n    #define q s1\n    }\n";
    assert_eq!(select(odd), odd);
}

#[test]
fn no_value_of_a_skip_is_merged_in_a_program_that_votes() {
    let hlsl = translate(&mesh(&LOOP_67)).unwrap().hlsl;
    assert!(hlsl.contains("tb_page_ballot("));
    assert!(hlsl.contains("tb_skip < "));
    let found = merged(&hlsl);
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn a_program_without_votes_keeps_its_blocks() {
    // s_cbranch_scc1 in place of the VCC branch: nothing here votes over the group.
    let mut words = LOOP_67;
    let branch = words.iter().position(|&word| word == 0xbf870001).unwrap();
    words[branch] = 0xbf850001;
    let hlsl = translate(&mesh(&words)).unwrap().hlsl;
    assert!(!hlsl.contains("tb_page_ballot("), "{hlsl}");
    assert!(hlsl.contains("if (tb_skip < "), "{hlsl}");
    assert!(!hlsl.contains("tb_g0"), "{hlsl}");
}
