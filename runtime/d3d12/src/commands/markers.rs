//! Values a command list writes to title memory, and the PIX events a title
//! inserts to name its own work.
use super::*;
use crate::diagnostics::gpu_trace;

// PIX event types and the layout of the event blob an `InsertGpuMarker` call
// carries: a header qword with the size, type and flags, the colour qword, then
// the NUL-terminated name.
pub(super) const EVENT_END: u8 = 0;
pub(super) const EVENT_BEGIN: u8 = 1;
pub(super) const EVENT_SET_MARKER: u8 = 2;
const EVENT_HEADER: usize = 8;
const EVENT_QWORDS: u64 = 0x7f;
const EVENT_TYPE_SHIFT: u32 = 7;
const EVENT_TYPE: u64 = 0x1f;
const EVENT_METADATA_SHIFT: u32 = 12;
const EVENT_METADATA: u64 = 0xff;
const EVENT_STRING_IS_ANSI: u64 = 0x2;

struct Event {
    kind: u8,
    text: Option<String>,
}

/// Read the name from a PIX event blob, or nothing when it is a form this
/// decoder does not know. The console's runtime writes the size in qwords
/// including the header; anything past the caller's buffer is not read.
fn decode_event(data: *const c_void, size: u32) -> Option<Event> {
    let size = size as usize;
    if data.is_null() || size < 2 * EVENT_HEADER {
        return None;
    }
    let mut header = [0u8; EVENT_HEADER];
    // SAFETY: the caller supplied at least two qwords.
    unsafe { ptr::copy_nonoverlapping(data.cast::<u8>(), header.as_mut_ptr(), EVENT_HEADER) };
    let header = u64::from_le_bytes(header);
    let qwords = (header & EVENT_QWORDS) as usize;
    let kind = ((header >> EVENT_TYPE_SHIFT) & EVENT_TYPE) as u8;
    let ansi = (header >> EVENT_METADATA_SHIFT) & EVENT_METADATA & EVENT_STRING_IS_ANSI != 0;
    if kind > EVENT_SET_MARKER || qwords < 2 || qwords * EVENT_HEADER > size {
        return None;
    }
    let bytes = (qwords - 2) * EVENT_HEADER;
    // SAFETY: the string lies inside the blob the caller declared.
    let text = unsafe { decode_string(data.cast::<u8>().add(2 * EVENT_HEADER), bytes, ansi) };
    Some(Event { kind, text })
}

/// A NUL-terminated ANSI or UTF-16 name in `bytes`, which the caller bounds.
unsafe fn decode_string(bytes: *const u8, len: usize, ansi: bool) -> Option<String> {
    // SAFETY: the caller declared `len` readable bytes at `bytes`.
    let bytes = unsafe { slice::from_raw_parts(bytes, len) };
    if ansi {
        let end = bytes.iter().position(|&byte| byte == 0).unwrap_or(bytes.len());
        let text = String::from_utf8_lossy(&bytes[..end]).into_owned();
        return (!text.is_empty()).then_some(text);
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|&unit| unit != 0)
        .collect();
    let text = String::from_utf16_lossy(&units);
    (!text.is_empty()).then_some(text)
}

/// Record one event against the handle that carried it. An event whose blob
/// this decoder does not know still opens or closes its range by opcode, so
/// nested names stay paired; an unknown opcode is a no-op.
fn note_event(owner: usize, opcode: u8, data: *const c_void, size: u32) {
    let event = decode_event(data, size);
    let (kind, text) = match event {
        Some(event) => (event.kind, event.text),
        None => (opcode, None),
    };
    match kind {
        EVENT_BEGIN => gpu_trace::begin_marker(owner, text.as_deref()),
        EVENT_SET_MARKER => gpu_trace::set_marker(owner, text.as_deref()),
        EVENT_END => gpu_trace::end_marker(owner),
        _ => {}
    }
}

/// Note a standard event a list or queue handler has already validated.
pub(super) fn note(owner: usize, opcode: u8, data: *const c_void, size: u32) {
    note_event(owner, opcode, data, size);
}

// InsertGpuMarker: the desktop command list has no such method, so the event
// is kept for the device-lost report and nothing reaches the GPU.
pub(super) unsafe extern "system" fn insert_gpu_marker(
    list: *mut c_void,
    opcode: u8,
    data: *const c_void,
    size: u32,
) {
    note_event(list.addr(), opcode, data, size);
}

// InsertTimingMarker: the event has no payload, only its type.
pub(super) unsafe extern "system" fn insert_timing_marker(list: *mut c_void, opcode: u8) {
    note_event(list.addr(), opcode, ptr::null(), 0);
}

pub(super) unsafe extern "system" fn queue_set_marker(
    queue: *mut c_void,
    _metadata: u32,
    data: *const c_void,
    size: u32,
) {
    note_event(queue.addr(), EVENT_SET_MARKER, data, size);
}

pub(super) unsafe extern "system" fn queue_begin_event(
    queue: *mut c_void,
    _metadata: u32,
    data: *const c_void,
    size: u32,
) {
    note_event(queue.addr(), EVENT_BEGIN, data, size);
}

pub(super) unsafe extern "system" fn queue_end_event(queue: *mut c_void) {
    note_event(queue.addr(), EVENT_END, ptr::null(), 0);
}

/// PIX capture needs the console's tooling transport, which TuxBox has no
/// counterpart for. Say so once and report the documented "not implemented"
/// result; a capture request must never abort the title.
fn capture_unsupported(what: &str) -> HRESULT {
    static ONCE: std::sync::Once = std::sync::Once::new();
    crate::diagnostics::log_once(&ONCE, || {
        format!("PIX capture is not available: {what} returns E_NOTIMPL")
    });
    E_NOTIMPL
}

pub(super) unsafe extern "system" fn capture_next_frame(
    _queue: *mut c_void,
    _flags: u32,
    _path: *const u16,
) -> HRESULT {
    capture_unsupported("PIXGpuCaptureNextFrame")
}

pub(super) unsafe extern "system" fn begin_capture(
    _queue: *mut c_void,
    _flags: u32,
    _path: *const u16,
) -> HRESULT {
    capture_unsupported("PIXGpuBeginCapture")
}

pub(super) unsafe extern "system" fn end_capture(_queue: *mut c_void) -> HRESULT {
    capture_unsupported("PIXGpuEndCapture")
}

// Write32BitValueBottomOfPipeX: store a value once earlier GPU work finishes.
// The flush argument selects console caches; the desktop driver manages its own.
pub(super) unsafe extern "system" fn write_marker(list: &List, address: u64, value: u32, _flush: u32, flags: u32) {
    let mut state = recording(list);
    if !state.can_record() {
        // Keep what a failed list would have written, to explain a stall.
        state.labels.push(memory_wait::Label::write(address, u64::from(value)));
        return;
    }
    let result = if flags != 0 || address == 0 || !address.is_multiple_of(4) {
        Err(E_INVALIDARG.into())
    } else {
        write_dword(list, &mut state, address, value)
            .map(|()| {
                state.record_write(address, 4);
                state.label_written(address, u64::from(value));
                memory_wait::trace_write("Write32BitValueBottomOfPipeX", address, 4, u64::from(value));
            })
    };
    if let Err(error) = result {
        crate::diagnostics::recording_error(format_args!(
            "Write32BitValueBottomOfPipeX address={address:#x} value={value:#x} flags={flags:#x}"
        ));
        state.error = error.code();
    }
}

// Write64BitValueBottomOfPipeX: a GPU timestamp, or a value such as the fence
// labels other queues wait on with Wait64BitValueX.
pub(super) unsafe extern "system" fn write_value64(list: &List, address: u64, value: u64, flush: u32, flags: u32) {
    let mut state = recording(list);
    if !state.can_record() {
        // Keep what a failed list would have written, to explain a stall.
        state.labels.push(memory_wait::Label::write(address, value));
        return;
    }
    let result = if address == 0 || !address.is_multiple_of(8) {
        Err(E_INVALIDARG.into())
    } else if flags == BOP_GPU_TIMESTAMP {
        queries::timestamp(list, &mut state, address)
    } else if flags != 0 {
        Err(E_NOTIMPL.into())
    } else {
        // Desktop immediate writes are 32 bits wide. Store the high half first,
        // so a counter below 2^32 changes in one step.
        write_dword(list, &mut state, address + 4, (value >> 32) as u32)
            .and_then(|()| write_dword(list, &mut state, address, value as u32))
            .map(|()| {
                state.record_write(address, 8);
                state.label_written(address, value);
                memory_wait::trace_write("Write64BitValueBottomOfPipeX", address, 8, value);
            })
    };
    if let Err(error) = result {
        crate::diagnostics::recording_error(format_args!(
            "Write64BitValueBottomOfPipeX address={address:#x} value={value:#x} flush={flush:#x} flags={flags:#x}"
        ));
        state.error = error.code();
    }
}

pub(super) fn write_dword(list: &List, state: &mut Recording, address: u64, value: u32) -> windows::core::Result<()> {
    let (resource, dest) = unsafe { device::command_buffer_address(parent(&list.parent), address, 4)? };
    if let Some(buffer) = &resource { raytracing::retain(state, &[buffer])?; }
    let write = D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: dest, Value: value };
    // Marker-out lands after preceding work, matching the bottom-of-pipe write contract.
    unsafe {
        state
            .native()
            .cast::<ID3D12GraphicsCommandList2>()?
            .WriteBufferImmediate(1, &write, Some(&D3D12_WRITEBUFFERIMMEDIATE_MODE_MARKER_OUT));
    }
    Ok(())
}

#[cfg(test)]
#[path = "../tests/commands/pix_markers.rs"]
mod tests;
