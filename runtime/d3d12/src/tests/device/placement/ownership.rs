//! GPU ownership with a fake XMem guard: one that closes nothing, records
//! what it was asked, and stores into the fake's host pages.
use super::super::super::ownership::{self, Exports, Route, Tally as Owned, Trigger};
use super::{PAGE, Setup, desc, fake_runs};
use crate::device::placement::lock;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

/// Guards closed and not yet opened: cookie and cell.
static CLOSED: Mutex<Vec<(u64, Box<AtomicU32>)>> = Mutex::new(Vec::new());
static REFUSE: AtomicU32 = AtomicU32::new(0);
static STORED: AtomicU64 = AtomicU64::new(0);

unsafe extern "system" fn fake_guard(_address: u64, _bytes: u64, cookie: u64, cell: *mut *const AtomicU32) -> u32 {
    let refuse = REFUSE.load(Ordering::Acquire);
    if refuse != 0 {
        return refuse;
    }
    let boxed = Box::new(AtomicU32::new(0));
    unsafe { cell.write(&*boxed) };
    CLOSED.lock().unwrap().push((cookie, boxed));
    0
}

unsafe extern "system" fn fake_store(cookie: u64, address: u64, data: *mut u8, len: usize, runs: *const [u64; 2], count: usize) -> i32 {
    if !CLOSED.lock().unwrap().iter().any(|guard| guard.0 == cookie) {
        return 0;
    }
    let data = unsafe { std::slice::from_raw_parts_mut(data, len) };
    let runs = (!runs.is_null()).then(|| unsafe { std::slice::from_raw_parts(runs, count) });
    for (offset, byte) in data.iter_mut().enumerate() {
        let at = address + offset as u64;
        let host = fake_runs(at & !(PAGE - 1), PAGE).unwrap()[0].address + (at & (PAGE - 1));
        let stored = runs.is_none_or(|runs| runs.iter().any(|run| (run[0]..run[0] + run[1]).contains(&(offset as u64))));
        if stored {
            unsafe { *(host as *mut u8) = *byte };
            STORED.fetch_add(1, Ordering::AcqRel);
        } else {
            *byte = unsafe { *(host as *const u8) };
        }
    }
    1
}

unsafe extern "system" fn fake_open(cookie: u64) {
    CLOSED.lock().unwrap().retain(|guard| guard.0 != cookie);
}

unsafe extern "system" fn fake_pages(cookie: u64) -> u64 {
    CLOSED.lock().unwrap().iter().filter(|guard| guard.0 == cookie).count() as u64
}

static HELD_ALLOWED: AtomicU32 = AtomicU32::new(u32::MAX);

unsafe extern "system" fn fake_guard_held(allow: i32) {
    HELD_ALLOWED.store(allow as u32, Ordering::Release);
}

/// A `Setup` whose textures XMem can close.
struct Guarded(Setup);

impl Guarded {
    fn new(desc: &D3D12_RESOURCE_DESC, count: u64) -> Option<Self> {
        let setup = Setup::new(desc, count)?;
        CLOSED.lock().unwrap().clear();
        REFUSE.store(0, Ordering::Release);
        STORED.store(0, Ordering::Release);
        ownership::TEST_EXPORTS.set(Some(Exports { guard: fake_guard, store: fake_store, open: fake_open, pages: fake_pages, guard_held: fake_guard_held }));
        Some(Self(setup))
    }

    fn closed(&self) -> usize {
        CLOSED.lock().unwrap().len()
    }

    /// A fence that has reached `value`, as a finished batch's reader fence.
    fn reached(&self, value: u64) -> ID3D12Fence {
        unsafe { self.0.device.CreateFence(value, D3D12_FENCE_FLAG_NONE) }.unwrap()
    }
}

impl Drop for Guarded {
    fn drop(&mut self) {
        for texture in &self.0.textures {
            let mut own = lock(&texture.own);
            texture.opened(&mut own);
        }
        ownership::TEST_EXPORTS.set(None);
    }
}

fn count(tally: Owned) -> u64 {
    ownership::tallies().1[tally as usize]
}

#[test]
fn an_owned_texture_is_not_checked_and_a_look_reads_the_image_back() {
    let Some(mut guarded) = Guarded::new(&desc(256, DXGI_FORMAT_R8G8B8A8_UNORM, 0x105, 1), 2) else { return };
    // A batch gives the images it uses their memory before it uploads.
    let Setup { device, images, transfer, textures, .. } = &mut guarded.0;
    transfer.back(device, images, textures).unwrap();
    guarded.0.refresh();
    let texture = guarded.0.textures[0].clone();
    assert!(!texture.settle(), "a texture nothing wrote is the title's");
    assert!(texture.own(&guarded.0.images), "a texture alone in its pages, as it was uploaded, can be owned");
    assert_eq!(guarded.closed(), 1);
    assert!(texture.own(&guarded.0.images), "and stays owned, with its pages closed once");
    assert_eq!(guarded.closed(), 1);
    // The batch that wrote it ran after its upload, as every batch does.
    let uploaded = lock(&texture.order).uploaded;
    texture.written(&guarded.0.transfer.fence.clone(), uploaded);
    assert!(texture.settle(), "an owned texture is not checked against its memory");

    // The title's memory goes stale behind the guard. The image keeps the
    // texels, and a look puts them back.
    let size = (texture.mips[0].source.end - texture.mips[0].source.start) as usize;
    let host = guarded.0.host_byte(texture.address);
    let memory = unsafe { std::slice::from_raw_parts_mut(host, size) };
    let uploaded = memory.to_vec();
    memory.fill(0xee);
    let (faults, bytes) = (count(Owned::Faulted), count(Owned::PublishedBytes));
    texture.publish(Trigger::Fault);
    assert!(memory == &uploaded[..], "the image's texels are back in title memory");
    assert_eq!(guarded.closed(), 0);
    assert!(!texture.settle());
    assert_eq!(count(Owned::Faulted), faults + 1);
    assert!(count(Owned::PublishedBytes) > bytes);
    // What was stored is what was uploaded: the next check uploads nothing.
    let again = guarded.0.refresh();
    assert_eq!(again.units(crate::submit_profile::Step::Upload), (0, 0));
    texture.publish(Trigger::Fault);
    assert_eq!(count(Owned::Faulted), faults + 1, "an open texture has nothing to bring up to date");
}

#[test]
fn a_texture_the_title_wrote_while_it_was_closed_stays_the_titles() {
    let Some(mut guarded) = Guarded::new(&desc(256, DXGI_FORMAT_R8G8B8A8_UNORM, 0x105, 1), 1) else { return };
    guarded.0.refresh();
    let texture = guarded.0.textures[0].clone();
    // A store between the check and the closing of the pages.
    unsafe { *guarded.0.host_byte(texture.address + 5) ^= 0x40 };
    let raced = count(Owned::Raced);
    assert!(!texture.own(&guarded.0.images), "its bytes are not on the GPU yet");
    assert_eq!(count(Owned::Raced), raced + 1);
    assert_eq!(guarded.closed(), 0, "the pages are open again");
    assert_eq!(guarded.0.refresh().units(crate::submit_profile::Step::Upload).0, 1, "and the store is uploaded");
    assert!(texture.own(&guarded.0.images));
}

#[test]
fn refused_shared_and_struck_textures_are_copied_back() {
    let Some(mut guarded) = Guarded::new(&desc(256, DXGI_FORMAT_R8G8B8A8_UNORM, 0x105, 1), 1) else { return };
    guarded.0.refresh();
    let texture = guarded.0.textures[0].clone();
    REFUSE.store(2, Ordering::Release);
    let (refused, section) = (count(Owned::Refused), count(Owned::RefusedSection));
    assert!(!texture.own(&guarded.0.images), "XMem cannot close a section-backed page");
    assert_eq!((count(Owned::Refused), count(Owned::RefusedSection)), (refused + 1, section + 1));
    REFUSE.store(0, Ordering::Release);
    // A look at the memory after every write.
    for round in 0..4 {
        assert!(texture.own(&guarded.0.images), "round {round}");
        texture.written(&guarded.reached(1), 1);
        texture.publish(Trigger::Fault);
    }
    let struck = count(Owned::Struck);
    assert!(!texture.own(&guarded.0.images), "a texture the title keeps reading is copied back after each batch");
    assert_eq!(count(Owned::Struck), struck + 1);
    assert_eq!(guarded.closed(), 0);
}

#[test]
fn a_copy_back_is_dropped_for_a_texture_that_is_still_owned() {
    let Some(mut guarded) = Guarded::new(&desc(256, DXGI_FORMAT_R8G8B8A8_UNORM, 0x105, 1), 1) else { return };
    guarded.0.refresh();
    let texture = guarded.0.textures[0].clone();
    let (done, running) = (guarded.reached(3), guarded.reached(0));
    let waits_for = |texture: &crate::device::placement::Texture| lock(&texture.own).waits_for();
    assert!(matches!(lock(&texture.own).eager_route(&done, 3), Route::Plain), "open pages are stored as ever");
    assert!(texture.own(&guarded.0.images));
    // Closed with no write noted: the batch the copy came from is its last.
    let kept = count(Owned::Kept);
    assert!(matches!(lock(&texture.own).eager_route(&done, 3), Route::Keep));
    assert_eq!(waits_for(&texture), Some(3));
    // A write that is still running is the one to wait for.
    texture.written(&running, 9);
    assert!(matches!(lock(&texture.own).eager_route(&done, 4), Route::Keep));
    assert_eq!(waits_for(&texture), Some(9));
    assert_eq!(count(Owned::Kept), kept + 2);
    assert!(texture.settle());
}

#[test]
fn a_texture_with_neighbours_on_its_pages_can_be_owned_and_one_with_aliases_cannot() {
    use ownership::{Relation, relation};
    let texture = 0x1_0010_0000u64..0x1_0010_a000;
    let of = |others: &[std::ops::Range<u64>]| relation(&texture, others.iter().cloned());
    assert_eq!(of(&[]), Relation::Alone);
    assert_eq!(of(&[0x1_0011_0000..0x1_0012_0000, 0x1_000f_0000..0x1_0010_0000]), Relation::Alone);
    assert_eq!(of(&[0x1_0010_a000..0x1_0010_b000]), Relation::Beside);
    assert_eq!(of(&[0x1_0010_f000..0x1_0020_0000]), Relation::Beside);
    assert_eq!(of(&[0x1_0010_a000..0x1_0010_b000, 0x1_0010_9fff..0x1_0010_a000]), Relation::Aliased);
    assert_eq!(of(&[0x1_000f_0000..0x1_0020_0000]), Relation::Aliased);
}

#[test]
fn a_look_waits_for_the_last_write_without_holding_the_texture() {
    let Some(mut guarded) = Guarded::new(&desc(256, DXGI_FORMAT_R8G8B8A8_UNORM, 0x105, 1), 1) else { return };
    let Setup { device, images, transfer, textures, .. } = &mut guarded.0;
    transfer.back(device, images, textures).unwrap();
    guarded.0.refresh();
    let texture = guarded.0.textures[0].clone();
    let running = guarded.reached(0);
    assert!(texture.own(&guarded.0.images));
    texture.written(&running, 1);
    let look = std::thread::spawn({
        let texture = texture.clone();
        move || {
            ownership::TEST_EXPORTS.set(Some(Exports {
                guard: fake_guard, store: fake_store, open: fake_open, pages: fake_pages, guard_held: fake_guard_held,
            }));
            texture.publish(Trigger::Fault);
        }
    });
    // The batch waits for a publication worker, which needs the texture.
    std::thread::sleep(std::time::Duration::from_millis(100));
    let begin = std::time::Instant::now();
    assert!(matches!(lock(&texture.own).eager_route(&guarded.reached(1), 1), Route::Keep));
    assert!(begin.elapsed() < std::time::Duration::from_secs(1), "the worker waited for the look");
    assert!(!texture.own(&guarded.0.images), "a batch meanwhile does not move the write the look waits for");
    unsafe { running.Signal(1) }.unwrap();
    look.join().unwrap();
    assert_eq!(guarded.closed(), 0);
}
