use super::super::{Images, Texture, color_plane, guest_read, upload};
use super::check_chunk;
use crate::device::heap::backing::{BackingRun, Exports, TEST_EXPORTS, TEST_SERIAL};
use crate::submit_profile::{Step, Tally};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};
use windows::Win32::System::Threading::GetCurrentThreadId;

#[test]
fn check_chunk_collects_all_changes_and_merges_profile() {
    let Some(device) = crate::device::placement::tests::hardware_device() else {
        println!("no hardware adapter");
        return;
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: 64,
        Height: 64,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT(0x105),
        Flags: D3D12_RESOURCE_FLAG_NONE,
        ..Default::default()
    };
    let plane = color_plane(&desc).unwrap();
    let stride = plane.size.next_multiple_of(65536.max(plane.alignment));
    let count = 64usize;
    let mem = unsafe { VirtualAlloc(None, stride as usize * (count + 1), MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) };
    assert!(!mem.is_null());
    let first = (mem as u64).next_multiple_of(65536.max(plane.alignment));
    let images = Arc::new(Images::default());
    let textures: Vec<Arc<Texture>> = (0..count)
        .map(|i| Texture::new(&device, &images, first + i as u64 * stride, &desc, None).unwrap())
        .collect();
    let mut tally = Tally::on();
    let mut scratch = guest_read::Scratch::default();
    let mut spares = upload::ByteSpares::default();
    let changes = check_chunk(&textures, 0, &mut tally, &mut scratch, &mut spares).unwrap();
    assert_eq!(changes.len(), count);
    assert_eq!(tally.units(Step::Digest).0, count as u64);
    unsafe { VirtualFree(mem, 0, MEM_RELEASE) }.unwrap();
}

static CALLER_TID: AtomicU64 = AtomicU64::new(0);
static ACCESS_CALLS: AtomicUsize = AtomicUsize::new(0);
static RELEASE_CALLS: AtomicUsize = AtomicUsize::new(0);
static WRONG_THREAD_ACCESS: AtomicUsize = AtomicUsize::new(0);
static WRONG_THREAD_RELEASE: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" fn fake_acquire(_base: u64, _bytes: u64, _backing: *mut u64, _hold: *mut u64) -> i32 {
    0
}

unsafe extern "system" fn fake_acquire_runs(
    _base: u64,
    _bytes: u64,
    _runs: *mut BackingRun,
    _count: *mut u32,
    _hold: *mut u64,
) -> i32 {
    0
}

unsafe extern "system" fn fake_access(
    base: u64,
    bytes: u64,
    runs: *mut BackingRun,
    count: *mut u32,
    hold: *mut u64,
) -> i32 {
    let tid = u64::from(unsafe { GetCurrentThreadId() });
    if tid != CALLER_TID.load(Ordering::Acquire) {
        WRONG_THREAD_ACCESS.fetch_add(1, Ordering::AcqRel);
    }
    ACCESS_CALLS.fetch_add(1, Ordering::AcqRel);
    unsafe {
        *runs = BackingRun { address: base, bytes };
        *count = 1;
        *hold = 1;
    }
    1
}

unsafe extern "system" fn fake_release(_hold: u64) {
    let tid = u64::from(unsafe { GetCurrentThreadId() });
    if tid != CALLER_TID.load(Ordering::Acquire) {
        WRONG_THREAD_RELEASE.fetch_add(1, Ordering::AcqRel);
    }
    RELEASE_CALLS.fetch_add(1, Ordering::AcqRel);
}

struct ExportsGuard;

impl Drop for ExportsGuard {
    fn drop(&mut self) {
        TEST_EXPORTS.set(None);
    }
}

#[test]
fn check_chunk_runs_xmem_access_only_on_caller_thread() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let Some(device) = crate::device::placement::tests::hardware_device() else {
        println!("no hardware adapter");
        return;
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: 64,
        Height: 64,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT(0x105),
        Flags: D3D12_RESOURCE_FLAG_NONE,
        ..Default::default()
    };
    let plane = color_plane(&desc).unwrap();
    let stride = plane.size.next_multiple_of(65536.max(plane.alignment));
    let count = 64usize;
    let mem = unsafe { VirtualAlloc(None, stride as usize * (count + 1), MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) };
    assert!(!mem.is_null());
    let first = (mem as u64).next_multiple_of(65536.max(plane.alignment));
    let images = Arc::new(Images::default());
    let textures: Vec<Arc<Texture>> = (0..count)
        .map(|i| Texture::new(&device, &images, first + i as u64 * stride, &desc, None).unwrap())
        .collect();

    CALLER_TID.store(u64::from(unsafe { GetCurrentThreadId() }), Ordering::Release);
    ACCESS_CALLS.store(0, Ordering::Release);
    RELEASE_CALLS.store(0, Ordering::Release);
    WRONG_THREAD_ACCESS.store(0, Ordering::Release);
    WRONG_THREAD_RELEASE.store(0, Ordering::Release);
    TEST_EXPORTS.set(Some(Exports::with_access(fake_acquire, fake_acquire_runs, fake_access, fake_release)));
    let _guard = ExportsGuard;

    let mut tally = Tally::on();
    let mut scratch = guest_read::Scratch::default();
    let mut spares = upload::ByteSpares::default();
    let changes = check_chunk(&textures, 0, &mut tally, &mut scratch, &mut spares).unwrap();
    assert_eq!(changes.len(), count);
    assert_eq!(ACCESS_CALLS.load(Ordering::Acquire), count);
    assert_eq!(RELEASE_CALLS.load(Ordering::Acquire), count);
    assert_eq!(WRONG_THREAD_ACCESS.load(Ordering::Acquire), 0);
    assert_eq!(WRONG_THREAD_RELEASE.load(Ordering::Acquire), 0);
    assert_eq!(tally.units(Step::Resolve).0, count as u64);
    assert_eq!(tally.units(Step::Digest).0, count as u64);
    unsafe { VirtualFree(mem, 0, MEM_RELEASE) }.unwrap();
}
