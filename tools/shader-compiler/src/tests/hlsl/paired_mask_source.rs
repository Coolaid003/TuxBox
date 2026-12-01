use super::*;

fn paired(words: &[u32]) -> String {
    let isa: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    let mut ex = super::super::mesh::heap_extract(&[], 0, &isa);
    ex.stage = Stage::Compute;
    ex.required_features = None;
    ex.root_sig = None;
    ex.has_root_sig = false;
    ex.psv_threads = Some([64, 1, 1]);
    ex.isa_preamble = [0, 64, 1, 1];
    ex.has_psv0 = true;
    super::super::translate_paired_wave64(&ex).unwrap().hlsl
}

/// The lines between the block's opening brace and its end, for the first block that holds `text`.
fn block<'a>(hlsl: &'a str, text: &str) -> &'a str {
    let at = hlsl.find(text).unwrap_or_else(|| panic!("{text}\n{hlsl}"));
    let start = hlsl[..at].rfind("\n    {\n").unwrap();
    &hlsl[start..at + hlsl[at..].find("\n    TB_L").unwrap()]
}

// gfx1030 wave64, checked with llvm-mc.
const END: [u32; 1] = [0xbf810000];
// s0 = 0x3f000000; s[0:1] = s0 < v0 (f32); v1 = s[0:1] ? 1 : 0
const SAME: [u32; 6] = [0xbe8003ff, 0x3f000000, 0xd4010000, 0x00020000, 0xd5010001, 0x00010280];
// s2 = 0x3f000000; s[0:1] = s2 < v0
const OTHER: [u32; 4] = [0xbe8203ff, 0x3f000000, 0xd4010000, 0x00020002];
// vcc_lo = 0x3f000000; vcc = vcc_lo < v0
const VCC: [u32; 4] = [0xbeea03ff, 0x3f000000, 0x7c02006a, 0xbf800000];

#[test]
fn a_compare_reads_the_scalar_its_mask_replaces() {
    let hlsl = paired(&[&SAME[..], &END].concat());
    assert!(hlsl.contains("uint tbs_s0 = s0, tbs_s1 = s1;"), "{hlsl}");
    let block = block(&hlsl, "uint tbs_s0 = s0");
    assert!(block.contains("uint s0 = tbs_s0, s1 = tbs_s1;"), "{block}");
    assert!(!block.contains("uint s0 = 0u"), "{block}");
}

#[test]
fn a_mask_that_is_no_source_still_starts_clear() {
    let hlsl = paired(&[&OTHER[..], &END].concat());
    assert!(!hlsl.contains("tbs_"), "{hlsl}");
    assert!(hlsl.contains("uint s0 = 0u, s1 = 0u;"), "{hlsl}");
}

#[test]
fn a_compare_reads_vcc_as_a_scalar() {
    let hlsl = paired(&[&VCC[..], &END].concat());
    assert!(hlsl.contains("uint vcc_lo = tbs_vcc_lo, vcc_hi = tbs_vcc_hi;"), "{hlsl}");
    assert!(!hlsl.contains("uint tbx_vcc_lo[2]"), "{hlsl}");
}
