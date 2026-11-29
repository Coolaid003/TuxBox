//! The record formats a replay reads back. `pso_replay_guest.cpp` decodes
//! `layout.bin` and `so.bin` field by field, so these tests pin the order and
//! width of those fields as well as the values.

use super::*;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA, D3D12_INPUT_ELEMENT_DESC, D3D12_SO_DECLARATION_ENTRY,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32G32B32_FLOAT;
use windows::core::PCSTR;

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    fn u32(&mut self) -> u32 {
        let value = u32::from_le_bytes(self.bytes[self.at..self.at + 4].try_into().unwrap());
        self.at += 4;
        value
    }

    fn u8(&mut self) -> u8 {
        let value = self.bytes[self.at];
        self.at += 1;
        value
    }

    fn name(&mut self) -> &'a [u8] {
        let length = self.u32() as usize;
        let name = &self.bytes[self.at..self.at + length];
        self.at += length;
        name
    }
}

fn element(name: &'static std::ffi::CStr, index: u32, slot: u32, offset: u32) -> D3D12_INPUT_ELEMENT_DESC {
    D3D12_INPUT_ELEMENT_DESC {
        SemanticName: PCSTR(name.as_ptr().cast()),
        SemanticIndex: index,
        Format: DXGI_FORMAT_R32G32B32_FLOAT,
        InputSlot: slot,
        AlignedByteOffset: offset,
        InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
        InstanceDataStepRate: 0,
    }
}

#[test]
fn a_layout_record_keeps_every_field_the_device_reads() {
    let elements = [element(c"POSITION", 0, 0, 0), element(c"TEXCOORD", 1, 1, 12)];
    let layout = D3D12_INPUT_LAYOUT_DESC {
        pInputElementDescs: elements.as_ptr(),
        NumElements: elements.len() as u32,
    };
    let bytes = encode_layout(&layout);
    let mut reader = Reader::new(&bytes);
    assert_eq!(reader.u32(), 2);
    for (expected, name) in elements.iter().zip([&b"POSITION"[..], &b"TEXCOORD"[..]]) {
        assert_eq!(reader.name(), name);
        assert_eq!(reader.u32(), expected.SemanticIndex);
        assert_eq!(reader.u32(), expected.Format.0 as u32);
        assert_eq!(reader.u32(), expected.InputSlot);
        assert_eq!(reader.u32(), expected.AlignedByteOffset);
        assert_eq!(reader.u32(), expected.InputSlotClass.0 as u32);
        assert_eq!(reader.u32(), expected.InstanceDataStepRate);
    }
    assert_eq!(reader.at, bytes.len());
}

#[test]
fn a_stream_output_record_keeps_the_names_and_strides() {
    let declarations = [D3D12_SO_DECLARATION_ENTRY {
        Stream: 0,
        SemanticName: PCSTR(c"SV_POSITION".as_ptr().cast()),
        SemanticIndex: 0,
        StartComponent: 0,
        ComponentCount: 4,
        OutputSlot: 0,
    }];
    let strides = [16u32];
    let output = D3D12_STREAM_OUTPUT_DESC {
        pSODeclaration: declarations.as_ptr(),
        NumEntries: 1,
        pBufferStrides: strides.as_ptr(),
        NumStrides: 1,
        RasterizedStream: 0,
    };
    let bytes = encode_stream_output(&output);
    let mut reader = Reader::new(&bytes);
    assert_eq!(reader.u32(), 1);
    assert_eq!(reader.u32(), 0);
    assert_eq!(reader.name(), b"SV_POSITION");
    assert_eq!(reader.u32(), 0);
    assert_eq!([reader.u8(), reader.u8(), reader.u8()], [0, 4, 0]);
    assert_eq!(reader.u32(), 1);
    assert_eq!(reader.u32(), 16);
    assert_eq!(reader.at, bytes.len());
}

#[test]
fn a_name_ignores_the_addresses_its_stream_holds() {
    let code = b"translated";
    let mut first = vec![0u8; 64];
    let mut second = first.clone();
    first[8..16].copy_from_slice(&0x1234_5678usize.to_le_bytes());
    second[8..16].copy_from_slice(&0xdead_beefusize.to_le_bytes());
    let stages = [(0usize, 8usize, &code[..])];
    assert_eq!(
        fingerprint(&first, &stages, &[8]),
        fingerprint(&second, &stages, &[8]),
        "two runs that record one pipeline must share its record"
    );
    let other = b"different";
    assert_ne!(
        fingerprint(&first, &stages, &[8]),
        fingerprint(&first, &[(0, 8, &other[..])], &[8]),
        "a changed shader must get its own record"
    );
}
