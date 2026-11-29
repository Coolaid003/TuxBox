//! Console-format acceleration structures, as the title's own ray walks read
//! them from the node buffer (`t0, space901` of a translated walk).
//!
//! What is known of the format, and how:
//!
//! - Instance records, the triangle and box nodes and the structure header's
//!   bounds, root and leaf offset: `tools/reference/blas`, checked against
//!   serialized structures of the Matrix sample.
//! - Which of those fields ProjectScarlett's walks read, and how they use
//!   them: the 64 programs that contain `image_bvh_intersect_ray`. A field no
//!   walk reads is marked so; its value here is a guess or zero.
//!
//! Every structure starts at a 256-byte boundary of the buffer. The buffer's
//! first 256 bytes hold none, since walks test addresses against zero.
//! Node pointers are relative to the structure that holds them, in units of 64
//! bytes above a 3-bit type. An instance record's structure address is an
//! offset in the buffer, not in the scene: a walk reads the scene's own offset
//! from the runtime and continues at the record's without adding the two.
// Every unsafe block outside tests says why it is sound (rust-skills `unsafe-safety-comment`).
#![cfg_attr(
    not(test),
    deny(
        clippy::undocumented_unsafe_blocks,
        clippy::unwrap_used,
        clippy::cast_possible_truncation,
        clippy::cast_possible_wrap,
        clippy::cast_sign_loss,
        clippy::cast_lossless
    )
)]

mod scene;

pub use scene::{Instance, Scene, max_bytes, write_scene};

/// Structures, and the pages instance records name them by.
pub const ALIGNMENT: u64 = 256;
/// Nodes, and the unit of node pointers.
pub const BLOCK: usize = 64;
/// A node pointer's low bits: a four-way node with 32-bit boxes, 128 bytes.
pub const BOX32: u32 = 5;
/// A node pointer's low bits: a 128-byte instance record.
pub const INSTANCE: u32 = 6;
/// No child.
pub const NONE: u32 = u32::MAX;

/// Header words, counted in dwords from the start of a structure.
pub mod header {
    /// Blocks after the header. Not read by the walks.
    pub const BLOCKS: usize = 1;
    /// Leaves or instances. Not read by the walks.
    pub const ELEMENTS: usize = 3;
    /// Minimum then maximum corner. Not read by the walks.
    pub const BOUNDS: usize = 4;
    /// The root's node pointer. Walks take a value that is not positive as an
    /// empty structure.
    pub const ROOT: usize = 12;
    /// Byte offset of the first node the parent table covers.
    pub const NODES: usize = 13;
    /// Byte offset of the parent table: one node pointer for each block from
    /// `NODES` on, not positive for the root. A walk whose short stack
    /// overflowed climbs back through it.
    pub const PARENTS: usize = 14;
    /// Triangle compression. Not read by the walks.
    pub const COMPRESSION: usize = 15;
}

/// Instance record words.
pub mod record {
    /// Object to world, three rows of four.
    pub const TO_WORLD: usize = 0;
    /// Instance ID in bits 23:0, inclusion mask in bits 31:24.
    pub const ID_MASK: usize = 12;
    /// Hit group contribution in bits 23:0, D3D12 instance flags in 31:24.
    pub const CONTRIBUTION_FLAGS: usize = 13;
    /// The structure's root node pointer; bit 31 marks an identity rotation,
    /// for which walks apply only the translation.
    pub const ROOT: usize = 14;
    /// The structure's offset in the node buffer, over 256.
    pub const PAGE: usize = 15;
    /// World to object: the translation, then the rows of the 3x3 part.
    pub const TO_OBJECT: usize = 16;
    /// Position of the instance in the title's array.
    pub const INDEX: usize = 28;
    /// The record's own parent: instance records have no parent table entry.
    pub const PARENT: usize = 29;
    /// The structure's compression word. Not read by the walks.
    pub const COMPRESSION: usize = 30;
    /// Words of a record.
    pub const WORDS: usize = 32;
}

/// The compression word of a structure whose leaves are in its object space.
/// With any other the leaves have their own frame, which a record's world to
/// object rows have to include; that is not written yet.
pub const UNCOMPRESSED: u32 = 0x007f_7f7f;

/// An axis-aligned box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    /// Minimum corner.
    pub min: [f32; 3],
    /// Maximum corner.
    pub max: [f32; 3],
}

impl Bounds {
    /// Holds nothing; joining it with a box gives that box.
    pub const EMPTY: Self = Self { min: [f32::INFINITY; 3], max: [f32::NEG_INFINITY; 3] };

    /// The smallest box that holds both.
    #[must_use]
    pub fn join(self, other: Self) -> Self {
        Self {
            min: core::array::from_fn(|i| self.min[i].min(other.min[i])),
            max: core::array::from_fn(|i| self.max[i].max(other.max[i])),
        }
    }

    fn valid(&self) -> bool {
        (0..3).all(|i| self.min[i].is_finite() && self.max[i].is_finite() && self.min[i] <= self.max[i])
    }
}

/// What a scene needs to know of a bottom-level structure in the node buffer.
/// Whatever writes the structure supplies this; the scene reads none of its
/// nodes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Structure {
    /// Byte offset in the node buffer.
    pub offset: u64,
    /// The header's root node pointer.
    pub root: u32,
    /// The header's compression word. Scenes refuse any but `UNCOMPRESSED`.
    pub compression: u32,
    /// Object-space bounds that hold every triangle as it is now.
    pub bounds: Bounds,
}

impl Structure {
    /// Whether a walk can reach this structure through an instance record:
    /// raw buffer loads take a 32-bit offset, and the record keeps the root
    /// pointer's type and 26 bits of its block.
    fn reachable(&self) -> bool {
        self.offset != 0
            && self.offset.is_multiple_of(ALIGNMENT)
            && self.offset <= u64::from(u32::MAX)
            && matches!(self.root & 7, 0 | 4 | 5)
            && self.root >> 3 != 0
            && self.root < 1 << 29
            && self.compression == UNCOMPRESSED
            && self.bounds.valid()
    }
}
