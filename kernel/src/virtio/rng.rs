//! virtio-rng: real random numbers, made by the host computer.
//!
//! Secret keys for HTTPS must be impossible to guess. A freshly started
//! virtual machine does the same thing every time, so it cannot invent
//! good random numbers alone.

use super::{dma, phys, Transport, DEVICE_WRITES};

/// Fill `out` (at most 64 bytes). Returns false if there is no such device.
pub fn fill(out: &mut [u8]) -> bool {
    let Some(device) = Transport::open(4, false) else { return false };
    let Some(mut queue) = device.queue(0, 8, false) else { return false };
    device.start();
    let buffer = dma(64);
    let mut done = 0;
    while done < out.len() {
        queue.set(0, phys(buffer), (out.len() - done).min(64) as u32, DEVICE_WRITES, 0);
        queue.offer(0);
        queue.ring();
        let mut spins = 0u32;
        let len = loop {
            if let Some((_, len)) = queue.take() {
                break (len as usize).min(out.len() - done).min(64);
            }
            spins += 1;
            if spins > 50_000_000 {
                return false; // the device does not answer
            }
            core::hint::spin_loop();
        };
        // SAFETY: the device wrote `len` bytes into our buffer.
        out[done..done + len].copy_from_slice(unsafe { core::slice::from_raw_parts(buffer, len) });
        done += len;
    }
    true
}
