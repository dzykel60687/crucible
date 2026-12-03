//! Denormals off while mixing (review D4, `12-known-daw-problems.md` P11).
//!
//! A number smaller than about 1.2e-38 (−758 dBFS) is "denormal": the processor handles it by a
//! slow path, up to a hundred times slower. A reverb or filter tail decaying towards silence
//! passes through that range, and a plugin's can too, so the load jumps exactly when the music
//! goes quiet. Every thread that mixes holds a [`NoDenormals`] while it does: the processor then
//! treats such numbers as zero, in and out. The cost: a sample that small in a 32-bit float file
//! plays as zero. A 16 or 24-bit file never holds one.
//!
//! The switch belongs to the processor, not the operating system: x86-64 (MXCSR flush-to-zero and
//! denormals-are-zero, the pair JUCE's `ScopedNoDenormals` sets) and 64-bit ARM (FPCR flush-to-
//! zero). Elsewhere it does nothing. The previous setting comes back when the guard is dropped,
//! so a driver's own thread is left as it was found.
//!
//! Portability: processor-specific, not OS-specific; the same on Windows, macOS and Linux.

/// Denormals are zero on this thread until this is dropped. Cheap: two register writes.
pub struct NoDenormals {
    #[cfg_attr(not(any(target_arch = "x86_64", target_arch = "aarch64")), allow(dead_code))]
    was: u64,
}

#[cfg(target_arch = "x86_64")]
mod reg {
    /// MXCSR's flush-to-zero (bit 15) and denormals-are-zero (bit 6).
    pub const BITS: u64 = 0x8040;
    pub fn get() -> u64 {
        let mut c: u32 = 0;
        // SAFETY: stores the 32-bit MXCSR register into a local; no other memory is touched.
        unsafe { core::arch::asm!("stmxcsr [{}]", in(reg) &raw mut c, options(nostack, preserves_flags)) };
        u64::from(c)
    }
    pub fn set(v: u64) {
        let c = v as u32;
        // SAFETY: loads MXCSR from a local. Only the rounding and denormal flags this module
        // sets ever change, and the previous value is put back by the guard.
        unsafe { core::arch::asm!("ldmxcsr [{}]", in(reg) &raw const c, options(nostack, preserves_flags, readonly)) };
    }
}

#[cfg(target_arch = "aarch64")]
mod reg {
    /// FPCR's flush-to-zero (bit 24): denormal inputs and results are zero.
    pub const BITS: u64 = 1 << 24;
    pub fn get() -> u64 {
        let v: u64;
        // SAFETY: reads the floating-point control register.
        unsafe { core::arch::asm!("mrs {}, fpcr", out(reg) v, options(nomem, nostack, preserves_flags)) };
        v
    }
    pub fn set(v: u64) {
        // SAFETY: writes the floating-point control register; the guard restores it.
        unsafe { core::arch::asm!("msr fpcr, {}", in(reg) v, options(nomem, nostack, preserves_flags)) };
    }
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
mod reg {
    pub const BITS: u64 = 0;
    pub fn get() -> u64 {
        0
    }
    pub fn set(_: u64) {}
}

impl NoDenormals {
    pub fn new() -> NoDenormals {
        let was = reg::get();
        if was & reg::BITS != reg::BITS {
            reg::set(was | reg::BITS);
        }
        NoDenormals { was }
    }

    /// Whether denormals are off on this thread right now.
    pub fn active() -> bool {
        reg::BITS != 0 && reg::get() & reg::BITS == reg::BITS
    }
}

impl Default for NoDenormals {
    fn default() -> NoDenormals {
        NoDenormals::new()
    }
}

impl Drop for NoDenormals {
    fn drop(&mut self) {
        if self.was & reg::BITS != reg::BITS {
            reg::set(self.was);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::NoDenormals;
    use std::hint::black_box;

    #[test]
    fn denormals_are_zero_inside_and_back_after() {
        let tiny = black_box(f32::MIN_POSITIVE);
        let normal = black_box(1.0e-30f32) * black_box(1.0e3f32);
        assert!((black_box(tiny) * black_box(0.25)) > 0.0, "a denormal result, before");
        assert!(!NoDenormals::active());
        {
            let _g = NoDenormals::new();
            assert!(NoDenormals::active());
            assert_eq!(black_box(tiny) * black_box(0.25), 0.0, "flushed");
            {
                let _inner = NoDenormals::new(); // nested: leaves the outer setting alone
            }
            assert!(NoDenormals::active(), "an inner guard does not switch it back on");
            assert_eq!(black_box(f32::from_bits(1)) + black_box(0.0), 0.0, "a denormal input counts as zero");
            assert_eq!((black_box(1.0e-30f32) * black_box(1.0e3f32)).to_bits(), normal.to_bits(), "normal numbers are untouched");
        }
        assert!(!NoDenormals::active(), "restored");
        assert!((black_box(tiny) * black_box(0.25)) > 0.0, "a denormal result again, after");
    }
}
