//! Random numbers for HTTPS keys.
//!
//! At boot a seed is taken from the host (virtio/rng.rs). Every request mixes
//! the seed with a counter and the CPU's clock through SHA-256, which cannot be
//! run backwards: seeing some of our random numbers tells nothing about others.

use sha2::{Digest, Sha256};
use spin::Mutex;
use x86_64::instructions::interrupts::without_interrupts;

static SEED: Mutex<([u8; 32], u64)> = Mutex::new(([0; 32], 0));

fn clock() -> u64 {
    // SAFETY: reading the time-stamp counter has no side effects.
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// Collect the first seed. Returns true if the host gave real random numbers.
pub fn init() -> bool {
    let mut from_host = [0; 64];
    let good = crate::virtio::rng::fill(&mut from_host);
    let mut hash = Sha256::new();
    hash.update(from_host);
    // Without that device: the exact moments at which timer interrupts arrive
    // vary a little. Weak, but better than nothing (and we say so).
    for _ in 0..if good { 4 } else { 64 } {
        let tick = crate::interrupts::ticks();
        while crate::interrupts::ticks() == tick {
            core::hint::spin_loop();
        }
        hash.update(clock().to_le_bytes());
    }
    SEED.lock().0 = hash.finalize().into();
    good
}

pub fn fill(out: &mut [u8]) {
    for part in out.chunks_mut(32) {
        let (seed, n) = without_interrupts(|| {
            let mut s = SEED.lock();
            s.1 += 1;
            *s
        });
        let mut hash = Sha256::new();
        hash.update(seed);
        hash.update(n.to_le_bytes());
        hash.update(clock().to_le_bytes());
        part.copy_from_slice(&hash.finalize()[..part.len()]);
    }
}

pub fn number() -> u64 {
    let mut bytes = [0; 8];
    fill(&mut bytes);
    u64::from_le_bytes(bytes)
}

fn for_libraries(out: &mut [u8]) -> Result<(), getrandom::Error> {
    fill(out);
    Ok(())
}
getrandom::register_custom_getrandom!(for_libraries);
