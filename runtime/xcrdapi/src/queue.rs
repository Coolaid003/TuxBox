use super::*;
use std::sync::atomic::AtomicBool;
use crate::{decode, diag};
use std::borrow::Cow;
use std::collections::VecDeque;
use std::ffi::{CStr, CString};
use std::os::windows::io::{FromRawHandle, IntoRawHandle, OwnedHandle};
use std::sync::Condvar;
use std::thread::{self, JoinHandle};
use windows::Win32::Graphics::Direct3D12::ID3D12Fence;
use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows::Win32::System::Threading::{CreateEventW, GetCurrentProcess, ResetEvent, SetEvent};

#[implement(IQueue2)]
struct Queue {
    shared: Arc<Shared>,
    worker: Mutex<Option<JoinHandle<()>>>,
    name: Option<CString>,
    source_type: u64,
    priority: i8,
    manual: bool,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    capacity: usize,
    priority: usize,
    error_event: OwnedHandle,
}

struct State {
    entries: VecDeque<Entry>,
    ready: usize,
    processing: bool,
    closed: bool,
    error_count: u32,
    first_error: Option<Box<ErrorRecord>>,
    /// Tags and cancel flags of the reads taken off the queue and not yet
    /// finished, so a cancellation still reaches them.
    in_flight: Vec<(u64, Arc<AtomicBool>)>,
}

enum Entry {
    Read(Read),
    Status(Arc<[AtomicI32]>, usize),
    Signal(ID3D12Fence, u64),
    Event(OwnedHandle),
    Invalid(HRESULT, u32),
}

enum Source {
    File(FileRead, u64),
    Memory(usize),
}

struct Read {
    source: Source,
    /// Physical page tokens and the byte offset into the first page.
    pages: Option<(Vec<u64>, usize)>,
    dest: usize,
    capacity: usize,
    size: usize,
    /// Bytes between the zlib and BCPack stages.
    intermediate: usize,
    options: u64,
    tag: u64,
    cancelled: Arc<AtomicBool>,
}

/// Options that need the source staged and decoded before it is written.
const DECODED: u64 = decode::ZLIB | decode::BCPACK;

// Borrowed process buffer addresses are valid until queue completion by the
// DirectStorage contract. The file is retained independently of its COM object.
unsafe fn capture(queue_type: u64, req: *const Request) -> Result<Read, HRESULT> {
    let req = unsafe { req.as_ref() }.ok_or(E_POINTER)?;
    const FROM_MEMORY: u64 = 1 << 22;
    // Bit 21: the destination is an array of 64 KiB physical page tokens,
    // written linearly from `page_offset` into the first page.
    const TO_PAGES: u64 = 1 << 21;
    if req.options & !(FROM_MEMORY | TO_PAGES | decode::ZLIB | decode::BCPACK) != 0
        || !decode::supported(req.options)
    {
        return Err(E_NOTIMPL);
    }
    // Snapshot the page array now as a fallback if the title clears or frees
    // it after enqueueing; `page_tokens` reads the array again at run time and
    // prefers every live non-zero entry.
    let pages = if req.options & TO_PAGES != 0 {
        if req.destination.is_null() {
            return Err(E_INVALIDARG);
        }
        let offset = usize::from(req.page_offset);
        let count = (offset + req.destination_size as usize).div_ceil(65536);
        let tokens = unsafe { core::slice::from_raw_parts(req.destination.cast::<u64>(), count) }.to_vec();
        Some((tokens, offset))
    } else {
        None
    };
    let memory = req.options & FROM_MEMORY != 0;
    if memory != (queue_type == 1)
        || req.destination.is_null()
        || req.source.is_null()
        || req.size == 0
        || req.destination_size == 0
        || (req.options & DECODED == 0 && req.size > req.destination_size)
        || (req.options & decode::ZLIB != 0 && req.options & decode::BCPACK != 0 && req.intermediate_size == 0)
    {
        return Err(E_INVALIDARG);
    }
    let source = if memory {
        Source::Memory(req.source as usize)
    } else {
        let file = unsafe { IUnknown::from_raw_borrowed(&req.source) }.ok_or(E_POINTER)?;
        let object = file
            .cast_object_ref::<StorageFile>()
            .map_err(|e| e.code())?;
        Source::File(object.backing.capture()?, req.offset)
    };
    Ok(Read {
        source,
        pages,
        dest: req.destination as usize,
        capacity: req.destination_size as usize,
        size: req.size as usize,
        intermediate: req.intermediate_size as usize,
        options: req.options,
        tag: req.tag,
        cancelled: Arc::new(AtomicBool::new(false)),
    })
}

unsafe extern "system" {
    fn ReadFile(
        file: *mut c_void,
        output: *mut u8,
        size: u32,
        got: *mut u32,
        overlapped: *mut Overlapped,
    ) -> i32;
}

#[repr(C)]
#[derive(Default)]
struct Overlapped {
    internal: usize,
    bytes: usize,
    offset: u64,
    event: usize,
}

/// Combines the enqueue-time snapshot with the live page array read when a
/// request runs. Every live non-zero token wins (a title may fill a zero
/// array or overwrite stale tokens from a reused array after `EnqueueRequest`
/// and before `Submit`); entries cleared to zero fall back to the snapshot.
fn merge_page_tokens(enqueued: &[u64], live: &mut [u64]) {
    for (now, seen) in live.iter_mut().zip(enqueued) {
        if *now == 0 {
            *now = *seen;
        }
    }
}

impl Read {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    /// Logs why this read failed and returns `hr`.
    fn failure(&self, stage: &str, hr: HRESULT, detail: &str) -> HRESULT {
        let pages = self.pages.as_ref().map(|(tokens, offset)| (tokens.as_slice(), *offset));
        let source = match self.source {
            Source::File(_, offset) => format!("file offset {offset:#x}"),
            Source::Memory(p) => format!("memory {p:#x}"),
        };
        let detail = if self.is_cancelled() { format!("{detail}; cancelled, not reported") } else { detail.to_owned() };
        diag::failure(self.options, stage, hr, &source, self.size, self.capacity, self.intermediate, pages, &detail);
        hr
    }

    /// The page tokens to write. ProjectScarlett enqueues some requests before
    /// it fills their page arrays — including arrays whose memory still holds
    /// an earlier request's non-zero tokens — and fills them before it submits.
    /// Read the live array when the request runs and prefer every live non-zero
    /// entry, falling back to the enqueue snapshot only when an entry was
    /// cleared to zero or the array is no longer readable.
    fn page_tokens<'a>(&self, tokens: &'a [u64]) -> Cow<'a, [u64]> {
        if tokens.is_empty() {
            return Cow::Borrowed(tokens);
        }
        let mut live = vec![0u64; tokens.len()];
        let mut got = 0;
        // ReadProcessMemory fails instead of faulting if the array is gone.
        let read = unsafe {
            ReadProcessMemory(
                GetCurrentProcess(),
                self.dest as *const c_void,
                live.as_mut_ptr().cast(),
                live.len() * size_of::<u64>(),
                Some(&mut got),
            )
        };
        if read.is_err() || got != live.len() * size_of::<u64>() {
            return Cow::Borrowed(tokens);
        }
        merge_page_tokens(tokens, &mut live);
        if live.as_slice() == tokens {
            return Cow::Borrowed(tokens);
        }
        let replaced = tokens
            .iter()
            .zip(&live)
            .any(|(&seen, &now)| seen != 0 && now != seen);
        if replaced {
            diag::replaced_pages(self.dest, tokens, &live);
        } else {
            diag::late_pages(self.dest, tokens, &live);
        }
        Cow::Owned(live)
    }

    fn execute(&self) -> Result<(), HRESULT> {
        if self.is_cancelled() {
            return Ok(());
        }
        // The title's staging size bounds one compressed read. Keep the limit,
        // but decode into a per-request buffer so reads can run in parallel.
        if self.options & DECODED != 0
            && matches!(self.source, Source::File(..))
            && let Some((limit, _)) = lock(&STAGING).as_ref()
            && self.size > *limit
        {
            return Err(self.failure("staging", E_OUTOFMEMORY, "source larger than the staging buffer"));
        }
        let mut local = Vec::new();
        let compressed = &mut local;
        let mut plain = Vec::new();
        let target = if self.options & DECODED != 0 {
            compressed
                .try_reserve_exact(self.size)
                .map_err(|_| self.failure("buffer", E_OUTOFMEMORY, ""))?;
            compressed.spare_capacity_mut().as_mut_ptr().cast::<u8>()
        } else if self.pages.is_some() {
            plain.try_reserve_exact(self.size).map_err(|_| self.failure("buffer", E_OUTOFMEMORY, ""))?;
            plain.resize(self.size, 0);
            plain.as_mut_ptr()
        } else {
            self.dest as *mut u8
        };
        match &self.source {
            Source::File(file, offset) => {
                // A synchronous Win32 handle with an explicit 64-bit OVERLAPPED
                // offset makes each read atomic w.r.t. concurrent offset reads.
                let mut ov = Overlapped {
                    offset: *offset,
                    ..Default::default()
                };
                let mut got = 0;
                {
                    let mut stats = storage_stats();
                    stats.pending_reads += 1;
                    stats.total_reads = stats.total_reads.saturating_add(1);
                }
                let success = unsafe {
                    ReadFile(
                        file.file.as_raw_handle(),
                        target,
                        self.size as u32,
                        &mut got,
                        &mut ov,
                    )
                };
                let result = if success == 0 {
                    Err(HRESULT::from_win32(unsafe { GetLastError() }.0))
                } else if got as usize != self.size {
                    Err(HRESULT::from_win32(ERROR_HANDLE_EOF.0))
                } else {
                    Ok(())
                };
                let mut stats = storage_stats();
                stats.pending_reads -= 1;
                stats.read_errors = stats.read_errors.saturating_add(u32::from(result.is_err()));
                drop(stats);
                result.map_err(|hr| self.failure("read", hr, &format!("got {got} bytes")))?;
            }
            Source::Memory(p) => unsafe { core::ptr::copy(*p as *const u8, target, self.size) },
        }
        if self.options & DECODED != 0 {
            // ReadFile or the copy above initialized every reported input byte.
            unsafe { compressed.set_len(self.size) };
            {
                let mut stats = storage_stats();
                stats.pending_decodes += 1;
                stats.total_decodes = stats.total_decodes.saturating_add(1);
            }
            let output = decode::run(compressed, self.options, self.capacity, self.intermediate);
            {
                let mut stats = storage_stats();
                stats.pending_decodes -= 1;
                stats.decode_errors = stats
                    .decode_errors
                    .saturating_add(u32::from(output.is_err()));
            }
            let output = output
                .map_err(|why| self.failure("decode", HRESULT::from_win32(ERROR_INVALID_DATA.0), &why))?;
            // A request cancelled while it ran may have lost its destination.
            if self.is_cancelled() {
                return Ok(());
            }
            if let Some((tokens, offset)) = &self.pages {
                let tokens = self.page_tokens(tokens);
                return write_pages(&tokens, *offset, &output).map_err(|hr| {
                    self.failure("pages", hr, &format!("{} bytes, array {:#x}, tokens at run {}", output.len(), self.dest, diag::tokens(&tokens)))
                });
            }
            // The title's own memory, written with a plain store. Memory the
            // title has not committed, or has released, would fault the whole
            // process there; an undecoded read into it fails in ReadFile.
            match unwritable(self.dest, output.len()) {
                Some((false, gap)) => {
                    return Err(self.failure(
                        "destination",
                        HRESULT::from_win32(ERROR_NOACCESS.0),
                        &format!("{} bytes at {:#x}: {gap}", output.len(), self.dest),
                    ));
                }
                // Committed but protected: whoever closed the pages may open
                // them on the store, so say what was seen and go on.
                Some((true, gap)) => {
                    static SEEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                    if SEEN.fetch_add(1, Ordering::Relaxed) < 16 {
                        debug(&format!("TuxBox xcrdapi: storing {} bytes at {:#x} although {gap}", output.len(), self.dest));
                    }
                }
                None => {}
            }
            unsafe {
                core::ptr::copy_nonoverlapping(output.as_ptr(), self.dest as *mut u8, output.len())
            };
            note_write(self.dest, output.len());
        } else if let Some((tokens, offset)) = &self.pages {
            if self.is_cancelled() {
                return Ok(());
            }
            let tokens = self.page_tokens(tokens);
            return write_pages(&tokens, *offset, &plain).map_err(|hr| {
                self.failure("pages", hr, &format!("{} bytes, array {:#x}, tokens at run {}", plain.len(), self.dest, diag::tokens(&tokens)))
            });
        } else {
            // The file was read, or the memory copied, straight to the destination.
            note_write(self.dest, self.size);
        }
        Ok(())
    }
}

fn signal_error(shared: &Shared, entry: &Entry, hr: HRESULT) {
    let mut state = lock(&shared.state);
    state.error_count = state.error_count.saturating_add(1);
    if state.first_error.is_none() {
        // The documented record consists exclusively of pointers, integers
        // and fixed-size strings, for which all-zero is an empty record.
        let mut r: Box<ErrorRecord> = Box::new(unsafe { core::mem::zeroed() });
        r.hr = hr.0;
        match entry {
            Entry::Read(read) => {
                r.options = read.options;
                r.destination = read.dest;
                r.destination_size = read.capacity as u32;
                r.size = read.size as u32;
                r.tag = read.tag;
                match read.source {
                    Source::File(_, offset) => r.offset = offset,
                    Source::Memory(p) => r.source = p,
                }
            }
            Entry::Invalid(_, kind) => r.kind = *kind,
            Entry::Status(..) => r.kind = 1,
            Entry::Event(_) => r.kind = 3,
            Entry::Signal(fence, value) => {
                r.kind = 2;
                r.options = fence.as_raw() as u64;
                r.destination = *value as usize;
            }
        }
        state.first_error = Some(r);
    }
    let _ = unsafe { SetEvent(HANDLE(shared.error_event.as_raw_handle())) };
}

fn consume(shared: &Shared) {
    let mut last_error = S_OK;
    loop {
        let mut state = lock(&shared.state);
        while state.ready == 0 && !state.closed {
            state = shared
                .changed
                .wait(state)
                .unwrap_or_else(|e| e.into_inner());
        }
        let Some(entry) = state.entries.pop_front() else {
            return;
        };
        state.ready -= 1;
        state.processing = true;
        // Reads between two status, signal or event entries may complete in
        // any order. Take the ready run of reads and execute it in parallel:
        // the console decompresses in hardware, one thread cannot keep up.
        if matches!(entry, Entry::Read(_)) {
            let mut batch = vec![entry];
            while batch.len() < 256 && state.ready > 0 && matches!(state.entries.front(), Some(Entry::Read(_))) {
                batch.extend(state.entries.pop_front());
                state.ready -= 1;
            }
            for entry in &batch {
                if let Entry::Read(r) = entry {
                    state.in_flight.push((r.tag, Arc::clone(&r.cancelled)));
                }
            }
            drop(state);
            let results = if batch.len() > 1 {
                execute_reads(shared, &batch)
            } else {
                vec![run_entry(shared, &batch[0], &mut last_error)]
            };
            for (entry, result) in batch.iter().zip(results) {
                finish(shared, entry, result, &mut last_error);
            }
            let mut state = lock(&shared.state);
            state.in_flight.clear();
            state.processing = false;
            drop(state);
            shared.changed.notify_all();
            continue;
        }
        drop(state);
        let result = run_entry(shared, &entry, &mut last_error);
        finish(shared, &entry, result, &mut last_error);
        lock(&shared.state).processing = false;
        shared.changed.notify_all();
    }
}

fn read_stats(shared: &Shared, req: &Read) -> Result<(), HRESULT> {
    {
        let mut stats = storage_stats();
        let p = &mut stats.priorities[shared.priority];
        p.pending += 1;
        p.requests = p.requests.saturating_add(1);
        p.source_bytes = p.source_bytes.saturating_add(req.size as u64);
        p.destination_bytes = p.destination_bytes.saturating_add(req.capacity as u64);
    }
    let result = req.execute();
    storage_stats().priorities[shared.priority].pending -= 1;
    result
}

fn execute_reads(shared: &Shared, batch: &[Entry]) -> Vec<Result<(), HRESULT>> {
    static WORKERS: std::sync::LazyLock<usize> = std::sync::LazyLock::new(|| {
        std::env::var("TUXBOX_STORAGE_THREADS").ok().and_then(|v| v.parse().ok())
            .unwrap_or_else(|| thread::available_parallelism().map_or(4, |n| n.get().min(8)))
            .max(1)
    });
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results: Vec<Mutex<Result<(), HRESULT>>> = batch.iter().map(|_| Mutex::new(Ok(()))).collect();
    thread::scope(|scope| {
        for _ in 0..(*WORKERS).min(batch.len()) {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(Entry::Read(req)) = batch.get(i) else { break };
                *lock(&results[i]) = read_stats(shared, req);
            });
        }
    });
    results.into_iter().map(|r| r.into_inner().unwrap_or_else(|e| e.into_inner())).collect()
}

fn finish(shared: &Shared, entry: &Entry, result: Result<(), HRESULT>, last_error: &mut HRESULT) {
    // A cancelled request does not count as a failure, even when it was
    // already running when the title cancelled it.
    if let Entry::Read(read) = entry
        && read.is_cancelled()
    {
        diag::cancelled(read.options, result.is_err());
        return;
    }
    if let Err(hr) = result {
        if let Entry::Read(read) = entry {
            diag::failed(read.options);
        }
        if last_error.is_ok() {
            *last_error = hr;
        }
        {
            let mut stats = storage_stats();
            stats.errors = stats.errors.saturating_add(1);
        }
        signal_error(shared, entry, hr);
    }
}

fn run_entry(shared: &Shared, entry: &Entry, last_error: &mut HRESULT) -> Result<(), HRESULT> {
    {
        let result = match entry {
            Entry::Read(req) => read_stats(shared, req),
            Entry::Status(values, i) => {
                let mut stats = storage_stats();
                let p = &mut stats.priorities[shared.priority];
                p.statuses = p.statuses.saturating_add(1);
                values[*i].store(last_error.0, Ordering::Release);
                *last_error = S_OK;
                Ok(())
            }
            Entry::Signal(fence, value) => {
                {
                    let mut stats = storage_stats();
                    let p = &mut stats.priorities[shared.priority];
                    p.fences = p.fences.saturating_add(1);
                }
                unsafe { fence.Signal(*value) }.map_err(|e| e.code())
            }
            Entry::Invalid(hr, _) => Err(*hr),
            Entry::Event(event) => {
                unsafe { SetEvent(HANDLE(event.as_raw_handle())) }.map_err(|e| e.code())
            }
        };
        result
    }
}

pub(super) unsafe fn create(desc: &QueueDesc, manual: bool) -> Result<IQueue2, HRESULT> {
    if desc.source_type > 1
        || (desc.source_type == 1 && desc.priority != 2)
        || !(-1..=2).contains(&desc.priority)
        || !(0x80..=0x2000).contains(&desc.capacity)
    {
        return Err(E_INVALIDARG);
    }
    let handle = unsafe { CreateEventW(None, true, false, None) }.map_err(|e| e.code())?;
    let shared = Arc::new(Shared {
        state: Mutex::new(State {
            entries: VecDeque::new(),
            ready: 0,
            processing: false,
            closed: false,
            error_count: 0,
            first_error: None,
            in_flight: Vec::new(),
        }),
        changed: Condvar::new(),
        capacity: desc.capacity as usize,
        priority: (desc.priority + 1) as usize,
        error_event: unsafe { OwnedHandle::from_raw_handle(handle.0) },
    });
    let run = Arc::clone(&shared);
    let worker = thread::Builder::new()
        .name("TuxBox storage".into())
        .spawn(move || consume(&run))
        .map_err(|_| E_OUTOFMEMORY)?;
    let name = if desc.name.is_null() {
        None
    } else {
        Some(unsafe { CStr::from_ptr(desc.name) }.to_owned())
    };
    {
        let mut stats = storage_stats();
        let p = &mut stats.priorities[(desc.priority + 1) as usize];
        p.queues += 1;
        p.peak_queues = p.peak_queues.max(p.queues);
        p.total_queues = p.total_queues.saturating_add(1);
    }
    Ok(Queue {
        manual,
        shared,
        worker: Mutex::new(Some(worker)),
        name,
        source_type: desc.source_type,
        priority: desc.priority,
    }
    .into())
}

impl Queue {
    fn enqueue(&self, entry: Entry) {
        let mut state = lock(&self.shared.state);
        while !state.closed
            && state.entries.len() + usize::from(state.processing) >= self.shared.capacity - 1
        {
            if !self.manual {
                state.ready = state.entries.len();
                self.shared.changed.notify_all();
            }
            state = self
                .shared
                .changed
                .wait(state)
                .unwrap_or_else(|e| e.into_inner());
        }
        if state.closed {
            return;
        }
        if let Entry::Status(v, i) = &entry {
            v[*i].store(E_PENDING.0, Ordering::Release);
        }
        state.entries.push_back(entry);
        if !self.manual && state.entries.len() - state.ready >= self.shared.capacity / 2 {
            state.ready = state.entries.len();
            self.shared.changed.notify_all();
        }
    }
    fn close(&self) {
        {
            let mut state = lock(&self.shared.state);
            state.closed = true;
            state.ready = state.entries.len();
            self.shared.changed.notify_all();
        }
        if let Some(worker) = lock(&self.worker).take() {
            let _ = worker.join();
            diag::flush();
        }
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        self.close();
        storage_stats().priorities[(self.priority + 1) as usize].queues -= 1;
    }
}

impl IQueue_Impl for Queue_Impl {
    unsafe fn EnqueueRequest(&self, req: *const Request) {
        let captured = unsafe { capture(self.source_type, req) };
        if let Some(r) = unsafe { req.as_ref() } {
            let refused = captured.as_ref().err().copied();
            diag::request(r.options, r.size, r.destination_size, r.intermediate_size, refused);
        }
        self.enqueue(captured.map_or_else(|e| Entry::Invalid(e, 0), Entry::Read));
    }
    unsafe fn EnqueueStatus(&self, array: *mut c_void, index: u32) {
        let entry = unsafe { IUnknown::from_raw_borrowed(&array) }
            .and_then(|u| u.cast_object_ref::<Status>().ok())
            .filter(|obj| (index as usize) < obj.values.len())
            .map(|obj| Entry::Status(Arc::clone(&obj.values), index as usize))
            .unwrap_or(Entry::Invalid(E_INVALIDARG, 1));
        self.enqueue(entry);
    }
    unsafe fn EnqueueSignal(&self, fence: *mut c_void, value: u64) {
        let entry = unsafe { IUnknown::from_raw_borrowed(&fence) }
            .and_then(|u| u.cast::<ID3D12Fence>().ok())
            .map(|f| Entry::Signal(f, value))
            .unwrap_or(Entry::Invalid(E_INVALIDARG, 2));
        self.enqueue(entry);
    }
    unsafe fn Submit(&self) {
        let mut s = lock(&self.shared.state);
        s.ready = s.entries.len();
        self.shared.changed.notify_all();
    }
    unsafe fn CancelRequestsWithTag(&self, mask: u64, value: u64) {
        let state = lock(&self.shared.state);
        let queued = state.entries.iter().filter_map(|e| match e {
            Entry::Read(r) => Some((r.tag, &r.cancelled)),
            _ => None,
        });
        let running = state.in_flight.iter().map(|(tag, flag)| (*tag, flag));
        for (tag, flag) in queued.chain(running) {
            if tag & mask == value {
                flag.store(true, Ordering::Release);
            }
        }
    }
    unsafe fn Close(&self) {
        self.close()
    }
    unsafe fn GetErrorEvent(&self) -> *mut c_void {
        self.shared
            .error_event
            .try_clone()
            .map_or(core::ptr::null_mut(), IntoRawHandle::into_raw_handle)
    }
    unsafe fn RetrieveErrorRecord(&self, record: *mut ErrorRecord) {
        if record.is_null() {
            return;
        }
        let mut s = lock(&self.shared.state);
        if let Some(mut first) = s.first_error.take() {
            first.count = s.error_count;
            unsafe { record.write(*first) };
        } else {
            unsafe {
                record.write_bytes(0, 1);
                (*record).kind = u32::MAX;
            }
        }
        s.error_count = 0;
        let _ = unsafe { ResetEvent(HANDLE(self.shared.error_event.as_raw_handle())) };
    }
    unsafe fn Query(&self, info: *mut QueueInfo) {
        if info.is_null() {
            return;
        }
        let s = lock(&self.shared.state);
        let desc = QueueDesc {
            source_type: self.source_type,
            priority: self.priority,
            capacity: self.shared.capacity as u16,
            name: self.name.as_ref().map_or(core::ptr::null(), |n| n.as_ptr()),
        };
        unsafe {
            info.write(QueueInfo {
                desc,
                empty: (self.shared.capacity - 1 - s.entries.len() - usize::from(s.processing))
                    as u16,
                until_submit: if self.manual {
                    u16::MAX
                } else {
                    (self.shared.capacity / 2 - (s.entries.len() - s.ready)) as u16
                },
            })
        };
    }
}

impl IQueue2_Impl for Queue_Impl {
    unsafe fn EnqueueSetEvent(&self, event: *mut c_void) {
        use std::os::windows::io::BorrowedHandle;
        let entry = if event.is_null() || event as isize == -1 {
            Entry::Invalid(E_INVALIDARG, 3)
        } else {
            unsafe { BorrowedHandle::borrow_raw(event) }
                .try_clone_to_owned()
                .map_or_else(
                    |e| {
                        Entry::Invalid(HRESULT::from_win32(e.raw_os_error().unwrap_or(1) as u32), 3)
                    },
                    Entry::Event,
                )
        };
        self.enqueue(entry);
    }
    unsafe fn Query1(&self, info: *mut QueueInfo1) {
        if info.is_null() {
            return;
        }
        let mut base = std::mem::MaybeUninit::uninit();
        unsafe {
            self.Query(base.as_mut_ptr());
            let base: QueueInfo = base.assume_init();
            info.write(QueueInfo1 {
                desc: QueueDesc1 {
                    desc: base.desc,
                    options: self.manual as u64,
                },
                empty: base.empty,
                until_submit: base.until_submit,
            });
        }
    }
}


pub(crate) fn debug(text: &str) {
    let line = std::ffi::CString::new(format!("{text}\n")).unwrap_or_default();
    unsafe { windows::Win32::System::Diagnostics::Debug::OutputDebugStringA(windows::core::PCSTR(line.as_ptr().cast())) };
}

/// The first part of `[address, address + bytes)` that is not committed and
/// writable, described for the log, with whether it is committed. None when a
/// store can write the whole range.
fn unwritable(address: usize, bytes: usize) -> Option<(bool, String)> {
    use windows::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, VirtualQuery};
    let Some(end) = address.checked_add(bytes) else {
        return Some((false, "the range wraps".to_owned()));
    };
    let mut at = address;
    while at < end {
        let mut info = MEMORY_BASIC_INFORMATION::default();
        let got = unsafe {
            VirtualQuery(Some(at as *const c_void), &mut info, size_of::<MEMORY_BASIC_INFORMATION>())
        };
        if got == 0 {
            return Some((false, format!("no memory information at {at:#x}")));
        }
        let region_end = (info.BaseAddress as usize).saturating_add(info.RegionSize);
        let committed = info.State == MEM_COMMIT;
        // PAGE_READWRITE, PAGE_WRITECOPY and their executable forms.
        let writable = committed
            && info.Protect.0 & PAGE_GUARD.0 == 0
            && matches!(info.Protect.0 & 0xff, 0x04 | 0x08 | 0x40 | 0x80);
        if !writable || region_end <= at {
            return Some((
                committed && region_end > at,
                format!(
                    "{:#x} bytes from offset {:#x} are not writable (state {:#x}, protection {:#x})",
                    region_end.min(end).saturating_sub(at),
                    at - address,
                    info.State.0,
                    info.Protect.0
                ),
            ));
        }
        at = region_end;
    }
    None
}

/// Tells XMem that a request wrote `bytes` at `address`, so that a placed
/// texture over XMem pages there is checked at its next use. XMem's write
/// watch sees these stores itself wherever it tracks the pages; this says so
/// for every destination. Other memory is not XMem's to track.
fn note_write(address: usize, bytes: usize) {
    type Note = unsafe extern "system" fn(u64, u64);
    static NOTE: std::sync::OnceLock<Option<Note>> = std::sync::OnceLock::new();
    let note = NOTE.get_or_init(|| unsafe {
        use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
        let module = GetModuleHandleW(windows::core::w!("xmem.dll")).ok()?;
        let proc = GetProcAddress(module, windows::core::s!("TuxBoxNotePhysicalWrite"))?;
        Some(core::mem::transmute::<_, Note>(proc))
    });
    if let Some(note) = note
        && bytes != 0
    {
        unsafe { note(address as u64, bytes as u64) };
    }
}

/// Write a decoded payload into physical pages through xmem's
/// `TuxBoxWritePhysicalPages`, which owns the page sections.
fn write_pages(tokens: &[u64], offset: usize, data: &[u8]) -> Result<(), HRESULT> {
    type Write = unsafe extern "system" fn(*const u64, usize, usize, *const u8, usize) -> i32;
    static WRITE: std::sync::OnceLock<Option<Write>> = std::sync::OnceLock::new();
    let write = WRITE.get_or_init(|| unsafe {
        use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
        let module = GetModuleHandleW(windows::core::w!("xmem.dll")).ok()?;
        let proc = GetProcAddress(module, windows::core::s!("TuxBoxWritePhysicalPages"))?;
        Some(core::mem::transmute::<_, Write>(proc))
    });
    let Some(write) = write else {
        debug("TuxBox xcrdapi: xmem.dll has no TuxBoxWritePhysicalPages; page destinations fail");
        return Err(E_NOTIMPL);
    };
    if unsafe { write(tokens.as_ptr(), tokens.len(), offset, data.as_ptr(), data.len()) } == 0 {
        return Err(HRESULT::from_win32(unsafe { GetLastError() }.0));
    }
    Ok(())
}

#[cfg(test)]
#[path = "tests/queue.rs"]
mod tests;
