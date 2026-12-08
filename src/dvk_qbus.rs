//! Embedded Qbus I/O-page dispatch for the first target device.
//!
//! The KMD base is deliberately supplied by the board configuration. Upstream
//! SIMH uses IOBA_AUTO, so this module does not guess a DVK-2 register address.

use crate::dvk_kmd::Kmd;

/// PDP-11 physical I/O page constants from SIMH's pdp11_defs.h.
pub(crate) const IOPAGE_BASE: u32 = 0o17760000;
pub(crate) const IOPAGE_BYTES: u32 = 0o00020000;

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

    /// Dispatch a physical Qbus read. None means the address is unmapped
    /// or the access mode is unsupported, which the CPU bridge reports as NXM.
    pub(crate) fn read(&self, address: u32, access: i32) -> Option<u16> {
        if access != ACCESS_READ || !(self.kmd_base..self.kmd_base + 4).contains(&address) {
            return None;
        }

        let offset = address - self.kmd_base;
        let register = self.kmd.read_register(offset & !1);

        if address & 1 == 0 {
            Some(register)
        } else {
            Some((register >> 8) & 0x00ff)
        }
    }

    /// Dispatch a physical Qbus write. Byte writes merge the addressed lane
    /// with the current register value before applying the register write.
    pub(crate) fn write(&mut self, address: u32, value: u16, access: i32) -> bool {
        if !(self.kmd_base..self.kmd_base + 4).contains(&address) {
            return false;
        }

        let offset = address - self.kmd_base;
        let register_offset = offset & !1;
        let value = match access {
            ACCESS_WRITE if address & 1 == 0 => value,
            ACCESS_WRITE_BYTE if address & 1 == 0 => {
                let old = self.kmd.read_register(register_offset);
                (old & 0xff00) | (value & 0x00ff)
            }
            ACCESS_WRITE_BYTE => {
                let old = self.kmd.read_register(register_offset);
                (old & 0x00ff) | ((value & 0x00ff) << 8)
            }
            _ => return false,
        };

        self.kmd.write_register(register_offset, value);
        true
    }

    pub(crate) const fn kmd_interrupt_requested(&self) -> bool {
        self.kmd.interrupt_requested()
    }

    pub(crate) fn kmd_mut(&mut self) -> &mut Kmd {
        &mut self.kmd
    }

    pub(crate) const fn kmd(&self) -> &Kmd {
        &self.kmd
    }
}

#[cfg(test)]
mod tests {
    use super::{Qbus, ACCESS_READ, ACCESS_WRITE, ACCESS_WRITE_BYTE, IOPAGE_BASE};

    #[test]
    fn validates_configured_register_window() {
        assert!(Qbus::new(IOPAGE_BASE).is_some());
        assert!(Qbus::new(IOPAGE_BASE + 1).is_none());
        assert!(Qbus::new(IOPAGE_BASE - 4).is_none());
        assert!(Qbus::new(IOPAGE_BASE + 0o20000 - 2).is_none());
    }

    #[test]
    fn dispatches_control_and_data_registers() {
        let mut bus = Qbus::new(IOPAGE_BASE).unwrap();

        assert_eq!(bus.read(IOPAGE_BASE, ACCESS_READ), Some(0o40));
        assert_eq!(bus.read(IOPAGE_BASE + 2, ACCESS_READ), Some(0));

        assert!(bus.write(IOPAGE_BASE, 0o100, ACCESS_WRITE));
        assert!(bus.write(IOPAGE_BASE + 2, 0x1234, ACCESS_WRITE));
        assert_eq!(bus.read(IOPAGE_BASE + 2, ACCESS_READ), Some(0x1234));

        assert_eq!(bus.read(IOPAGE_BASE + 4, ACCESS_READ), None);
        assert!(!bus.write(IOPAGE_BASE + 4, 0, ACCESS_WRITE));
    }

    #[test]
    fn supports_byte_lane_accesses() {
        let mut bus = Qbus::new(IOPAGE_BASE).unwrap();
        assert!(bus.write(IOPAGE_BASE + 2, 0x1234, ACCESS_WRITE));
        assert!(bus.write(IOPAGE_BASE + 3, 0x00ab, ACCESS_WRITE_BYTE));
        assert_eq!(bus.read(IOPAGE_BASE + 2, ACCESS_READ), Some(0xab34));
        assert_eq!(bus.read(IOPAGE_BASE + 3, ACCESS_READ), Some(0x00ab));
    }
}
