//! Coalesce eligible waits on monotonic private timelines within one batch.
//! Callers must filter completed, self and label-blocked dependencies first.

pub(super) mod kept;
use windows::Win32::Graphics::Direct3D12::ID3D12Fence;
use windows::core::Interface;

pub(super) trait Timeline: Clone {
    fn same(&self, other: &Self) -> bool;
}

impl Timeline for ID3D12Fence {
    /// Whether these are one fence. `==` on interfaces asks both objects for
    /// `IUnknown` when the pointers differ, which over every reader of every
    /// texture costs far more than the rest. These fences are created here and
    /// only ever cloned, so one fence has one pointer.
    fn same(&self, other: &Self) -> bool {
        self.as_raw() == other.as_raw()
    }
}

pub(super) fn include<F: Timeline>(waits: &mut Vec<(F, u64)>, fence: &F, tick: u64) {
    if let Some((_, previous)) = waits.iter_mut().find(|(f, _)| f.same(fence)) {
        *previous = (*previous).max(tick);
    } else {
        waits.push((fence.clone(), tick));
    }
}

#[cfg(test)]
#[path = "../../tests/device/placement/waits.rs"]
mod tests;
