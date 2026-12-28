//! virtio-net: the network card.
//!
//! Two queues: one with empty buffers that the card fills with packets from
//! the network, one with packets that we want to send. The card is checked
//! by the network threads (net/mod.rs), so it needs no interrupt.

use super::{dma, phys, Queue, Transport, DEVICE_WRITES};
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

const HEADER: usize = 12; // in front of every packet; we need none of its options
const BUFFER: usize = 2048; // one packet with its header fits easily
pub const MTU: usize = 1514;
const F_MAC: u32 = 1 << 5; // "tell me your hardware address"

pub static BYTES_IN: AtomicU64 = AtomicU64::new(0);
pub static BYTES_OUT: AtomicU64 = AtomicU64::new(0);
pub static PACKETS_IN: AtomicU64 = AtomicU64::new(0);
pub static PACKETS_OUT: AtomicU64 = AtomicU64::new(0);

pub struct Card {
    pub mac: [u8; 6],
    receive: Queue,
    send: Queue,
    incoming: *mut u8,
    outgoing: *mut u8,
    free: alloc::vec::Vec<u16>, // send buffers the card is not using
}

// SAFETY: only used behind the network's lock.
unsafe impl Send for Card {}

impl Card {
    pub fn open() -> Option<Card> {
        let device = Transport::open_with(1, false, F_MAC)?;
        let mut receive = device.queue(0, 128, false)?;
        let send = device.queue(1, 64, false)?;
        // SAFETY: the configuration of a network card begins with its address.
        let mac = core::array::from_fn(|i| unsafe { device.config.add(i).read_volatile() });
        let incoming = dma(receive.size as usize * BUFFER);
        let outgoing = dma(send.size as usize * BUFFER);
        for slot in 0..receive.size {
            receive.set(slot, phys(incoming) + slot as u64 * BUFFER as u64, BUFFER as u32, DEVICE_WRITES, 0);
            receive.offer(slot);
        }
        device.start();
        receive.ring();
        let free = (0..send.size).collect();
        Some(Card { mac, receive, send, incoming, outgoing, free })
    }

    /// The next packet that arrived, if any. `give_back` it when it was read.
    pub fn next_packet(&mut self) -> Option<(u16, &'static [u8])> {
        let (slot, len) = self.receive.take()?;
        let len = (len as usize).clamp(HEADER, BUFFER) - HEADER;
        BYTES_IN.fetch_add(len as u64, Relaxed);
        PACKETS_IN.fetch_add(1, Relaxed);
        // SAFETY: the card has finished with this buffer, and gets it back only
        // through `give_back`, after the caller is done with the slice.
        Some((slot, unsafe { core::slice::from_raw_parts(self.incoming.add(slot as usize * BUFFER + HEADER), len) }))
    }

    pub fn give_back(&mut self, slot: u16) {
        self.receive.offer(slot);
        self.receive.ring();
    }

    /// Is there room to send another packet?
    pub fn can_send(&mut self) -> bool {
        while let Some((slot, _)) = self.send.take() {
            self.free.push(slot);
        }
        !self.free.is_empty()
    }

    /// Send a packet of `len` bytes that `fill` writes.
    pub fn send<R>(&mut self, len: usize, fill: impl FnOnce(&mut [u8]) -> R) -> R {
        let len = len.min(BUFFER - HEADER);
        let slot = self.free.pop().expect("can_send was asked first");
        // SAFETY: a free buffer; the header stays zero.
        let (at, packet) = unsafe {
            let at = self.outgoing.add(slot as usize * BUFFER);
            (at, core::slice::from_raw_parts_mut(at.add(HEADER), len))
        };
        let result = fill(packet);
        BYTES_OUT.fetch_add(len as u64, Relaxed);
        PACKETS_OUT.fetch_add(1, Relaxed);
        self.send.set(slot, phys(at), (HEADER + len) as u32, 0, 0);
        self.send.offer(slot);
        self.send.ring();
        result
    }
}
