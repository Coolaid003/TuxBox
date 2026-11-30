use super::*;
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::System::Memory::{
    MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_READWRITE, VIRTUAL_ALLOCATION_TYPE,
    VirtualAlloc, VirtualFree, VirtualQuery,
};

/// A guest-style reservation the title owns, released when the test ends.
struct Reservation {
    ptr: *mut core::ffi::c_void,
}

impl Reservation {
    fn new(bytes: usize) -> Self {
        // SAFETY: a fresh reservation for the test process.
        let ptr = unsafe { VirtualAlloc(None, bytes, MEM_RESERVE, PAGE_READWRITE) };
        assert!(!ptr.is_null(), "VirtualAlloc(MEM_RESERVE) failed");
        Self { ptr }
    }

    fn base(&self) -> u64 {
        self.ptr as u64
    }

    fn commit(&self, at: *mut core::ffi::c_void, bytes: usize) {
        // SAFETY: the range is inside this reservation.
        assert!(!unsafe { VirtualAlloc(Some(at), bytes, MEM_COMMIT, PAGE_READWRITE) }.is_null());
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        // SAFETY: the base came from VirtualAlloc in this process.
        let _ = unsafe { VirtualFree(self.ptr, 0, MEM_RELEASE) };
    }
}

const GRANULE: usize = 64 * 1024;

fn region(at: *const core::ffi::c_void) -> MEMORY_BASIC_INFORMATION {
    let mut info = MEMORY_BASIC_INFORMATION::default();
    // SAFETY: the query only reads this process's memory map.
    assert_ne!(unsafe { VirtualQuery(Some(at), &mut info, size_of_val(&info)) }, 0);
    info
}

fn state(at: *const core::ffi::c_void) -> VIRTUAL_ALLOCATION_TYPE {
    region(at).State
}

#[cfg_attr(miri, ignore = "calls VirtualAlloc, which Miri cannot emulate")]
#[test]
fn a_failed_retry_leaves_the_pages_it_committed() {
    let reservation = Reservation::new(GRANULE);
    assert_eq!(state(reservation.ptr), MEM_RESERVE, "starts reserved");
    let during = std::cell::Cell::new(MEM_RESERVE);
    let imported = retry_with_committed_pages(reservation.base(), GRANULE as u64, || {
        during.set(state(reservation.ptr));
        Err::<(), _>(windows::core::Error::from(E_FAIL))
    });
    assert!(imported.is_none(), "a failed retry reports no import");
    assert_eq!(during.get(), MEM_COMMIT, "the retry runs over committed pages");
    let kept = region(reservation.ptr);
    assert_eq!(kept.State, MEM_COMMIT, "the pages stay committed");
    assert_eq!(kept.Protect, PAGE_READWRITE, "the pages stay writable");
    assert_eq!(
        state(unsafe { reservation.ptr.cast::<u8>().add(GRANULE - 1) }.cast()),
        MEM_COMMIT,
        "the whole range stays committed"
    );
}

#[cfg_attr(miri, ignore = "calls VirtualAlloc, which Miri cannot emulate")]
#[test]
fn an_already_committed_range_is_not_committed_or_retried() {
    let reservation = Reservation::new(GRANULE);
    reservation.commit(reservation.ptr, GRANULE);
    // SAFETY: the page is committed and writable.
    unsafe { reservation.ptr.cast::<u8>().write(0x5a) };
    let retries = std::cell::Cell::new(0);
    let imported = retry_with_committed_pages(reservation.base(), GRANULE as u64, || {
        retries.set(retries.get() + 1);
        Err::<(), _>(windows::core::Error::from(E_FAIL))
    });
    assert!(imported.is_none());
    assert_eq!(retries.get(), 0, "an import over committed pages is not retried");
    let kept = region(reservation.ptr);
    assert_eq!(kept.State, MEM_COMMIT, "left committed");
    assert_eq!(kept.Protect, PAGE_READWRITE, "left writable");
    // SAFETY: the page is still committed by the check above.
    assert_eq!(unsafe { reservation.ptr.cast::<u8>().read() }, 0x5a, "the page keeps its contents");
}

#[cfg_attr(miri, ignore = "calls VirtualAlloc, which Miri cannot emulate")]
#[test]
fn a_successful_retry_keeps_the_pages_committed() {
    let reservation = Reservation::new(GRANULE);
    let imported = retry_with_committed_pages(reservation.base(), GRANULE as u64, || Ok(7u32));
    assert_eq!(imported, Some(7), "the retry result is returned");
    let kept = region(reservation.ptr);
    assert_eq!(kept.State, MEM_COMMIT, "the import keeps its pages");
    assert_eq!(kept.Protect, PAGE_READWRITE);
}

#[cfg_attr(miri, ignore = "calls VirtualAlloc, which Miri cannot emulate")]
#[test]
fn a_failed_retry_keeps_the_title_page_and_the_span_it_committed() {
    let reservation = Reservation::new(2 * GRANULE);
    let second = unsafe { reservation.ptr.cast::<u8>().add(GRANULE) }.cast();
    reservation.commit(reservation.ptr, GRANULE);
    assert_eq!(state(second), MEM_RESERVE);
    let imported = retry_with_committed_pages(reservation.base(), (2 * GRANULE) as u64, || {
        Err::<(), _>(windows::core::Error::from(E_FAIL))
    });
    assert!(imported.is_none());
    assert_eq!(state(reservation.ptr), MEM_COMMIT, "the title's page stays committed");
    assert_eq!(state(second), MEM_COMMIT, "the span committed for the retry stays committed");
}
