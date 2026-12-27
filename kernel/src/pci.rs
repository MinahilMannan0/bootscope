//! PCI: finding the devices plugged into the computer.
//!
//! Every PCI device has a 256-byte "configuration space" that says who made it,
//! what it is, and at which memory addresses (BARs) its registers appear. We
//! read it through two I/O ports: write the address to 0xCF8, then read or
//! write the value at 0xCFC.

use crate::port::{read_port_u32, write_port_u32};

#[derive(Clone, Copy)]
pub struct Device {
    bus: u8,
    slot: u8,
    func: u8,
}

impl Device {
    fn select(&self, offset: u8) {
        let address = 0x8000_0000 | (self.bus as u32) << 16 | (self.slot as u32) << 11
            | (self.func as u32) << 8 | (offset as u32 & 0xFC);
        // SAFETY: 0xCF8 is the PCI configuration address port.
        unsafe { write_port_u32(0xCF8, address) };
    }
    pub fn read32(&self, offset: u8) -> u32 {
        self.select(offset);
        // SAFETY: 0xCFC is the matching data port.
        unsafe { read_port_u32(0xCFC) }
    }
    pub fn write32(&self, offset: u8, value: u32) {
        self.select(offset);
        // SAFETY: as above; callers only change the command register.
        unsafe { write_port_u32(0xCFC, value) };
    }
    pub fn read8(&self, offset: u8) -> u8 {
        (self.read32(offset) >> ((offset & 3) * 8)) as u8
    }

    /// Let the device answer memory accesses and use RAM by itself (DMA).
    /// `irq` = false also stops it from raising its interrupt line.
    pub fn enable(&self, irq: bool) {
        let command = self.read32(0x04) & 0xFFFF & !(1 << 10);
        self.write32(0x04, command | 0b110 | if irq { 0 } else { 1 << 10 });
    }

    /// Which PIC interrupt the firmware connected this device to.
    pub fn irq_line(&self) -> u8 {
        self.read8(0x3C)
    }

    /// Physical address of a memory BAR.
    pub fn bar(&self, index: u8) -> Option<u64> {
        let low = self.read32(0x10 + index * 4);
        if low & 1 != 0 {
            return None; // an I/O port BAR
        }
        let high = if low & 0b110 == 0b100 { self.read32(0x14 + index * 4) as u64 } else { 0 };
        let address = high << 32 | (low & !0xF) as u64;
        (address != 0).then_some(address)
    }
}

/// Find a device by its vendor and device numbers.
pub fn find(vendor: u16, device: u16) -> Option<Device> {
    for bus in 0..=1 {
        for slot in 0..32 {
            for func in 0..8 {
                let d = Device { bus, slot, func };
                let id = d.read32(0);
                if id == vendor as u32 | (device as u32) << 16 {
                    return Some(d);
                }
                if func == 0 && (id == 0xFFFF_FFFF || d.read8(0x0E) & 0x80 == 0) {
                    break; // empty slot, or a device with one function only
                }
            }
        }
    }
    None
}
