//! The title's structure calls, answered with console-format structures for
//! its ray walks (`device::console_heap`, `TUXBOX_CONSOLE_STRUCTURES`).
//!
//! - A rehydration expands each packed structure with the geometry the call
//!   names (`packed_structure`, `title_geometry`) and places the result.
//! - A top-level build reads the title's instance records, writes the scene
//!   over the instances whose structure is placed (`tuxbox_bvh_layout`) and
//!   places it under the address the title builds at. The scene holds the
//!   places it names. A walk dispatched later finds it by the address the
//!   title binds.
//!
//! Structures the title builds from geometry while it runs are not placed
//! yet: their instances are left out of the scene.
use super::{Entry, packed_structure, title_geometry};
use crate::device::console_heap::{self, Placed};
use crate::device::{blas, ray_build};
use crate::diagnostics::log;
use std::sync::atomic::{AtomicU64, Ordering};
use tuxbox_bvh_layout::{Bounds, Instance, Structure, header, write_scene};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::IUnknown;

type Build = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC;

/// A D3D12 instance record.
const INSTANCE: usize = Instance::BYTES;
/// More instances than this are not read: no scene of the title comes near.
const LIMIT: usize = 1 << 20;

/// Whether the `count`-th of something is worth a line in the log.
fn told(count: u64) -> bool {
    count <= 16 || count.is_power_of_two()
}

/// The `count` instance records at `address`, and where they are kept.
///
/// # Safety
/// `owner` is the list's controlling guest device.
unsafe fn instance_records(
    owner: &IUnknown,
    address: u64,
    count: usize,
    indirect: bool,
) -> (&'static str, Option<Vec<u8>>) {
    if count > LIMIT {
        return ("too many to read", None);
    }
    let read = |address: u64, out: &mut [u8]| -> Option<&'static str> {
        // SAFETY: as this function's.
        if unsafe { super::read_upload(owner, address, out) }.is_ok() {
            return Some("an upload buffer");
        }
        crate::device::read_title_bytes(address, out).then_some("title memory")
    };
    let mut records = vec![0u8; count * if indirect { 8 } else { INSTANCE }];
    let Some(place) = read(address, &mut records) else {
        // SAFETY: as this function's.
        let gpu = unsafe { blas::default_instances(owner, address) }.is_ok();
        return (if gpu { "a buffer only the GPU reads" } else { "memory that cannot be read" }, None);
    };
    if !indirect {
        return (place, Some(records));
    }
    let mut out = vec![0u8; count * INSTANCE];
    for (pointer, record) in records.chunks_exact(8).zip(out.chunks_exact_mut(INSTANCE)) {
        if read(u64::from_le_bytes(core::array::from_fn(|byte| pointer[byte])), record).is_none() {
            return ("pointers to memory that cannot be read", None);
        }
    }
    (if place == "title memory" { "pointers in title memory" } else { "pointers in an upload buffer" }, Some(out))
}

/// The expansion of one entry of a rehydration call.
///
/// # Safety
/// `build` is the title's description, live for the call.
unsafe fn expanded(build: &Build, alias: u64) -> Result<Vec<u8>, &'static str> {
    let inputs = &build.Inputs;
    // SAFETY: the title supplies the descriptions for the duration of the call.
    if inputs.Type != D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL || !unsafe { ray_build::valid(inputs) }
    {
        return Err("inputs that are not valid bottom-level inputs");
    }
    let packed = [build.SourceAccelerationStructureData, build.DestAccelerationStructureData, alias]
        .into_iter()
        .find_map(title_geometry::structure_at)
        .ok_or("the structure cannot be read")?;
    // SAFETY: `ray_build::valid` checked the layout and every pointer.
    let geometry = unsafe { title_geometry::read(inputs) }?;
    packed_structure::unpack(
        &packed,
        &|index, primitive| title_geometry::corners(&geometry, index, primitive),
        &|index| title_geometry::transform(&geometry, index),
    )
}

/// A rehydration call, before anything else is decided about it.
///
/// # Safety
/// `owner` is the list's controlling guest device; `builds` holds the
/// title's descriptions for the call, and `addresses` is null or holds as many.
pub(super) unsafe fn rehydrated(owner: &IUnknown, builds: &[Build], addresses: *const u64) {
    if !console_heap::enabled() {
        return;
    }
    static CALLS: AtomicU64 = AtomicU64::new(0);
    static PLACED: AtomicU64 = AtomicU64::new(0);
    static LEFT: AtomicU64 = AtomicU64::new(0);
    // SAFETY: as this function's.
    let (heap, device) = unsafe { blas::console(owner) };
    let mut placed = 0u64;
    for (index, build) in builds.iter().enumerate() {
        // SAFETY: `addresses` is not null here and holds an entry for each build (`# Safety`).
        let alias = if addresses.is_null() { 0 } else { unsafe { addresses.add(index).read_unaligned() } };
        // SAFETY: as this function's.
        let why = match unsafe { expanded(build, alias) } {
            Ok(bytes) if heap.structure(device, &[build.DestAccelerationStructureData, alias], &bytes) => {
                placed += 1;
                continue;
            }
            Ok(_) => "the buffer has no room",
            Err(why) => why,
        };
        let left = LEFT.fetch_add(1, Ordering::Relaxed) + 1;
        if told(left) {
            log(&format!(
                "console structures: the structure at {:#x} is not placed: {why} (#{left})",
                build.DestAccelerationStructureData
            ));
        }
    }
    let call = CALLS.fetch_add(1, Ordering::Relaxed) + 1;
    let total = PLACED.fetch_add(placed, Ordering::Relaxed) + placed;
    if call <= 8 || call.is_power_of_two() {
        let (_, _, used) = heap.totals();
        log(&format!(
            "console structures: rehydration call #{call} placed {placed} of {} structures ({total} placed and {} left out so far, {} MiB used)",
            builds.len(),
            LEFT.load(Ordering::Relaxed),
            used >> 20
        ));
    }
}

/// The bottom-level builds of a build call. A structure the title builds
/// from geometry while it runs is not written yet, so whatever was placed
/// under its address is no longer what the title has there.
///
/// # Safety
/// `owner` is the list's controlling guest device.
pub(super) unsafe fn built(owner: Option<&IUnknown>, entries: &[Entry]) {
    let Some(owner) = owner.filter(|_| console_heap::enabled()) else { return };
    // SAFETY: as this function's.
    let (heap, _) = unsafe { blas::console(owner) };
    for entry in entries {
        if entry.build.Inputs.Type == D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL {
            heap.forget(entry.build.DestAccelerationStructureData);
        }
    }
}

/// What a scene's instance record takes from a placed structure: its place
/// and, from its header, its root, the word of its leaf frame and its bounds.
fn structure(placed: &Placed) -> Structure {
    let word = |index: usize| u32::from_le_bytes(core::array::from_fn(|byte| placed.header[4 * index + byte]));
    let bound = |index: usize| f32::from_bits(word(header::BOUNDS + index));
    Structure {
        offset: placed.offset,
        root: word(header::ROOT),
        compression: word(header::COMPRESSION),
        bounds: Bounds { min: core::array::from_fn(bound), max: core::array::from_fn(|axis| bound(3 + axis)) },
    }
}

/// The top-level builds of a build call, before anything else is decided
/// about them.
///
/// # Safety
/// `owner` is the list's controlling guest device, and `entries` holds the
/// title's descriptions for the call.
pub(super) unsafe fn scenes(owner: Option<&IUnknown>, entries: &[Entry]) {
    let Some(owner) = owner.filter(|_| console_heap::enabled()) else { return };
    static SCENES: AtomicU64 = AtomicU64::new(0);
    // SAFETY: as this function's.
    let (heap, device) = unsafe { blas::console(owner) };
    for entry in entries {
        let build = &entry.build;
        if build.Inputs.Type != D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL {
            continue;
        }
        let number = SCENES.fetch_add(1, Ordering::Relaxed) + 1;
        let (destination, count) = (build.DestAccelerationStructureData, build.Inputs.NumDescs as usize);
        let indirect = build.Inputs.DescsLayout == D3D12_ELEMENTS_LAYOUT_ARRAY_OF_POINTERS;
        // SAFETY: a top-level build's inputs hold the address of its instances.
        let address = unsafe { build.Inputs.Anonymous.InstanceDescs };
        let (place, records) = if count == 0 {
            ("no instances", Some(Vec::new()))
        } else {
            // SAFETY: as this function's.
            unsafe { instance_records(owner, address, count, indirect) }
        };
        let Some(records) = records else {
            if told(number) {
                log(&format!(
                    "console scene #{number} at {destination:#x}: its {count} instance records are in {place}; the scene is not placed"
                ));
            }
            continue;
        };
        let (records, _) = records.as_chunks::<INSTANCE>();
        let instances: Vec<Instance> = records.iter().map(Instance::read).collect();
        // The places the scene's records name: it holds them while it is seen.
        let mut named = Vec::new();
        let scene = write_scene(&instances, |address| {
            let placed = heap.placed(address)?;
            named.push(placed.offset);
            Some(structure(&placed))
        });
        let bytes: Vec<u8> = scene.words.iter().flat_map(|word| word.to_le_bytes()).collect();
        let at = heap.scene(device, destination, &bytes, &named);
        if told(number) {
            log(&format!(
                "console scene #{number} at {destination:#x}: {count} instances in {place}; {} in the scene, {} inactive, {} without a placed structure, {} that cannot be written; {}",
                scene.active,
                scene.inactive,
                scene.missing,
                scene.refused,
                match at {
                    Some(at) => format!("{} bytes at offset {at:#x}", bytes.len()),
                    None => format!(
                        "{} bytes found no room in the buffer, or a structure was given up meanwhile",
                        bytes.len()
                    ),
                }
            ));
        }
    }
}

#[cfg(test)]
#[path = "../../tests/commands/console.rs"]
mod tests;
