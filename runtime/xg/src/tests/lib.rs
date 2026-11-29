//! Host-side checks for the XG entry points' descriptor rules.
use super::textures::{texture_1d_plane, texture_2d_plane, texture_3d_plane};
use super::*;

fn desc_2d(pitch: u32) -> Texture2DDesc {
    Texture2DDesc {
        width: 512,
        height: 512,
        mips: 1,
        slices: 1,
        format: 28,
        samples: 1,
        quality: 0,
        usage: 3,
        bind_flags: 8,
        cpu_access: 0,
        misc_flags: 0,
        swizzle: 0,
        pitch,
    }
}

fn desc_1d(pitch: u32) -> Texture1DDesc {
    Texture1DDesc {
        width: 512,
        mips: 1,
        slices: 1,
        format: 28,
        usage: 3,
        bind_flags: 8,
        cpu_access: 0,
        misc_flags: 0,
        swizzle: 0,
        pitch,
    }
}

fn desc_3d(pitch: u32) -> Texture3DDesc {
    Texture3DDesc {
        width: 512,
        height: 512,
        depth: 8,
        mips: 1,
        format: 28,
        usage: 3,
        bind_flags: 8,
        cpu_access: 0,
        misc_flags: 0,
        swizzle: 0,
        pitch,
    }
}

#[test]
fn pitch_is_zero_or_at_least_the_width() {
    // Measured from the supplied Xbox XG library: a non-zero pitch below the
    // texture width is E_INVALIDARG, and any larger pitch is accepted and
    // ignored by the layout.
    for pitch in [0, 512, 513, 1024] {
        assert!(texture_2d_plane(&desc_2d(pitch)).is_ok(), "2D pitch {pitch}");
        assert!(texture_1d_plane(&desc_1d(pitch)).is_ok(), "1D pitch {pitch}");
        assert!(texture_3d_plane(&desc_3d(pitch)).is_ok(), "3D pitch {pitch}");
    }
    for pitch in [1, 255, 511] {
        assert_eq!(texture_2d_plane(&desc_2d(pitch)).err(), Some(E_INVALIDARG), "2D pitch {pitch}");
        assert_eq!(texture_1d_plane(&desc_1d(pitch)).err(), Some(E_INVALIDARG), "1D pitch {pitch}");
        assert_eq!(texture_3d_plane(&desc_3d(pitch)).err(), Some(E_INVALIDARG), "3D pitch {pitch}");
    }
}
