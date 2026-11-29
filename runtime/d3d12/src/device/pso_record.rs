//! Write the state of each created pipeline, so a replay can warm the driver's
//! caches without starting the title. On by default, into the guest's temp
//! directory; `TUXBOX_RECORD_PSOS=<dir>` chooses another folder and
//! `TUXBOX_RECORD_PSOS=0` turns it off.
//!
//! A title creates its pipelines again every launch, and the driver compiles
//! them again whenever their translated shaders change. vkd3d-proton and the
//! driver keep the results in their caches, but nothing can fill those caches
//! before the title asks for the pipeline. Recording the stream lets
//! `tools/pipeline-prep` create them offline.
//!
//! Each record holds the subobject stream exactly as it was handed to
//! `CreatePipelineState`, the bytecode of every stage the stream points at, and
//! where in the stream each of those pointers sits. The pointers in the stream
//! are meaningless in a record; a replay writes its own at the offsets named in
//! `recipe.txt`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use windows::Win32::Graphics::Direct3D12::{D3D12_PIPELINE_STATE_STREAM_DESC, D3D12_SHADER_BYTECODE};
use windows::core::Interface;

/// Pipelines kept per run. A title can create tens of thousands; the recorded
/// set only needs to cover the ones a launch waits for.
const LIMIT: usize = 512;
const STAGES: [&str; 8] = ["VS", "PS", "DS", "HS", "GS", "CS", "AS", "MS"];

/// Records kept on disk across runs. A record is only useful until the
/// translator changes, and never useful after, so the folder is trimmed to the
/// newest ones rather than growing for the life of a prefix.
const KEPT_ON_DISK: usize = 256;

/// Where records go: the folder named by `TUXBOX_RECORD_PSOS`, the guest's temp
/// directory by default, or nowhere when it is `0`.
fn directory() -> Option<PathBuf> {
    static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let directory = match std::env::var_os("TUXBOX_RECORD_PSOS") {
            Some(value) if value == "0" || value == "off" => return None,
            Some(value) if !value.is_empty() => PathBuf::from(value),
            _ => std::env::temp_dir().join("tuxbox_pipeline_recipes"),
        };
        trim(&directory);
        Some(directory)
    })
    .clone()
}

/// Keep the newest records and the root-signature cache; drop the rest. Runs
/// once per process, before the first record is written.
fn trim(directory: &Path) {
    let Ok(entries) = std::fs::read_dir(directory) else { return };
    let mut records: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|entry| entry.file_name() != "roots")
        .filter_map(|entry| {
            let modified = entry.metadata().ok()?.modified().ok()?;
            entry.file_type().ok()?.is_dir().then(|| (modified, entry.path()))
        })
        .collect();
    records.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, path) in records.into_iter().skip(KEPT_ON_DISK) {
        let _ = std::fs::remove_dir_all(path);
    }
}

/// Record one pipeline. `fields` are the stream's shader subobjects, as the
/// caller found them, so their offsets are read from the pointers themselves.
pub(super) fn capture(
    desc: &D3D12_PIPELINE_STATE_STREAM_DESC,
    fields: &[Option<*mut D3D12_SHADER_BYTECODE>; 8],
) {
    let Some(directory) = directory() else { return };
    static RECORDED: AtomicUsize = AtomicUsize::new(0);
    if RECORDED.load(Ordering::Relaxed) >= LIMIT {
        return;
    }
    let base = desc.pPipelineStateSubobjectStream as usize;
    let size = desc.SizeInBytes as usize;
    if base == 0 || size == 0 {
        return;
    }
    // SAFETY: the caller keeps the stream alive until CreatePipelineState
    // returns, and capture runs before that call.
    let stream = unsafe { std::slice::from_raw_parts(base as *const u8, size) };
    let mut stages = Vec::new();
    for (index, field) in fields.iter().enumerate() {
        let Some(field) = field else { continue };
        let offset = (*field as usize).wrapping_sub(base);
        if offset >= size {
            continue;
        }
        // SAFETY: the caller wrote this subobject into the stream above.
        let code = unsafe { **field };
        if code.pShaderBytecode.is_null() || code.BytecodeLength == 0 {
            continue;
        }
        // SAFETY: the bytecode outlives CreatePipelineState in the caller.
        let bytes =
            unsafe { std::slice::from_raw_parts(code.pShaderBytecode.cast::<u8>(), code.BytecodeLength as usize) };
        stages.push((index, offset, bytes));
    }
    if stages.is_empty() {
        return;
    }
    let Some(name) = fingerprint(stream, &stages) else { return };
    let folder = directory.join(&name);
    if folder.join("recipe.txt").is_file() {
        return;
    }
    if std::fs::create_dir_all(&folder).is_err() {
        return;
    }
    let written = (|| -> std::io::Result<()> {
        std::fs::write(folder.join("stream.bin"), stream)?;
        let mut recipe = String::new();
        recipe.push_str(&format!("size {size}\n"));
        for (index, offset, bytes) in &stages {
            let file = format!("{}.bin", STAGES[*index].to_lowercase());
            std::fs::write(folder.join(&file), bytes)?;
            recipe.push_str(&format!("stage {} {offset} {} {}\n", STAGES[*index], file, bytes.len()));
        }
        let mut handle = std::fs::File::create(folder.join("recipe.txt"))?;
        handle.write_all(recipe.as_bytes())
    })();
    if written.is_err() {
        let _ = std::fs::remove_dir_all(&folder);
        return;
    }
    RECORDED.fetch_add(1, Ordering::Relaxed);
}

/// A name that is the same for the same pipeline and differs otherwise.
fn fingerprint(stream: &[u8], stages: &[(usize, usize, &[u8])]) -> Option<String> {
    let mut joined = Vec::new();
    joined.extend_from_slice(stream);
    for (index, _, bytes) in stages {
        joined.extend_from_slice(&(*index as u32).to_le_bytes());
        joined.extend_from_slice(bytes);
    }
    let digest = super::shader_cache::source_digest(&joined)?;
    Some(digest[..16].to_owned())
}

/// Remember a created root signature's serialized bytes, so a compute pipeline
/// recorded later can name them. `CreateRootSignature` already has the bytes.
pub(super) fn note_root_signature(native: &windows::Win32::Graphics::Direct3D12::ID3D12RootSignature, bytes: &[u8]) {
    let Some(directory) = directory() else { return };
    let Some(digest) = super::shader_cache::source_digest(bytes) else { return };
    let folder = directory.join("roots");
    if folder.join(format!("{digest}.bin")).is_file() {
        return;
    }
    if std::fs::create_dir_all(&folder).is_err() {
        return;
    }
    if std::fs::write(folder.join(format!("{digest}.bin")), bytes).is_err() {
        return;
    }
    let key = native.as_raw() as usize;
    ROOTS.lock().unwrap_or_else(|e| e.into_inner()).push((key, digest));
}

static ROOTS: std::sync::Mutex<Vec<(usize, String)>> = std::sync::Mutex::new(Vec::new());

fn root_digest(native: Option<&windows::Win32::Graphics::Direct3D12::ID3D12RootSignature>) -> Option<String> {
    let key = native?.as_raw() as usize;
    ROOTS.lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(at, _)| *at == key)
        .map(|(_, digest)| digest.clone())
}

/// Record one compute pipeline as the title asked for it: its own bytecode and
/// the root signature the title supplied. Neither changes when the translator
/// does, so a replay compiled by a later build still matches the cache a launch
/// looks up. Preparation translates these with whatever translator is current.
pub(super) fn capture_compute_guest(
    guest: &[u8],
    translated: &[u8],
    root: Option<&[u8]>,
    node_mask: u32,
    flags: i32,
) {
    let Some(directory) = directory() else { return };
    static RECORDED: AtomicUsize = AtomicUsize::new(0);
    if RECORDED.load(Ordering::Relaxed) >= LIMIT {
        return;
    }
    let mut joined = guest.to_vec();
    if let Some(root) = root {
        joined.extend_from_slice(root);
    }
    let Some(digest) = super::shader_cache::source_digest(&joined) else { return };
    let folder = directory.join(&digest[..16]);
    if folder.join("recipe.txt").is_file() {
        return;
    }
    if std::fs::create_dir_all(&folder).is_err() {
        return;
    }
    let written = (|| -> std::io::Result<()> {
        std::fs::write(folder.join("guest.bin"), guest)?;
        std::fs::write(folder.join("cs.bin"), translated)?;
        let mut recipe = String::new();
        recipe.push_str("compute\n");
        recipe.push_str(&format!("node_mask {node_mask}\nflags {flags}\n"));
        recipe.push_str(&format!("shader cs.bin {}\n", translated.len()));
        recipe.push_str(&format!("guest guest.bin {}\n", guest.len()));
        if let Some(root) = root {
            std::fs::write(folder.join("root.bin"), root)?;
            recipe.push_str(&format!("root root.bin {}\n", root.len()));
        }
        let mut handle = std::fs::File::create(folder.join("recipe.txt"))?;
        handle.write_all(recipe.as_bytes())
    })();
    if written.is_err() {
        let _ = std::fs::remove_dir_all(&folder);
        return;
    }
    RECORDED.fetch_add(1, Ordering::Relaxed);
}
