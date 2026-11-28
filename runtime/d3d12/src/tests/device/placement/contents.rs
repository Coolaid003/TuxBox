use super::Digest;

#[test]
fn a_change_to_any_one_byte_is_noticed() {
    let mut bytes: Vec<u8> = (0..4096 + 17).map(|i| (i * 31 % 251) as u8).collect();
    let before = Digest::of(&bytes);
    assert_eq!(before, Digest::of(&bytes.clone()));
    for at in 0..bytes.len() {
        for bit in [1, 0x80] {
            bytes[at] ^= bit;
            assert_ne!(Digest::of(&bytes), before, "byte {at} bit {bit:#x}");
            bytes[at] ^= bit;
        }
    }
}

#[test]
fn changes_that_cancel_in_a_sum_are_noticed() {
    let mut bytes = vec![0u8; 256];
    (bytes[0], bytes[32]) = (1, 2);
    let before = Digest::of(&bytes);
    (bytes[0], bytes[32]) = (2, 1);
    assert_ne!(Digest::of(&bytes), before, "two words of one lane swapped");
    (bytes[0], bytes[32], bytes[8]) = (0, 0, 3);
    assert_ne!(Digest::of(&bytes), before);
}

#[test]
fn zeros_of_different_lengths_differ() {
    let zeros = [0u8; 96];
    let digests: Vec<_> = (1..=zeros.len()).map(|length| Digest::of(&zeros[..length])).collect();
    for (i, digest) in digests.iter().enumerate() {
        assert!(!digests[i + 1..].contains(digest), "length {}", i + 1);
    }
}

fn hardware_device() -> Option<windows::Win32::Graphics::Direct3D12::ID3D12Device> {
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::Win32::Graphics::Direct3D12::D3D12CreateDevice;
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.ok()?;
    let mut index = 0;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(index) } {
        index += 1;
        if unsafe { adapter.GetDesc1() }.is_ok_and(|desc| desc.Flags & 2 != 0) {
            continue;
        }
        let mut device = None;
        if unsafe { D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device) }.is_ok() {
            return device;
        }
    }
    None
}

/// What each placement sub-step costs per MiB of guest texture, for the
/// layouts titles place. Run with `--ignored --nocapture` on a GPU.
#[test]
#[ignore]
fn placement_step_cost() {
    use super::{Images, Texture, upload::Transfer};
    use crate::submit_profile::{Step, Tally};
    use std::sync::Arc;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    use windows::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};
    let Some(device) = hardware_device() else {
        println!("no hardware adapter");
        return;
    };
    let images = Arc::new(Images::default());
    let mut transfer = Transfer::new(&device).unwrap();
    for (name, format, layout, mips) in [
        ("BC1 0x105", DXGI_FORMAT_BC1_UNORM, 0x105, 12),
        ("BC7 0x10a", DXGI_FORMAT_BC7_UNORM, 0x10a, 12),
        ("RGBA8 0x105", DXGI_FORMAT_R8G8B8A8_UNORM, 0x105, 12),
        ("RGBA8 0x100", DXGI_FORMAT_R8G8B8A8_UNORM, 0x100, 1),
    ] {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 2048,
            Height: 2048,
            DepthOrArraySize: 1,
            MipLevels: mips,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT(layout),
            ..Default::default()
        };
        let Ok(plane) = super::color_plane(&desc) else {
            println!("{name}: no plane");
            continue;
        };
        let size = plane.size as usize;
        let memory = unsafe { VirtualAlloc(None, size + (1 << 16), MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) };
        assert!(!memory.is_null());
        let address = (memory as u64).next_multiple_of(plane.alignment);
        let texture = match Texture::new(&device, &images, address, &desc, None) {
            Ok(texture) => texture,
            Err(error) => {
                println!("{name}: {error}");
                unsafe { VirtualFree(memory, 0, MEM_RELEASE).unwrap() };
                continue;
            }
        };
        let guest = unsafe { std::slice::from_raw_parts_mut(address as *mut u8, size) };
        let mib = size as f64 / 1048576.0;
        let report = |what: &str, tally: &Tally, steps: &[Step]| {
            let mut line = format!("{name} {mib:.1} MiB {what}:");
            for &step in steps {
                let (ns, units) = tally.time(step);
                line += &format!(" {} {:.3} ms/MiB ({units})", step.name(), ns as f64 * 1e-6 / mib);
            }
            println!("{line}");
        };
        for round in 0..3u8 {
            guest.iter_mut().enumerate().for_each(|(i, b)| *b = (i as u8).wrapping_mul(31).wrapping_add(round));
            transfer.back(&device, &images, std::slice::from_ref(&texture)).unwrap();
            let mut tally = Tally::on();
            transfer.refresh(&device, std::slice::from_ref(&texture), &mut tally).unwrap();
            report("changed", &tally, &[Step::Read, Step::Digest, Step::Upload, Step::Detile]);
            let mut tally = Tally::on();
            transfer.refresh(&device, std::slice::from_ref(&texture), &mut tally).unwrap();
            report("unchanged", &tally, &[Step::Read, Step::Digest, Step::Upload]);
        }
        drop(texture);
        unsafe { VirtualFree(memory, 0, MEM_RELEASE).unwrap() };
    }
}
