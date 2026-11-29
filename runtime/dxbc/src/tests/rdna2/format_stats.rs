//! The expected instruction formats of the recorded test programs.
//!
//! A mnemonic count cannot see cross-lane or sub-dword work: a DPP row move, a
//! DPP8 exchange and an SDWA sub-dword read are modifiers on a VOP instruction,
//! and packed-math opcodes live in a separate range. `tools/format-stats/stats`
//! holds, for each small program under `tools/format-stats/shaders`, its stage,
//! its instruction words and the number of instructions expected in each
//! instruction format. Decoding those words here must reproduce those counts, so
//! a decoder change that moves an instruction between formats shows up here.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::*;

const FORMATS: [&str; 20] = [
    "SOP1", "SOP2", "SOPC", "SOPK", "SOPP", "VOP1", "VOP2", "VOPC", "VOP3", "VOP3P", "VINTRP",
    "SDWA", "DPP", "MUBUF", "MTBUF", "SMRD", "MIMG", "EXP", "FLAT", "DS",
];

struct Fixture {
    name: String,
    stage: String,
    words: Vec<u8>,
    formats: BTreeMap<String, u32>,
}

fn fixture_directory() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/format-stats/stats")
}

fn parse(name: &str, text: &str) -> Fixture {
    let mut stage = None;
    let mut words = None;
    let mut formats = BTreeMap::new();
    for line in text.lines() {
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        match key {
            "stage" => stage = Some(value.to_owned()),
            "words" => {
                // The fixture records the program's bytes in stream order.
                assert_eq!(value.len() % 8, 0, "{name}: whole instruction words");
                let bytes: Vec<_> = (0..value.len() / 2)
                    .map(|index| u8::from_str_radix(&value[index * 2..][..2], 16).unwrap())
                    .collect();
                words = Some(bytes);
            }
            "formats" => {
                let fields: Vec<_> = value.split(' ').collect();
                assert_eq!(fields.len() % 2, 0, "{name}: format name and count pairs");
                for pair in fields.chunks(2) {
                    let count = pair[1].parse().unwrap_or_else(|_| panic!("{name}: count"));
                    formats.insert(pair[0].to_owned(), count);
                }
            }
            _ => assert!(key.starts_with('#') || key.is_empty(), "{name}: unexpected {key}"),
        }
    }
    assert_eq!(formats.len(), FORMATS.len(), "{name}: every format recorded");
    for format in FORMATS {
        assert!(formats.contains_key(format), "{name}: {format} recorded");
    }
    Fixture {
        name: name.to_owned(),
        stage: stage.unwrap_or_else(|| panic!("{name}: no stage")),
        words: words.unwrap_or_else(|| panic!("{name}: no words")),
        formats,
    }
}

fn fixtures() -> Vec<Fixture> {
    let directory = fixture_directory();
    let mut paths: Vec<_> = std::fs::read_dir(&directory)
        .unwrap_or_else(|error| panic!("{}: {error}", directory.display()))
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "txt"))
        .collect();
    paths.sort();
    assert!(!paths.is_empty(), "{} holds no fixtures", directory.display());
    paths
        .iter()
        .map(|path| {
            let name = path.file_stem().unwrap().to_string_lossy();
            parse(&name, &std::fs::read_to_string(path).unwrap())
        })
        .collect()
}

/// The format an instruction counts as, or `None` for an instruction the
/// expected counts leave out.
fn format_of(insn: &Insn) -> Option<&'static str> {
    // Every program starts with a no-op that carries data. The counts cover
    // executed instructions, so that no-op is not counted; an s_nop is.
    if insn.mnemonic == "v_nop" {
        return None;
    }
    // The VOP3-encoded lane transfers count as the two-operand vector format;
    // the one-operand encoding of v_readfirstlane_b32 counts as VOP1. Every
    // other VOP3 encoding keeps its own format, and packed operations use the
    // separate opcode range above the VOP3 bank.
    if matches!(insn.mnemonic.as_str(), "v_readlane_b32" | "v_writelane_b32") {
        return Some("VOP2");
    }
    Some(match insn.enc {
        Enc::Sop1 => "SOP1",
        Enc::Sop2 => "SOP2",
        Enc::Sopc => "SOPC",
        Enc::Sopk => "SOPK",
        Enc::Sopp => "SOPP",
        // DPP8, DPP8 with fetch inactive, DPP16 and SDWA replace the first
        // source selector of a VOP instruction.
        Enc::Vop1 | Enc::Vop2 | Enc::Vopc => match insn.raw[0] & 0x1ff {
            233 | 234 | 250 => "DPP",
            249 => "SDWA",
            _ if insn.enc == Enc::Vop1 => "VOP1",
            _ if insn.enc == Enc::Vop2 => "VOP2",
            _ => "VOPC",
        },
        Enc::Vop3 if insn.op >= 0x400 => "VOP3P",
        Enc::Vop3 => "VOP3",
        Enc::Vinterp => "VINTRP",
        Enc::Smem => "SMRD",
        Enc::Ds => "DS",
        Enc::Mubuf => "MUBUF",
        Enc::Mtbuf => "MTBUF",
        Enc::Mimg => "MIMG",
        Enc::Flat => "FLAT",
        Enc::Exp => "EXP",
        Enc::Unknown => unreachable!("the walker refuses unknown encodings"),
    })
}

fn formats_of(name: &str, words: &[u8]) -> BTreeMap<&'static str, u32> {
    let stream = disassemble(words);
    let mut counts = BTreeMap::new();
    for (index, insn) in stream.iter().enumerate() {
        if insn.enc == Enc::Unknown {
            let mut detail = String::new();
            for other in &stream[index.saturating_sub(3)..(index + 3).min(stream.len())] {
                detail.push_str(&format!("\n  {:5x} {:28} {:?} {:x?}", other.offset,
                                         other.mnemonic, other.enc, other.raw));
            }
            panic!("{name}: unknown encoding at {:#x}{detail}", insn.offset);
        }
        if let Some(format) = format_of(insn) {
            *counts.entry(format).or_default() += 1;
        }
        if insn.mnemonic == "s_endpgm" {
            break;
        }
    }
    counts
}

#[test]
fn decoded_formats_match_the_expected_counts() {
    for fixture in fixtures() {
        let counts = formats_of(&fixture.name, &fixture.words);
        let mut differences = Vec::new();
        for format in FORMATS {
            let decoded = counts.get(format).copied().unwrap_or(0);
            let expected = fixture.formats[format];
            if decoded != expected {
                differences.push(format!("{format}: decoded {decoded}, expected {expected}"));
            }
        }
        assert!(
            differences.is_empty(),
            "{} ({}): the decoded instruction formats differ from the expected counts\n  {}",
            fixture.name,
            fixture.stage,
            differences.join("\n  ")
        );
    }
}
