//! A lane outside EXEC performs no memory access on the console, so its
//! index, offset and coordinate registers can hold anything. Structured,
//! typed and image loads read only for lanes inside EXEC, as raw loads do.
//! Encodings are from llvm-mc `-mcpu=gfx1030`.

use super::{Emitter, Res};
use crate::rdna2::disassemble;
use crate::{ShaderExtract, Stage};

fn compute_extract(words: &[u32]) -> ShaderExtract {
    let isa: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    ShaderExtract { flat_inputs: Vec::new(), flat_outputs: Vec::new(), half_inputs: Vec::new(),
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

const END: u32 = 0xbf810000;

/// The lines that read `resource` without testing the lane's EXEC bit first.
fn reads_outside_exec(hlsl: &str, resource: &str) -> Vec<String> {
    hlsl.lines()
        .filter(|line| line.find(resource).is_some_and(|at| !line[..at].contains("if (exec_lo & ")))
        .filter(|line| !line.trim_start().starts_with("//"))
        .map(str::to_string)
        .collect()
}

#[test]
fn image_loads_read_only_for_lanes_in_exec() {
    // image_load v[0:3], v[4:5], s[8:15] dmask:0xf dim:SQ_RSRC_IMG_2D
    let ex = compute_extract(&[0xf0000f08, 0x00020004, END]);
    let mut em = Emitter::new(&ex, disassemble(&ex.isa));
    em.res.insert(0, vec![Res::Tex(0, 1)]);
    em.tex.insert(0, 1);
    let op = em.insns[0].clone();
    assert_eq!(op.mnemonic, "image_load");
    em.emit_mimg(0, &op).unwrap();
    assert!(em.body.contains("tex0.Load("), "{}", em.body);
    assert_eq!(reads_outside_exec(&em.body, "tex0.Load("), Vec::<String>::new(), "{}", em.body);
}

/// `buffer_load_dword{,x4}` with IDXEN and OFFEN against structured buffer t0.
fn structured_load(words: [u32; 2]) -> String {
    let ex = compute_extract(&[words[0], words[1], END]);
    let mut em = Emitter::new(&ex, disassemble(&ex.isa));
    em.res.insert(0, vec![Res::Buf(0, false)]);
    let op = em.insns[0].clone();
    assert!(op.mnemonic.starts_with("buffer_load"), "{}", op.mnemonic);
    em.emit_mubuf(0, &op).unwrap();
    em.body
}

#[test]
fn structured_loads_read_only_for_lanes_in_exec() {
    // buffer_load_dword v3, v2, s[8:11], 0 idxen
    // buffer_load_dwordx4 v[4:7], v[2:3], s[8:11], 0 idxen offen
    // buffer_load_ubyte v3, v2, s[8:11], 0 idxen
    for words in [[0xe030_2000, 0x8002_0302], [0xe038_3000, 0x8002_0402], [0xe020_2000, 0x8002_0302]] {
        let body = structured_load(words);
        assert!(body.contains("sbuf0["), "{words:x?}:\n{body}");
        assert_eq!(reads_outside_exec(&body, "sbuf0["), Vec::<String>::new(), "{words:x?}:\n{body}");
    }
}

#[test]
fn typed_buffer_loads_read_only_for_lanes_in_exec() {
    // buffer_load_format_xyzw v[4:7], v2, s[8:11], 0 idxen
    let ex = compute_extract(&[0xe00c_2000, 0x8002_0402, END]);
    let mut em = Emitter::new(&ex, disassemble(&ex.isa));
    em.res.insert(0, vec![Res::TBuf(0, false)]);
    let op = em.insns[0].clone();
    assert_eq!(op.mnemonic, "buffer_load_format_xyzw");
    em.emit_mubuf(0, &op).unwrap();
    assert!(em.body.contains("stb0["), "{}", em.body);
    assert_eq!(reads_outside_exec(&em.body, "stb0["), Vec::<String>::new(), "{}", em.body);
}
