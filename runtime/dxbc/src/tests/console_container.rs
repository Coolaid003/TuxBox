//! A console reference's own containers and the hardware code it reports for them.
//!
//! `fixtures/console-container` holds two containers a reference compiler built
//! from the `.hlsl` files beside them, the code its container and hardware shader
//! interfaces reported for each, and `expected.txt`: the shader count and stage
//! name the reference reports, with the stage number this reader derives from the
//! container's DXIL part and the tool checked against that name.
//! `tools/check_console_container.py` regenerates them against a locally supplied
//! installation.
//!
//! The reader must find what the producer of these bytes found, not only what we
//! assume a container holds, so this test compares the program count, the stage
//! number and the instruction bytes with the recorded answers.

use super::{Dxbc, fssm, xdat};

/// The last dword of a hardware shader's code pads it to a 256-byte block.
const CODE_PADDING: [u8; 4] = 0xbf9f_0000u32.to_le_bytes();
const CODE_BLOCK_BYTES: usize = 256;

/// The names the console gives the stage numbers this fixture records. The
/// translator maps the same numbers to its own stage enum in
/// `tools/shader-compiler/src/lib.rs`, so a pair recorded wrongly here would
/// otherwise only surface as a wrong stage in translated output.
const STAGE_NAMES: [(u16, &str); 3] = [(0, "PS"), (1, "VS"), (5, "CS")];

struct Shader {
    index: u32,
    stage: String,
    kind: u16,
    code_bytes: usize,
}

struct Container {
    name: String,
    count: usize,
    shaders: Vec<Shader>,
}

fn fixture(name: &str) -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/console-container")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn recorded() -> Vec<Container> {
    let text = String::from_utf8(fixture("expected.txt")).expect("expected.txt is UTF-8");
    let mut containers: Vec<Container> = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        match fields.as_slice() {
            ["container", name, "shaders", count] => containers.push(Container {
                name: (*name).to_string(),
                count: count.parse().unwrap(),
                shaders: Vec::new(),
            }),
            ["shader", index, "stage", stage, "kind", kind, "code_bytes", size] => {
                let container = containers.last_mut().expect("a shader line follows its container");
                container.shaders.push(Shader {
                    index: index.parse().unwrap(),
                    stage: (*stage).to_string(),
                    kind: kind.parse().unwrap(),
                    code_bytes: size.parse().unwrap(),
                });
            }
            _ => {}
        }
    }
    containers
}

#[test]
fn reads_the_recorded_console_containers() {
    let containers = recorded();
    assert!(!containers.is_empty(), "the fixture records no container");
    for container in containers {
        let bytes = fixture(&format!("{}.dxbc", container.name));
        let directory = Dxbc::parse(&bytes).expect("the recorded container has a DXBC directory");
        let part = directory.chunk(b"DXIL").expect("the recorded container has a DXIL part");
        let payload = &bytes[part.offset..part.offset + part.size];
        // The stage number is the high half of the DXIL program header's first word.
        let version = u32::from_le_bytes(payload[..4].try_into().unwrap());
        let kind = (version >> 16) as u16;
        let programs = xdat::programs(&payload[24..]).expect("the recorded container has an XDAT program");
        assert_eq!(programs.len(), container.count,
                   "{}: recorded {} shaders", container.name, container.count);
        assert_eq!(container.shaders.len(), container.count, "{}: recorded shader lines", container.name);
        for shader in &container.shaders {
            assert_eq!(kind, shader.kind, "{}: stage number", container.name);
            let program = &programs[shader.index as usize];
            let decoded = fssm::decode(program)
                .unwrap_or_else(|reason| panic!("{} shader {}: {reason}", container.name, shader.index));
            let code = fixture(&format!("{}.{}.code", container.name, shader.index));
            assert_eq!(code.len(), shader.code_bytes, "{}: code length", container.name);
            assert_eq!(code.len() % CODE_BLOCK_BYTES, 0, "{}: code is a whole number of blocks",
                       container.name);
            // The reported code is the container's instruction region followed by
            // padding, so the region has to end exactly where the padding starts.
            // A trailing end-of-program word the decoder failed to strip, or one it
            // stripped from the program, then shows up as a non-padding dword.
            assert!(decoded.isa.len() <= decoded.isa_data.len(),
                    "{} shader {}: {} instruction bytes in a {} byte region", container.name,
                    shader.index, decoded.isa.len(), decoded.isa_data.len());
            assert!(decoded.isa_data.len() < code.len(),
                    "{} shader {}: the extracted region is {} of the {} reported code bytes, so it \
                     did not stop where the reference's padding starts",
                    container.name, shader.index, decoded.isa_data.len(), code.len());
            assert_eq!(&code[..decoded.isa.len()], decoded.isa.as_slice(),
                       "{} shader {}: instruction bytes differ from the recorded code",
                       container.name, shader.index);
            assert_eq!(&code[..decoded.isa_data.len()], decoded.isa_data.as_slice(),
                       "{} shader {}: instruction region differs from the recorded code",
                       container.name, shader.index);
            for word in code[decoded.isa_data.len()..].as_chunks::<4>().0 {
                assert_eq!(*word, CODE_PADDING, "{} shader {}: code is padded with one dword",
                           container.name, shader.index);
            }
        }
    }
}

#[test]
fn records_each_stage_name_against_its_stage_number() {
    for container in recorded() {
        for shader in &container.shaders {
            let expected = STAGE_NAMES.iter().find(|(kind, _)| *kind == shader.kind);
            let (_, name) = expected.unwrap_or_else(|| panic!("{}: unexpected stage number {}",
                                                              container.name, shader.kind));
            assert_eq!(&shader.stage, name, "{}: stage name for number {}",
                       container.name, shader.kind);
        }
    }
}
