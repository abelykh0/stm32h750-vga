//! Embedded Qbus I/O-page dispatch for the first target device.
//!
//! The KMD base is deliberately supplied by the board configuration. Upstream
//! SIMH uses IOBA_AUTO, so this module does not guess a DVK-2 register address.

use crate::dvk_disk::DiskImages;
use crate::dvk_kmd::{Kmd, KmdMemory};

/// PDP-11 physical I/O page constants from SIMH's pdp11_defs.h.
pub(crate) const IOPAGE_BASE: u32 = 0o17760000;
pub(crate) const IOPAGE_BYTES: u32 = 0o00020000;
/// DVK-specific SIMH map: IOBA_KMD = IOPAGEBASE + 012140.
pub(crate) const DVK2_KMD_BASE: u32 = IOPAGE_BASE + 0o012140;

/// SIMH access modes passed to iopageR/iopageW.
pub(crate) const ACCESS_READ: i32 = 0;
pub(crate) const ACCESS_WRITE: i32 = 2;
pub(crate) const ACCESS_WRITE_BYTE: i32 = 4;

/// Minimal dispatch table. It owns the KMD register state but performs no
/// storage access; queued KMD work is serviced separately in foreground.
pub(crate) struct Qbus {
    kmd_base: u32,
    kmd: Kmd,
}

impl Qbus {
    /// Create a map for a configured KMD base address.
    ///
    /// The base must be word-aligned and the complete four-byte register
    /// window must fit in the PDP-11 physical I/O page.
    pub(crate) const fn dvk2() -> Self {
        Self {
            kmd_base: DVK2_KMD_BASE,
            kmd: Kmd::new(),
        }
    }

    pub(crate) const fn new(kmd_base: u32) -> Option<Self> {
        if (kmd_base & 3) != 0
            || kmd_base < IOPAGE_BASE
            || kmd_base > IOPAGE_BASE + IOPAGE_BYTES - 4
        {
            return None;
        }

        Some(Self {
            kmd_base,
            kmd: Kmd::new(),
        })
    }

    /// Dispatch a physical Qbus read. The upstream KMD read callback selects
    /// CR versus DR with address bit 1 and returns the complete 16-bit register;
    /// it does not split byte lanes based on address bit 0.
    pub(crate) fn read(&self, address: u32, access: i32) -> Option<u16> {
        if access != ACCESS_READ || !(self.kmd_base..self.kmd_base + 4).contains(&address) {
            return None;
        }

        let offset = address - self.kmd_base;
        Some(self.kmd.read_register(offset))
    }

    /// Dispatch a physical Qbus write. The upstream KMD callback likewise
    /// selects CR versus DR with address bit 1 and ignores the access width.
    pub(crate) fn write(&mut self, address: u32, value: u16, access: i32) -> bool {
        if !(self.kmd_base..self.kmd_base + 4).contains(&address)
            || (access != ACCESS_WRITE && access != ACCESS_WRITE_BYTE)
        {
            return false;
        }

        let offset = address - self.kmd_base;
        self.kmd.write_register(offset, value);
        true
    }

    /// Run a queued KMD transaction from foreground context only.
    pub(crate) fn service_kmd<M: KmdMemory>(&mut self, memory: &mut M, disks: &DiskImages) {
        self.kmd.service(memory, disks);
    }

    pub(crate) const fn kmd_interrupt_requested(&self) -> bool {
        self.kmd.interrupt_requested()
    }
}

#[cfg(test)]
mod tests {
    use super::{Qbus, ACCESS_READ, ACCESS_WRITE, ACCESS_WRITE_BYTE, DVK2_KMD_BASE, IOPAGE_BASE};

    #[test]
    fn validates_configured_register_window() {
        assert!(Qbus::new(IOPAGE_BASE).is_some());
        assert!(Qbus::new(IOPAGE_BASE + 1).is_none());
        assert!(Qbus::new(IOPAGE_BASE - 4).is_none());
        assert!(Qbus::new(IOPAGE_BASE + 0o20000 - 2).is_none());
    }

    #[test]
    fn dispatches_control_and_data_registers() {
        let mut bus = Qbus::new(DVK2_KMD_BASE).unwrap();

        assert_eq!(bus.read(DVK2_KMD_BASE, ACCESS_READ), Some(0o40));
        assert_eq!(bus.read(DVK2_KMD_BASE + 2, ACCESS_READ), Some(0));

        assert!(bus.write(DVK2_KMD_BASE, 0o100, ACCESS_WRITE));
        assert!(bus.write(DVK2_KMD_BASE + 2, 0x1234, ACCESS_WRITE));
        assert_eq!(bus.read(DVK2_KMD_BASE + 2, ACCESS_READ), Some(0x1234));

        assert_eq!(bus.read(DVK2_KMD_BASE + 4, ACCESS_READ), None);
        assert!(!bus.write(DVK2_KMD_BASE + 4, 0, ACCESS_WRITE));
    }

    #[test]
    fn follows_upstream_register_selection_for_odd_addresses() {
        let mut bus = Qbus::new(IOPAGE_BASE).unwrap();
        assert!(bus.write(DVK2_KMD_BASE + 2, 0x1234, ACCESS_WRITE));
        assert_eq!(bus.read(IOPAGE_BASE + 2, ACCESS_READ), Some(0x1234));
        assert_eq!(bus.read(DVK2_KMD_BASE + 3, ACCESS_READ), Some(0x1234));
        assert!(bus.write(DVK2_KMD_BASE + 3, 0x00ab, ACCESS_WRITE_BYTE));
        assert_eq!(bus.read(DVK2_KMD_BASE + 2, ACCESS_READ), Some(0x00ab));
    }
}
