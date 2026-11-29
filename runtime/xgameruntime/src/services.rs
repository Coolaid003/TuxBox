//! Offline platform services for a single local console user.
//!
//! Slot numbers come from the interfaces the console wrappers ask for, not from
//! the header order: undocumented methods sit between the documented ones (see
//! evidence/matrix-awakens/runtime-wrappers.csv and the runtime probe).
//! Only behaviour a title can observe offline is modelled: one signed-in adult
//! user with every privilege, a fully installed package, a local storage
//! folder, no network connectivity and an SDR display.
use super::{INVALID, OK, Object, POINTER, queue};
use std::collections::HashMap;
use std::ffi::{CString, c_void};
use std::sync::{LazyLock, Mutex};

const E_PENDING: i32 = 0x8000000Au32 as i32;
const NOT_FOUND: i32 = 0x80070490u32 as i32;
const INSUFFICIENT_BUFFER: i32 = 0x8007007au32 as i32;
const USER_ID: u64 = 0x0009_0000_0000_1001;
const LOCAL_ID: u64 = 1;

/// Serializes the tests that set the process environment.
#[cfg(test)]
pub(super) static TEST_ENV_LOCK: Mutex<()> = Mutex::new(());

/// The single local user. A user handle is the address of this value.
#[repr(C)]
struct User {
    magic: u64,
}
static USER: User = User { magic: 0x5458_4255_5345_5221 };

pub(super) fn user_handle() -> *mut c_void {
    core::ptr::from_ref(&USER).cast_mut().cast()
}

pub(super) fn is_user(handle: *mut c_void) -> bool {
    handle == user_handle()
}

// ---------------------------------------------------------------------------
// Asynchronous operations started by these services. XAsyncBlock layout:
// queue handle, context, completion callback, then internal storage.

#[derive(Clone, Copy)]
pub(super) enum Payload {
    Empty,
    User,
    SaveProvider,
    Mount,
}

struct Operation {
    status: i32,
    size: usize,
    payload: Payload,
    run_only: bool,
}

static OPERATIONS: LazyLock<Mutex<HashMap<usize, Operation>>> = LazyLock::new(Default::default);
static COMPLETED_RUN_KEYS: LazyLock<Mutex<std::collections::VecDeque<usize>>> = LazyLock::new(Default::default);
const MAX_COMPLETED_RUN_KEYS: usize = 4096;

fn record_completed_run(key: usize) {
    let mut q = COMPLETED_RUN_KEYS.lock().unwrap_or_else(|e| e.into_inner());
    q.push_back(key);
    let mut evicted = Vec::new();
    while q.len() > MAX_COMPLETED_RUN_KEYS {
        if let Some(old) = q.pop_front() {
            evicted.push(old);
        }
    }
    drop(q);
    if !evicted.is_empty() {
        let mut ops = OPERATIONS.lock().unwrap_or_else(|e| e.into_inner());
        for old in evicted {
            if ops.get(&old).is_some_and(|o| o.run_only && o.status != E_PENDING) {
                ops.remove(&old);
            }
        }
    }
}

type Completion = unsafe extern "system" fn(*mut c_void);

unsafe extern "system" fn deliver(block: *mut c_void, _canceled: bool) {
    // SAFETY: the guest keeps its XAsyncBlock alive until completion.
    let callback = unsafe { block.cast::<usize>().add(2).read() };
    if callback != 0 {
        let callback: Completion = unsafe { core::mem::transmute(callback) };
        unsafe { callback(block) };
    }
}

/// Record a completed operation and run the block's callback on its queue.
pub(super) unsafe fn complete(block: *mut c_void, status: i32, size: usize, payload: Payload) -> i32 {
    if block.is_null() {
        return INVALID;
    }
    let key = block as usize;
    let run_only = {
        let mut ops = OPERATIONS.lock().unwrap_or_else(|e| e.into_inner());
        let was_run_only = ops.get(&key).is_some_and(|o| o.run_only);
        ops.insert(key, Operation { status, size, payload, run_only: was_run_only });
        was_run_only
    };
    if run_only {
        record_completed_run(key);
    }
    // SAFETY: a nonnull XAsyncBlock begins with its queue handle.
    let queue = unsafe { block.cast::<usize>().read() };
    if unsafe { queue::submit_completion(queue, block, deliver) } != OK {
        // No usable queue: deliver synchronously, as the console does when the
        // completion port is immediate.
        unsafe { deliver(block, false) };
    }
    OK
}

/// XAsyncRun(async, work) (threading slot 6): run `work(async)` on the block's
/// work port, then complete with its result.
pub(super) unsafe extern "system" fn async_run(_: &Object, block: *mut c_void, work: *mut c_void) -> i32 {
    if block.is_null() || work.is_null() {
        return INVALID;
    }
    type Work = unsafe extern "system" fn(*mut c_void) -> i32;
    unsafe fn drop_run_record(ptr: usize) {
        if ptr != 0 {
            unsafe { drop(Box::from_raw(ptr as *mut (usize, usize))) };
        }
    }
    unsafe extern "system" fn run(record: *mut c_void, _canceled: bool) {
        // SAFETY: allocated below and consumed exactly once.
        let record = unsafe { Box::from_raw(record.cast::<(usize, usize)>()) };
        let block = record.0 as *mut c_void;
        let work: Work = unsafe { core::mem::transmute(record.1) };
        let status = unsafe { work(block) };
        unsafe { complete(block, status, 0, Payload::Empty) };
    }
    OPERATIONS.lock().unwrap_or_else(|e| e.into_inner())
        .insert(block as usize, Operation { status: E_PENDING, size: 0, payload: Payload::Empty, run_only: true });
    let queue = unsafe { block.cast::<usize>().read() };
    let record = Box::into_raw(Box::new((block as usize, work as usize)));
    let status = unsafe {
        queue::submit_port(queue, 0, record.cast(), run, std::time::Duration::ZERO, Some(drop_run_record))
    };
    if status != OK {
        unsafe { drop(Box::from_raw(record)) };
        OPERATIONS.lock().unwrap_or_else(|e| e.into_inner()).remove(&(block as usize));
    }
    status
}

/// XAsyncGetStatus (threading slot 3) for operations started here.
pub(super) unsafe extern "system" fn async_status(_: &Object, block: *mut c_void, wait: bool) -> i32 {
    loop {
        let status = match OPERATIONS.lock().unwrap_or_else(|e| e.into_inner()).get(&(block as usize)) {
            Some(operation) => operation.status,
            None => {
                super::report(format_args!("XAsyncGetStatus for an operation not started by TuxBox"));
                return INVALID;
            }
        };
        if status != E_PENDING || !wait {
            return status;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// XAsyncGetResultSize (threading slot 4).
pub(super) unsafe extern "system" fn async_result_size(_: &Object, block: *mut c_void, size: *mut usize) -> i32 {
    if size.is_null() {
        return POINTER;
    }
    let operations = OPERATIONS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(operation) = operations.get(&(block as usize)) else { return INVALID };
    unsafe { size.write(operation.size) };
    operation.status
}

/// XAsyncCancel (threading slot 5). Every operation here completes at once.
pub(super) extern "system" fn async_cancel(_: &Object, block: *mut c_void) {
    if !block.is_null() {
        OPERATIONS.lock().unwrap_or_else(|e| e.into_inner()).remove(&(block as usize));
        super::save::cancel(block);
    }
}

pub(super) fn take(block: *mut c_void) -> Result<Payload, i32> {
    let mut operations = OPERATIONS.lock().unwrap_or_else(|e| e.into_inner());
    match operations.get(&(block as usize)) {
        None => Err(INVALID),
        Some(operation) if operation.status == E_PENDING => Err(E_PENDING),
        Some(operation) if operation.status < 0 => {
            let status = operation.status;
            operations.remove(&(block as usize));
            Err(status)
        }
        Some(_) => Ok(operations.remove(&(block as usize)).map(|o| o.payload).ok_or(INVALID)?),
    }
}

// ---------------------------------------------------------------------------
// XUser (class 01acd177)

pub(super) unsafe extern "system" fn user_duplicate(_: &Object, user: *mut c_void, out: *mut *mut c_void) -> i32 {
    if out.is_null() { return POINTER; }
    if !is_user(user) { return INVALID; }
    unsafe { out.write(user_handle()) };
    OK
}
pub(super) extern "system" fn user_close(_: &Object, _user: *mut c_void) {}
pub(super) extern "system" fn user_compare(_: &Object, a: *mut c_void, b: *mut c_void) -> i32 {
    (a as isize).cmp(&(b as isize)) as i32
}
pub(super) unsafe extern "system" fn user_max_users(_: &Object, out: *mut u32) -> i32 {
    if out.is_null() { return POINTER; }
    unsafe { out.write(1) };
    OK
}
/// XUserAddAsync: every add request signs in the same local user.
pub(super) unsafe extern "system" fn user_add_async(_: &Object, options: u32, block: *mut c_void) -> i32 {
    super::report(format_args!("XUserAddAsync options {options:#x}: signing in the local user"));
    unsafe { complete(block, OK, 0, Payload::User) }
}
pub(super) unsafe extern "system" fn user_add_result(_: &Object, block: *mut c_void, out: *mut *mut c_void) -> i32 {
    if out.is_null() { return POINTER; }
    match take(block) {
        Ok(Payload::User) => {
            unsafe { out.write(user_handle()) };
            OK
        }
        Ok(_) => INVALID,
        Err(status) => status,
    }
}
pub(super) unsafe extern "system" fn user_local_id(_: &Object, user: *mut c_void, out: *mut u64) -> i32 {
    if out.is_null() { return POINTER; }
    if !is_user(user) { return INVALID; }
    unsafe { out.write(LOCAL_ID) };
    OK
}
pub(super) unsafe extern "system" fn user_find_by_local_id(_: &Object, id: u64, out: *mut *mut c_void) -> i32 {
    if out.is_null() { return POINTER; }
    if id != LOCAL_ID { return NOT_FOUND; }
    unsafe { out.write(user_handle()) };
    OK
}
pub(super) unsafe extern "system" fn user_id(_: &Object, user: *mut c_void, out: *mut u64) -> i32 {
    if out.is_null() { return POINTER; }
    if !is_user(user) { return INVALID; }
    unsafe { out.write(USER_ID) };
    OK
}
pub(super) unsafe extern "system" fn user_find_by_id(_: &Object, id: u64, out: *mut *mut c_void) -> i32 {
    if out.is_null() { return POINTER; }
    if id != USER_ID { return NOT_FOUND; }
    unsafe { out.write(user_handle()) };
    OK
}
pub(super) unsafe extern "system" fn user_is_guest(_: &Object, user: *mut c_void, out: *mut bool) -> i32 {
    if out.is_null() { return POINTER; }
    if !is_user(user) { return INVALID; }
    unsafe { out.write(false) };
    OK
}
/// XUserState::SignedIn is 0.
pub(super) unsafe extern "system" fn user_state(_: &Object, user: *mut c_void, out: *mut u32) -> i32 {
    if out.is_null() { return POINTER; }
    if !is_user(user) { return INVALID; }
    unsafe { out.write(0) };
    OK
}
/// XUserCheckPrivilege: every privilege is granted offline.
pub(super) unsafe extern "system" fn user_check_privilege(
    _: &Object, user: *mut c_void, _options: u32, _privilege: u32, has: *mut bool, reason: *mut u32,
) -> i32 {
    if has.is_null() { return POINTER; }
    if !is_user(user) { return INVALID; }
    unsafe { has.write(true) };
    if !reason.is_null() { unsafe { reason.write(0) } };
    OK
}
/// XUserRegisterForChangeEvent: the single user never changes.
pub(super) unsafe extern "system" fn user_register_change(
    _: &Object, _queue: usize, _context: *mut c_void, _callback: *mut c_void, token: *mut u64,
) -> i32 {
    if token.is_null() { return POINTER; }
    unsafe { token.write(next_token()) };
    OK
}
pub(super) extern "system" fn user_unregister_change(_: &Object, _token: u64, _wait: bool) -> bool {
    true
}

fn next_token() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static TOKEN: AtomicU64 = AtomicU64::new(0x100);
    TOKEN.fetch_add(1, Ordering::Relaxed)
}

// ---------------------------------------------------------------------------
// XGame (class 973a344e)

fn title_id() -> u32 {
    static ID: LazyLock<u32> = LazyLock::new(|| {
        let config = std::env::current_exe().ok()
            .and_then(|exe| std::fs::read_to_string(exe.with_file_name("MicrosoftGame.Config")).ok())
            .unwrap_or_default();
        config.split_once("<TitleId>")
            .and_then(|(_, rest)| rest.split_once('<'))
            .and_then(|(id, _)| u32::from_str_radix(id.trim(), 16).ok())
            .unwrap_or(0)
    });
    *ID
}

pub(super) unsafe extern "system" fn game_title_id(_: &Object, out: *mut u32) -> i32 {
    if out.is_null() { return POINTER; }
    unsafe { out.write(title_id()) };
    OK
}

// ---------------------------------------------------------------------------
// XPackage (class af406016)

fn package_name() -> String {
    let config = std::env::current_exe().ok()
        .and_then(|exe| std::fs::read_to_string(exe.with_file_name("MicrosoftGame.Config")).ok())
        .unwrap_or_default();
    config.split_once("<Identity Name=\"")
        .and_then(|(_, rest)| rest.split_once('"'))
        .map_or_else(|| format!("{:08X}", title_id()), |(name, _)| name.to_owned())
}

/// XPackageGetCurrentProcessPackageIdentifier(size, buffer).
pub(super) unsafe extern "system" fn package_identifier(_: &Object, size: usize, buffer: *mut u8) -> i32 {
    super::report(format_args!("called package_identifier"));
    if buffer.is_null() { return POINTER; }
    let mut name = package_name().into_bytes();
    name.truncate(32);
    if size <= name.len() { return INSUFFICIENT_BUFFER; }
    unsafe {
        core::ptr::copy_nonoverlapping(name.as_ptr(), buffer, name.len());
        buffer.add(name.len()).write(0);
    }
    OK
}
/// XPackageIsPackagedProcess.
pub(super) extern "system" fn package_is_packaged(_: &Object) -> bool {
    super::report(format_args!("called package_is_packaged: {}", packaged_process()));
    packaged_process()
}
/// Whether this process has an installation identity, which is what
/// XPackageIsPackagedProcess reports. The launcher sets TUXBOX_PACKAGED for a
/// launch whose executable resolves inside a package root, and a value set by
/// hand wins, so a title can also be run down the loose-file path on purpose.
fn packaged_process() -> bool {
    std::env::var_os("TUXBOX_PACKAGED").is_some_and(|v| v == "1")
}

/// Whether the launcher attached the package at the drive root. It records this
/// only after it takes the drive over, so a mount can hand out `G:\` only when
/// that path really is the package.
fn package_drive_mounted() -> bool {
    std::env::var_os("TUXBOX_WINE_PACKAGE_DRIVE").is_some_and(|path| !path.is_empty())
}
// Installation monitors report a complete, launchable package. Their
// notifications run on the queue named at creation.
static MONITOR: u8 = 0;
static MONITOR_QUEUE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// XPackageCreateInstallationMonitor(identifier, selectorCount, selectors,
/// minimumUpdateIntervalMs, queue, monitor*).
pub(super) unsafe extern "system" fn package_create_monitor(
    _: &Object, _identifier: *const u8, _count: u32, _selectors: *const c_void, _interval: u32,
    queue: usize, out: *mut *const u8,
) -> i32 {
    MONITOR_QUEUE.store(queue, std::sync::atomic::Ordering::Relaxed);
    super::report(format_args!("called package_create_monitor"));
    if out.is_null() { return POINTER; }
    unsafe { out.write(&raw const MONITOR) };
    OK
}
/// XPackageCloseInstallationMonitorHandle.
pub(super) extern "system" fn package_close_monitor(_: &Object, _monitor: *const u8) { super::report(format_args!("called package_close_monitor")); }
#[repr(C)]
struct PackageInstallationProgress {
    total_bytes: u64,
    installed_bytes: u64,
    launch_bytes: u64,
    launchable: bool,
    completed: bool,
}
const _: () = assert!(
    size_of::<PackageInstallationProgress>() == 32
        && core::mem::offset_of!(PackageInstallationProgress, launch_bytes) == 16
        && core::mem::offset_of!(PackageInstallationProgress, launchable) == 24
        && core::mem::offset_of!(PackageInstallationProgress, completed) == 25
);

/// XPackageGetInstallationProgress: { totalBytes, installedBytes, launchBytes: u64;
/// launchable, completed: bool }.
pub(super) unsafe extern "system" fn package_progress(_: &Object, _monitor: *const u8, out: *mut u8) {
    super::report(format_args!("called package_progress"));
    if out.is_null() { return; }
    unsafe {
        out.write_bytes(0, size_of::<PackageInstallationProgress>());
        out.cast::<PackageInstallationProgress>().write_unaligned(PackageInstallationProgress {
            total_bytes: 1,
            installed_bytes: 1,
            launch_bytes: 1,
            launchable: true,
            completed: true,
        });
    }
}
/// XPackageRegisterInstallationProgressChanged(monitor, context, callback, token):
/// the package is already complete, so report that once on the process queue.
pub(super) unsafe extern "system" fn package_register_progress(
    _: &Object, monitor: *const u8, context: *mut c_void, callback: *mut c_void, token: *mut u64,
) -> i32 {
    super::report(format_args!("called package_register_progress"));
    if callback.is_null() || token.is_null() { return POINTER; }
    type Changed = unsafe extern "system" fn(*mut c_void, *const u8);
    unsafe extern "system" fn notify(record: *mut c_void, _canceled: bool) {
        // SAFETY: allocated below and consumed exactly once.
        let record = unsafe { Box::from_raw(record.cast::<(usize, usize, usize)>()) };
        let callback: Changed = unsafe { core::mem::transmute(record.0) };
        super::report(format_args!("delivering installation progress to callback {:#x}", record.0));
        unsafe { callback(record.1 as *mut c_void, record.2 as *const u8) };
        super::report(format_args!("installation progress callback returned"));
    }
    unsafe fn drop_progress_record(ptr: usize) {
        if ptr != 0 {
            unsafe { drop(Box::from_raw(ptr as *mut (usize, usize, usize))) };
        }
    }
    unsafe { token.write(next_token()) };
    let record = Box::into_raw(Box::new((callback as usize, context as usize, monitor as usize)));
    // Deliver after the title has recorded this registration's token.
    let queue = MONITOR_QUEUE.load(std::sync::atomic::Ordering::Relaxed);
    super::report(format_args!("installation progress queued on queue {queue:#x}"));
    if unsafe {
        queue::submit_completion_after(
            queue,
            record.cast(),
            notify,
            std::time::Duration::from_millis(100),
            Some(drop_progress_record),
        )
    } != OK {
        unsafe { drop(Box::from_raw(record)) };
    }
    OK
}

/// XPackageEnumeratePackages(kind, scope, context, callback). Offline there is
/// no installed DLC or related package to report; the title enumerates
/// Content/ThisOnly and an empty, successful enumeration means "none owned".
pub(super) extern "system" fn package_enumerate(
    _: &Object, kind: u32, scope: u32, _context: *mut c_void, callback: *mut c_void,
) -> i32 {
    super::report(format_args!("called package_enumerate kind {kind} scope {scope}"));
    if callback.is_null() { return POINTER; }
    OK
}

// ---------------------------------------------------------------------------
// Mounts. XPackageGetMountPath*, XPackageCloseMountHandle, the asynchronous
// package mount and the persistent local storage mount all share one handle
// table. A handle is a table key, so a closed or foreign handle is refused
// rather than dereferenced, and closing one twice does nothing.

/// Installed content is the package the launcher attaches at the drive root.
const PACKAGE_MOUNT_PATH: &str = "G:\\";

struct Mount {
    path: CString,
}

static MOUNTS: LazyLock<Mutex<HashMap<usize, Mount>>> = LazyLock::new(Default::default);
static NEXT_MOUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0x4D4F_0010);

fn open_mount(path: &str) -> *mut c_void {
    let Ok(path) = CString::new(path) else { return core::ptr::null_mut() };
    let key = NEXT_MOUNT.fetch_add(0x10, std::sync::atomic::Ordering::Relaxed);
    MOUNTS.lock().unwrap_or_else(|e| e.into_inner()).insert(key, Mount { path });
    key as *mut c_void
}

fn mounted_path(handle: *const c_void) -> Option<CString> {
    if handle.is_null() {
        return None;
    }
    MOUNTS.lock().unwrap_or_else(|e| e.into_inner()).get(&(handle as usize)).map(|mount| mount.path.clone())
}

/// A package identifier the title passes, as text.
unsafe fn identifier_text(identifier: *const u8) -> Option<String> {
    if identifier.is_null() {
        return None;
    }
    unsafe { core::ffi::CStr::from_ptr(identifier.cast()) }.to_str().ok().map(str::to_owned)
}

fn is_this_package(identifier: &str) -> bool {
    identifier.eq_ignore_ascii_case(&package_name())
}

/// XPackageMountWithUiAsync(identifier, async). Offline the only content that
/// can be mounted is the running package, and only once the launcher has put it
/// on the drive root; any other identifier, or a package that is not attached,
/// names content this process cannot open.
pub(super) unsafe extern "system" fn package_mount(
    _: &Object, identifier: *const u8, block: *mut c_void,
) -> i32 {
    super::report(format_args!("called package_mount"));
    if block.is_null() { return INVALID; }
    let status = match unsafe { identifier_text(identifier) } {
        Some(name) if is_this_package(&name) && package_drive_mounted() => OK,
        Some(_) => {
            super::report(format_args!("package_mount refused: the package is not on the drive root"));
            NOT_FOUND
        }
        None => {
            super::report(format_args!("package_mount refused: no identifier"));
            NOT_FOUND
        }
    };
    unsafe { complete(block, status, 0, Payload::Mount) }
}

/// XPackageMountWithUiResult(async, mount*).
pub(super) unsafe extern "system" fn package_mount_result(
    _: &Object, block: *mut c_void, out: *mut *mut c_void,
) -> i32 {
    if out.is_null() { return POINTER; }
    match take(block) {
        Ok(Payload::Mount) => {
            let handle = open_mount(PACKAGE_MOUNT_PATH);
            if handle.is_null() { return INVALID; }
            unsafe { out.write(handle) };
            OK
        }
        Ok(_) => INVALID,
        Err(status) => status,
    }
}

/// XPackageGetMountPathSize(mount, pathSize*). The size includes the terminator.
pub(super) unsafe extern "system" fn mount_path_size(_: &Object, handle: *const c_void, out: *mut usize) -> i32 {
    if out.is_null() { return POINTER; }
    let Some(path) = mounted_path(handle) else { return INVALID };
    unsafe { out.write(path.as_bytes_with_nul().len()) };
    OK
}

/// XPackageGetMountPath(mount, pathSize, path).
pub(super) unsafe extern "system" fn mount_path(
    _: &Object, handle: *const c_void, size: usize, out: *mut u8,
) -> i32 {
    let Some(path) = mounted_path(handle) else { return INVALID };
    if out.is_null() { return POINTER; }
    let needed = path.as_bytes_with_nul().len();
    if size < needed { return INSUFFICIENT_BUFFER; }
    unsafe { core::ptr::copy_nonoverlapping(path.as_ptr().cast::<u8>(), out, needed) };
    OK
}

/// XPackageCloseMountHandle(mount). A stale handle is not an error.
pub(super) extern "system" fn close_mount(_: &Object, handle: *const c_void) {
    if !handle.is_null() {
        MOUNTS.lock().unwrap_or_else(|e| e.into_inner()).remove(&(handle as usize));
    }
}

fn gamertag_bytes(component: u32) -> Option<&'static [u8]> {
    match component {
        0 | 1 | 3 => Some(b"TuxBox\0"),
        2 => Some(b"\0"),
        _ => None,
    }
}

/// XUserGetGamertag(user, component, size, buffer, used) on interface cef4fac0.
pub(super) unsafe extern "system" fn user_gamertag(
    _: &Object, user: *mut c_void, component: u32, size: usize, buffer: *mut u8, used: *mut usize,
) -> i32 {
    if !is_user(user) { return INVALID; }
    let Some(name) = gamertag_bytes(component) else { return INVALID; };
    if !used.is_null() { unsafe { used.write(name.len()) } };
    if buffer.is_null() { return POINTER; }
    if size < name.len() { return INSUFFICIENT_BUFFER; }
    unsafe { core::ptr::copy_nonoverlapping(name.as_ptr(), buffer, name.len()) };
    OK
}

/// XUserGetAgeGroup: Adult (3).
pub(super) unsafe extern "system" fn user_age_group(_: &Object, user: *mut c_void, out: *mut u32) -> i32 {
    if out.is_null() { return POINTER; }
    if !is_user(user) { return INVALID; }
    unsafe { out.write(3) };
    OK
}

/// XPackageUnregisterInstallationProgressChanged and similar unregistrations.
pub(super) extern "system" fn unregister(_: &Object, _monitor: usize, _token: u64, _wait: bool) -> bool {
    super::report(format_args!("called unregister"));
    true
}

/// XSystemGetConsoleId(size, buffer, used): a stable local identifier.
pub(super) unsafe extern "system" fn system_console_id(_: &Object, size: usize, buffer: *mut u8, used: *mut usize) -> i32 {
    const ID: &[u8] = b"54555842-4F58-4C4F-4341-4C434F4E534F\0";
    let id = &ID[..ID.len()];
    if !used.is_null() { unsafe { used.write(id.len()) } };
    if buffer.is_null() { return POINTER; }
    if size < id.len() { return INSUFFICIENT_BUFFER; }
    unsafe { core::ptr::copy_nonoverlapping(id.as_ptr(), buffer, id.len()) };
    OK
}

/// XSystemGetAppSpecificDeviceId(size, buffer, used). ProjectScarlett passes
/// size 45, XSystemAppSpecificDeviceIdBytes: a base64 SHA-256 (44 chars) and
/// its terminator. A fixed local identifier, like the console id.
pub(super) unsafe extern "system" fn system_app_device_id(_: &Object, size: usize, buffer: *mut u8, used: *mut usize) -> i32 {
    const ID: &[u8] = b"VHV4Qm94TG9jYWxBcHBTcGVjaWZpY0RldmljZUlkMDA=\0";
    if !used.is_null() { unsafe { used.write(ID.len()) } };
    if buffer.is_null() { return POINTER; }
    if size < ID.len() { return INSUFFICIENT_BUFFER; }
    unsafe { core::ptr::copy_nonoverlapping(ID.as_ptr(), buffer, ID.len()) };
    OK
}

// ---------------------------------------------------------------------------
// XPersistentLocalStorage (class f4faf4d4)

pub(super) fn storage_path() -> String {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| "C:\\users\\Public".into());
    let path = format!("{base}\\TuxBox\\PersistentLocalStorage\\{:08X}\\", title_id());
    let _ = std::fs::create_dir_all(&path);
    path
}

#[repr(C)]
struct PersistentLocalStorageSpaceInfo {
    available_free_bytes: u64,
    total_free_bytes: u64,
    used_bytes: u64,
    total_bytes: u64,
}
const _: () = assert!(size_of::<PersistentLocalStorageSpaceInfo>() == 32);

/// XPersistentLocalStorageGetPathSize(size*).
pub(super) unsafe extern "system" fn storage_get_path_size(_: &Object, out: *mut usize) -> i32 {
    if out.is_null() { return POINTER; }
    unsafe { out.write(storage_path().len() + 1) };
    OK
}

/// XPersistentLocalStorageGetPath(size, buffer, used).
pub(super) unsafe extern "system" fn storage_get_path(_: &Object, size: usize, buffer: *mut u8, used: *mut usize) -> i32 {
    let path = storage_path();
    let needed = path.len() + 1;
    if !used.is_null() { unsafe { used.write(needed) } };
    if buffer.is_null() { return POINTER; }
    if size < needed { return INSUFFICIENT_BUFFER; }
    unsafe {
        core::ptr::copy_nonoverlapping(path.as_ptr(), buffer, path.len());
        buffer.add(path.len()).write(0);
    }
    super::report(format_args!("persistent local storage at {path}"));
    OK
}

/// XPersistentLocalStorageGetSpaceInfo(spaceInfo*).
pub(super) unsafe extern "system" fn storage_get_space_info(_: &Object, out: *mut u8) -> i32 {
    if out.is_null() { return POINTER; }
    const TOTAL: u64 = 1 << 30;
    unsafe {
        out.cast::<PersistentLocalStorageSpaceInfo>().write_unaligned(PersistentLocalStorageSpaceInfo {
            available_free_bytes: TOTAL,
            total_free_bytes: TOTAL,
            used_bytes: 0,
            total_bytes: TOTAL,
        });
    }
    OK
}

/// XPersistentLocalStorageMountForPackage(identifier, mount*): the folder the
/// path calls above report, handed back as the same handle the package mount
/// produces so XPackageGetMountPath* can read it.
pub(super) unsafe extern "system" fn storage_mount(
    _: &Object, identifier: *const u8, out: *mut *mut c_void,
) -> i32 {
    if out.is_null() { return POINTER; }
    let Some(name) = (unsafe { identifier_text(identifier) }) else { return NOT_FOUND };
    if !is_this_package(&name) {
        super::report(format_args!("storage_mount refused {name:?}: no persistent storage"));
        return NOT_FOUND;
    }
    let path = storage_path();
    let handle = open_mount(&path);
    if handle.is_null() { return INVALID; }
    unsafe { out.write(handle) };
    super::report(format_args!("persistent local storage mounted at {path}"));
    OK
}

// ---------------------------------------------------------------------------
// XNetworking (class 37e56907) and XDisplay (class 03f0fe74)

/// XNetworkingGetConnectivityHint: initialized, no connectivity.
pub(super) unsafe extern "system" fn network_hint(_: &Object, out: *mut u8) -> i32 {
    if out.is_null() { return POINTER; }
    // { level, cost, ianaInterfaceType: u32; networkInitialized,
    //   approachingDataLimit, overDataLimit, roaming: bool } = 16 bytes.
    unsafe {
        out.write_bytes(0, 16);
        out.cast::<u32>().write_unaligned(1); // XNetworkingConnectivityLevelHint::None
        out.add(12).write(1); // networkInitialized
    }
    OK
}
pub(super) unsafe extern "system" fn network_register(
    _: &Object, _queue: usize, _context: *mut c_void, _callback: *mut c_void, token: *mut u64,
) -> i32 {
    if !token.is_null() { unsafe { token.write(next_token()) } };
    OK
}
pub(super) extern "system" fn network_unregister(_: &Object, _token: u64, _wait: bool) -> bool {
    true
}

/// XDisplayTryEnableHdrMode: XDisplayHdrModeResult::Disabled (2).
pub(super) unsafe extern "system" fn display_try_hdr(_: &Object, _preference: u32, info: *mut c_void) -> u32 {
    if !info.is_null() {
        unsafe { info.cast::<u8>().write_bytes(0, 12) };
    }
    2
}

// ---------------------------------------------------------------------------
// XGameSave (class 704c3f58). One provider per process, stored in a folder
// beside the persistent local storage path.

static SAVE_PROVIDER: u8 = 0;

pub(super) fn save_root() -> String {
    let path = format!("{}GameSave\\", storage_path());
    let _ = std::fs::create_dir_all(&path);
    path
}

/// XGameSaveInitializeProvider(user, configurationId, syncOnDemand, provider*).
pub(super) unsafe extern "system" fn save_initialize(
    _: &Object, user: *mut c_void, _scid: *const u8, _sync_on_demand: bool, out: *mut *const u8,
) -> i32 {
    if out.is_null() { return POINTER; }
    if !is_user(user) { return INVALID; }
    let choice = super::save::use_containers();
    if choice != OK { return choice; }
    super::report(format_args!("game save provider at {}", save_root()));
    unsafe { out.write(&raw const SAVE_PROVIDER) };
    OK
}
/// XGameSaveInitializeProviderAsync(user, configurationId, syncOnDemand, async).
pub(super) unsafe extern "system" fn save_initialize_async(
    _: &Object, user: *mut c_void, _scid: *const u8, _sync_on_demand: bool, block: *mut c_void,
) -> i32 {
    if !is_user(user) { return INVALID; }
    let choice = super::save::use_containers();
    if choice != OK { return choice; }
    super::report(format_args!("game save provider (async) at {}", save_root()));
    unsafe { complete(block, OK, 0, Payload::SaveProvider) }
}
/// XGameSaveInitializeProviderResult(async, provider*).
pub(super) unsafe extern "system" fn save_initialize_result(_: &Object, block: *mut c_void, out: *mut *const u8) -> i32 {
    if out.is_null() { return POINTER; }
    match take(block) {
        Ok(Payload::SaveProvider) => {
            unsafe { out.write(&raw const SAVE_PROVIDER) };
            OK
        }
        Ok(_) => INVALID,
        Err(status) => status,
    }
}
pub(super) extern "system" fn save_close_provider(_: &Object, _provider: *const u8) {}

#[cfg(test)]
#[path = "tests/services.rs"]
mod tests;
