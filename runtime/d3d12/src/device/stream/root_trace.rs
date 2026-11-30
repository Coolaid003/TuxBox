//! Raster root tracing (TUXBOX_TRACE_RASTER_ROOTS) for pipeline streams.

/// With TUXBOX_TRACE_RASTER_ROOTS=1, tally how raster pipelines with several
/// root tables were created, logging the running totals every 128 pipelines.
pub(super) fn multi_table_trace(outcome: &'static str) {
    use std::collections::BTreeMap;
    use std::sync::{LazyLock, Mutex};
    static TOTALS: LazyLock<Mutex<BTreeMap<&'static str, u32>>> = LazyLock::new(Default::default);
    if !trace_raster_roots() {
        return;
    }
    let mut totals = TOTALS.lock().unwrap_or_else(|e| e.into_inner());
    *totals.entry(outcome).or_default() += 1;
    let seen: u32 = totals.values().sum();
    if seen == 1 || seen.is_multiple_of(128) {
        crate::diagnostics::log(&format!("multi-table raster roots after {seen} pipelines: {totals:?}"));
    }
}

/// Why a raster root with several tables was not reflected, for the trace.
pub(super) fn unresolved_reason(payload: &[u8], vertex: &[u8], pixel: &[u8]) -> &'static str {
    use tuxbox_dxbc::compute_table::{merge_raster_bindings, root_bindings};
    if !trace_raster_roots() {
        return "";
    }
    let Ok(sig) = tuxbox_dxbc::rootsig::parse_rts0(payload) else { return "root unparsed" };
    match (root_bindings(vertex, 1, &sig), root_bindings(pixel, 0, &sig)) {
        (None, None) => "both stages unresolved",
        (None, Some(_)) => "vertex unresolved",
        (Some(_), None) => "pixel unresolved",
        (Some(v), Some(p)) => {
            if merge_raster_bindings(v, p).is_none() {
                "stages disagree"
            } else {
                "root shape not reflected"
            }
        }
    }
}

fn trace_raster_roots() -> bool {
    static ON: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| std::env::var_os("TUXBOX_TRACE_RASTER_ROOTS").is_some());
    *ON
}

/// With TUXBOX_TRACE_RASTER_ROOTS=1, describe each distinct raster root
/// signature that does not reach a rooted shader translation.
pub(super) fn raster_root_diagnostic(payload: &[u8], reason: &str) {
    use std::collections::HashSet;
    use std::sync::{LazyLock, Mutex};
    static ON: LazyLock<bool> = LazyLock::new(|| std::env::var_os("TUXBOX_TRACE_RASTER_ROOTS").is_some());
    static SEEN: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);
    if !*ON {
        return;
    }
    let summary = match tuxbox_dxbc::rootsig::parse_rts0(payload) {
        Ok(sig) => format!(
            "v{} flags={:#x} static_samplers={} params={:?}",
            sig.version,
            sig.flags,
            sig.static_samplers.len(),
            sig.params.iter().map(|p| &p.kind).collect::<Vec<_>>()
        ),
        Err(e) => format!("unparsed ({e})"),
    };
    let line = format!("raster root without translation ({reason}): {summary}");
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.len() < 40 && seen.insert(line.clone()) {
        crate::diagnostics::log_once(&std::sync::Once::new(), || line);
    }
}
