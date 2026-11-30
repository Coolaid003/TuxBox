//! Signature queries used for raster-stage linkage and pixel shader outputs.

use crate::SigElement;
use crate::signature::signature;

const OUTPUTS: &[&[u8; 4]] = &[b"OSG1", b"OSG5", b"OSGN"];
const INPUTS: &[&[u8; 4]] = &[b"ISG1", b"ISGN"];

fn register_order(code: &[u8], tags: &[&[u8; 4]]) -> Option<Vec<SigElement>> {
    let mut elements = signature(code, tags)?;
    elements.sort_by_key(|element| (element.register, element.mask.trailing_zeros()));
    Some(elements)
}

/// Returns the producer's output parameters in register and component order.
#[must_use]
pub fn raster_outputs(code: &[u8]) -> Option<Vec<SigElement>> {
    register_order(code, OUTPUTS)
}

/// Returns indexed pixel input names in register and component order.
#[must_use]
pub fn pixel_input_order(code: &[u8]) -> Vec<String> {
    register_order(code, INPUTS).unwrap_or_default().into_iter().map(|element| semantic(&element)).collect()
}

/// Tests for a scalar unsigned integer in the x lane of SV_StencilRef0.
/// See the [HLSL stencil reference semantic](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/sv-stencilref).
#[must_use]
pub fn exports_stencil_reference(code: &[u8]) -> bool {
    const UINT32: u32 = 1;
    const STENCIL_REF: u32 = 69;
    signature(code, OUTPUTS).is_some_and(|elements| {
        elements.iter().any(|element| {
            element.sysval == STENCIL_REF && element.index == 0 && element.comp_type == UINT32 && element.mask == 1
        })
    })
}

/// Tests whether a semantic present at both stages moves registers, needs
/// components the producer did not allocate, or changes component type.
#[must_use]
pub fn has_packing_mismatch(producer: &[u8], pixel: &[u8]) -> bool {
    signature(producer, OUTPUTS).zip(signature(pixel, INPUTS)).is_some_and(|(outputs, inputs)| {
        inputs
            .iter()
            .any(|input| outputs.iter().any(|output| same_semantic(input, output) && mismatched(input, output)))
    })
}

/// Describes the first semantic present at both stages whose register, mask or
/// component type differs, in declaration order. `None` when every shared
/// semantic agrees, or when either signature cannot be read.
///
/// The driver's own line names the two semantics and, when Wine does not clip
/// it, their registers and masks; it never names the component type or the
/// stage pair that produced them. This names the record and the pair.
#[must_use]
pub fn packing_mismatch(producer: &[u8], pixel: &[u8]) -> Option<String> {
    let outputs = signature(producer, OUTPUTS)?;
    let inputs = signature(pixel, INPUTS)?;
    inputs.iter().find_map(|input| {
        outputs.iter().find_map(|output| {
            (same_semantic(input, output) && mismatched(input, output)).then(|| describe(input, output))
        })
    })
}

fn same_semantic(input: &SigElement, output: &SigElement) -> bool {
    input.index == output.index && input.name.eq_ignore_ascii_case(&output.name)
}

/// Whether one consumer record disagrees with the producer record for the same
/// semantic. Console interpolants are raw dwords, so only a system value keeps
/// its component type.
fn mismatched(input: &SigElement, output: &SigElement) -> bool {
    input.register != output.register
        || input.mask & !output.mask != 0
        || (input.sysval == 0 && input.comp_type != output.comp_type)
}

fn describe(input: &SigElement, output: &SigElement) -> String {
    let mut detail = format!("{} producer reg {} mask {:#x}", semantic(output), output.register, output.mask);
    detail.push_str(&format!(", consumer reg {} mask {:#x}", input.register, input.mask));
    if input.sysval == 0 && input.comp_type != output.comp_type {
        detail.push_str(&format!(
            ", component types {} and {}",
            component_type(output.comp_type),
            component_type(input.comp_type)
        ));
    }
    detail
}

/// The D3D register component type names of the values signature records hold.
fn component_type(value: u32) -> &'static str {
    match value {
        1 => "uint32",
        2 => "sint32",
        3 => "float32",
        _ => "unknown",
    }
}

fn semantic(element: &SigElement) -> String {
    format!("{}{}", element.name, element.index)
}

#[cfg(test)]
#[path = "tests/raster.rs"]
mod tests;
