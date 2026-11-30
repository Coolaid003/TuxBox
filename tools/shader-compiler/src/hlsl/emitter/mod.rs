//! The emitter's methods, by what they translate.
use super::*;

mod setup;
mod bindings;
mod analysis;
mod resources;
mod resource_block;
mod state;
mod control_flow;
mod values;
mod instruction;
mod exchange;
mod vector;
mod buffer;
mod buffer_ext;
mod geometry;
mod image;
mod image_operands;
mod export;
mod output;
mod scalar;
mod scalar_memory;
mod lds;
pub(in crate::hlsl) mod lds64;
pub(in crate::hlsl) mod flat_ext;
mod interpolation;
mod vector_exchange;
mod vector_wide;
mod vector_half;

pub(in crate::hlsl) use control_flow::not_skipping;
