use super::*;

mod fixture {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/support/wave_guard_fixture.rs"));
}

// START + row_scan64_program(), encoded by llvm-mc gfx1030 wave64. Each row
// first scans itself, then the top row of each half receives the preceding
// row's total, and the upper half receives lane 31's subtotal.
const SCAN: &[u32] = &[
    0x2c06009f, 0x360000ff, 0x7fffffff, 0x7daa0680, 0xbe8a25c1, 0xd501000c, 0x002a0080, 0x7e14030c,
    0x4a1414fa, 0xff09110a, 0x4a1414fa, 0xff01120a, 0x4a1414fa, 0xff01140a, 0x4a1414fa, 0xff01180a,
    0xbefe03ff, 0xffff0000, 0xbeff03ff, 0xffff0000, 0xd778080b, 0x0305830a, 0x4a14150b, 0xd7600014,
    0x02013f0a, 0xbefe0380, 0xbeff03c1, 0x4a141414, 0xbefe03c1, 0xbeff03c1, 0x4c14190a, 0xd7600015,
    0x02017f0a, 0xbefe040a, 0x7e16030c, 0xbf810000,
];

fn shader(threads: u32, words: &[u32]) -> ShaderExtract {
    let (mut shader, _, _) = fixture::shader(64);
    shader.isa = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    shader.isa_data = shader.isa.clone();
    shader.psv_threads = Some([threads, 1, 1]);
    shader.isa_preamble = [0, threads, 1, 1];
    shader
}

#[test]
fn split_exec_wave64_row_scan_selects_exact_paired_execution() {
    for threads in [64, 128, 256] {
        for console_flag in [0, 0x4000] {
            let mut words = SCAN.to_vec();
            words[20] |= console_flag; // Non-selecting OP_SEL[3] used by the console compiler.
            let shader = shader(threads, &words);
            let expected = translate_paired_wave64(&shader).unwrap();
            let actual = translate(&shader).expect("preserve the scan's per-instruction semantics with paired waves");
            assert_eq!(actual.required_wave_size, Some(32));
            assert_eq!(actual.hlsl, expected.hlsl);
        }
    }
}

#[test]
fn split_exec_scan_does_not_make_partial_or_ambiguous_waves_eligible() {
    let reason = "wave reduction at 0x20: unrecognized DPP reduction shuffle";
    for threads in [32, 96] {
        assert!(!takes_over(&shader(threads, SCAN), reason));
    }
    for (index, word) in [
        (4, 0xbe8a3dc1), // A wave32 save-EXEC conflicts with the high-word scan.
        (18, 0xbe9a03ff), // Write s26 instead of EXEC_HI: the low-word move is unpaired.
        (28, 0xbefe0380), // Both halves still exist, but not an implicit all-lane restore.
    ] {
        let mut words = SCAN.to_vec();
        words[index] = word;
        let candidate = shader(64, &words);
        if index == 28 {
            // This is a valid different mask, not evidence of a different wave
            // width. Its values must be executed, not normalized to all-ones.
            assert!(translate_paired_wave64(&candidate).is_ok());
        } else {
            assert!(!takes_over(&candidate, reason));
        }
    }
    let mut branch_to_high = SCAN.to_vec();
    branch_to_high.insert(0, 0xbf840012); // Enter the first high-word EXEC move alone.
    assert!(!takes_over(&shader(64, &branch_to_high), reason));
    let mut narrow = shader(64, SCAN);
    narrow.fspx_config = Some([0, 0, 0, 0, 0x100001, 0, 0]);
    assert!(!takes_over(&narrow, reason));
}
