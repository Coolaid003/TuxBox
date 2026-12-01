//! Presenting the title's frames.
use super::*;

/// # Safety
///
/// The proxy contract (`proxy` module docs): the PresentX arguments, as `present_planes` describes them.
pub(super) unsafe extern "system" fn present(
    queue: &Queue,
    count: u32,
    planes: *const PresentPlane,
    params: *const PresentParameters,
) -> HRESULT {
    crate::device::placement::FRAME.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // SAFETY: the planes and parameters are the title's PresentX arguments (the proxy contract), as
    // `present_planes` requires.
    let result = unsafe { present_planes(queue, count, planes, params) };
    if result.is_err() {
        static FIRST: std::sync::Once = std::sync::Once::new();
        crate::diagnostics::log_once(&FIRST, || format!("PresentX failed planes={count} HRESULT={:#010x}", result.0));
        if result == windows::Win32::Graphics::Dxgi::DXGI_ERROR_ACCESS_LOST {
            // The desktop window was closed. A console title has no such event
            // and would otherwise wait for this frame's flip until its own
            // watchdog fires. Treat the close as a request to quit.
            crate::diagnostics::log_once(&std::sync::Once::new(), || {
                "presentation window closed; exiting title".into()
            });
            use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
            // SAFETY: the pseudo-handle names this process; ending it is the intended response to a closed
            // window.
            let _ = unsafe { TerminateProcess(GetCurrentProcess(), 0) };
        }
        // A rejected present still ends this frame for the title's pacing.
        if count >= 1
            // SAFETY: `planes` is null or holds `count >= 1` planes (the proxy contract).
            && let Some(plane) = unsafe { planes.as_ref() }
        {
            // SAFETY: `parent(&queue.parent)` is the queue's live guest device (commands module docs).
            unsafe { device::frame_events::display_flip(parent(&queue.parent), plane.token) };
        }
    }
    result
}

/// Several planes. Only the retail record has a size that lets a second plane follow it.
///
/// # Safety
///
/// As `present_planes`, with `count >= 2` retail records and non-null `params`.
unsafe fn present_composed(
    queue: &Queue,
    count: u32,
    planes: *const PresentPlane,
    params: *const PresentParameters,
) -> HRESULT {
    use crate::present::{Layer, MAX_LAYERS};
    if count as usize > MAX_LAYERS || params.is_null() {
        return E_NOTIMPL;
    }
    // SAFETY: `params` is non-null (checked above) and one parameter record (`# Safety`).
    let params = unsafe { &*params };
    if !(0.0..=100.0).contains(&params.immediate_threshold_percent) {
        return E_INVALIDARG;
    }
    // SAFETY: `planes` holds `count >= 2` retail records (`# Safety`).
    let plane = unsafe { &*planes };
    let mut layers = Vec::with_capacity(count as usize);
    for index in 0..count as usize {
        // SAFETY: `planes` holds `count` retail records when `params` is non-null (`# Safety`), and `index <
        // count`.
        let full = unsafe { &*planes.cast::<RetailPresentPlane>().add(index) };
        let prefix = &full.prefix;
        if prefix.resource_count == 0 || prefix.resources.is_null() {
            // A later plane without a texture shows nothing.
            if index != 0 {
                continue;
            }
            return E_INVALIDARG;
        }
        if prefix.resource_count != 1 {
            return E_NOTIMPL;
        }
        // SAFETY: the plane's one resource pointer is a live guest resource (`# Safety`), and
        // `parent(&queue.parent)` is the queue's live guest device (commands module docs).
        let Some(source) = (unsafe { device::resource(*prefix.resources, parent(&queue.parent)) }) else {
            return E_INVALIDARG;
        };
        // SAFETY: the source rectangle is null or one rectangle (`# Safety`).
        let from = unsafe { full.source_rects.as_ref() }.copied();
        // SAFETY: the destination is null or four floats (`# Safety`).
        let to = unsafe { full.destination.as_ref() }.copied();
        static SEEN: [std::sync::Once; MAX_LAYERS] = [const { std::sync::Once::new() }; MAX_LAYERS];
        // SAFETY: `source` is a live native resource; `GetDesc` only reads it.
        let desc = unsafe { source.GetDesc() };
        crate::diagnostics::log_once(&SEEN[index], || {
            format!(
                "present plane {index} of {count} {}x{} format {} token {} source {from:?} destination {to:?} color {} remaining {:?} parameters {:?}",
                desc.Width, desc.Height, desc.Format.0, prefix.token, full.color_space, full.remaining, params.options
            )
        });
        layers.push(Layer { source, from, to });
    }
    let result = queue.state.presentation.present(&queue.native, &layers);
    if result == S_OK {
        frame_heartbeat(plane.token);
    }
    // Frame pacing must advance even if the host present failed.
    // SAFETY: `parent(&queue.parent)` is the queue's live guest device (commands module docs).
    unsafe { device::frame_events::display_flip(parent(&queue.parent), plane.token) };
    result
}

/// Say every ten seconds how many frames reached the screen.
pub(super) fn frame_heartbeat(token: u64) {
    crate::title_watchdog::presented();
    static FRAMES: Mutex<Option<(std::time::Instant, u64, u64)>> = Mutex::new(None);
    let mut state = FRAMES.lock().unwrap_or_else(|e| e.into_inner());
    let (since, recent, total) = state.get_or_insert_with(|| (std::time::Instant::now(), 0, 0));
    *recent += 1;
    *total += 1;
    let elapsed = since.elapsed().as_secs_f32();
    if elapsed >= 10.0 {
        crate::diagnostics::log(&format!(
            "presented {recent} frames in {elapsed:.0}s, {total} in total, token={token}"
        ));
        *since = std::time::Instant::now();
        *recent = 0;
    }
}

/// # Safety
///
/// `planes` must be null or hold `count` plane records, retail records when `params` is non-null, each with
/// `resource_count` live guest resource pointers; `params` must be null or one parameter record.
pub(super) unsafe fn present_planes(
    queue: &Queue,
    count: u32,
    planes: *const PresentPlane,
    params: *const PresentParameters,
) -> HRESULT {
    let mut submitted = queue.state.submission.lock().unwrap_or_else(|e| e.into_inner());
    *submitted = true;
    let hr = HRESULT(queue.state.placement.error.load(Ordering::Acquire));
    if hr.is_err() {
        return hr;
    }
    if queue.state.kind != D3D12_COMMAND_LIST_TYPE_DIRECT {
        return E_NOTIMPL;
    }
    if count == 0 || planes.is_null() {
        return E_INVALIDARG;
    }
    if count > 1 {
        // several planes (Series S: scaled 3D picture and full-size interface), composed.
        // SAFETY: more than one plane comes with retail records and parameters (`# Safety`), as
        // `present_composed` requires.
        return unsafe { present_composed(queue, count, planes, params) };
    }
    // SAFETY: `planes` is non-null with a non-zero `count` (checked above) and holds `count` planes (`#
    // Safety`).
    let plane = unsafe { &*planes };
    if plane.resource_count == 0 || plane.resources.is_null() {
        return E_INVALIDARG;
    }
    if plane.resource_count != 1 {
        return E_NOTIMPL;
    }
    // SAFETY: the plane's one resource pointer is a live guest resource (`# Safety`), and
    // `parent(&queue.parent)` is the queue's live guest device (commands module docs).
    let Some(source) = (unsafe { device::resource(*plane.resources, parent(&queue.parent)) }) else {
        return E_INVALIDARG;
    };
    // SAFETY: `params` is null or one parameter record (`# Safety`).
    if let Some(params) = unsafe { params.as_ref() } {
        if !(0.0..=100.0).contains(&params.immediate_threshold_percent) {
            return E_INVALIDARG;
        }
        // SAFETY: with parameters, the plane is a retail record (`# Safety`).
        let full = unsafe { &*planes.cast::<RetailPresentPlane>() };
        // SAFETY: `source` is a live native resource; `GetDesc` only reads it.
        let desc = unsafe { source.GetDesc() };
        // SAFETY: the source rectangle is null or one rectangle (`# Safety`).
        let rect = unsafe { full.source_rects.as_ref() };
        // SAFETY: the destination is null or four floats (`# Safety`).
        let destination = unsafe { full.destination.as_ref() };
        static FIRST: std::sync::Once = std::sync::Once::new();
        crate::diagnostics::log_once(&FIRST, || {
            format!(
                "present plane {}x{} source {rect:?} destination {destination:?} color {} parameters {:?}",
                desc.Width, desc.Height, full.color_space, params.options
            )
        });
        if rect.is_some_and(|r| {
            r.left != 0
                || r.top != 0
                || u64::try_from(r.right).ok() != Some(desc.Width)
                || r.bottom.cast_unsigned() != desc.Height
        }) || destination.is_some_and(|r| *r != [0.0, 0.0, 1.0, 1.0])
            || full.color_space != 0
            || full.remaining != [0; 7]
            || params.options != [0; 7]
        {
            return E_NOTIMPL;
        }
    }
    let layers = [crate::present::Layer { source, from: None, to: None }];
    let result = queue.state.presentation.present(&queue.native, &layers);
    if result == S_OK {
        frame_heartbeat(plane.token);
    }
    // Frame pacing must advance even if the host present failed; the title
    // otherwise waits forever for this token's flip.
    // SAFETY: `parent(&queue.parent)` is the queue's live guest device (commands module docs).
    unsafe { device::frame_events::display_flip(parent(&queue.parent), plane.token) };
    if result == S_OK {
        static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        static EARLY: [std::sync::Once; 4] = [const { std::sync::Once::new() }; 4];
        if COUNT.load(Ordering::Relaxed) < EARLY.len() {
            let index = COUNT.fetch_add(1, Ordering::Relaxed);
            if let Some(site) = EARLY.get(index) {
                crate::diagnostics::log_once(site, || {
                    // SAFETY: the plane's resources array is non-null and has one entry (checked above).
                    format!("completed PresentX #{} token={} source={:p}", index + 1, plane.token, unsafe {
                        *plane.resources
                    })
                });
            }
        }
    }
    result
}
