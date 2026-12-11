//! Embedded Qbus I/O-page dispatch for the first target device.
//!
//! The DVK-2 base is taken from the fixed-map SIMH DVK implementation. A
//! configurable constructor remains available for alternate hardware maps.

use core::sync::atomic::{AtomicBool, Ordering};

use crate::dvk_kmd::{
    Kmd, KmdDisk, KmdMemory, INTERRUPT_PRIORITY_LEVEL, INTERRUPT_VECTOR, REGISTER_WINDOW_BYTES,
};

/// PDP-11 physical I/O page constants from SIMH's pdp11_defs.h.
pub(crate) const IOPAGE_BASE: u32 = 0o17760000;
pub(crate) const IOPAGE_BYTES: u32 = 0o00020000;
/// DVK-specific SIMH map: IOBA_KMD = IOPAGEBASE + 012140.
pub(crate) const DVK2_KMD_BASE: u32 = IOPAGE_BASE + 0o012140;
/// KW11-L line-clock status register (LKS), physical address 17777546.
pub(crate) const KW11L_CSR: u32 = IOPAGE_BASE + 0o017546;
const KW11L_DONE: u16 = 0o000200;
const KW11L_IE: u16 = 0o000100;

/// SIMH's vendored single-line DL11 transmitter map (IOBA_TTO).
/// The TTO control/status and buffer registers are at +017564 and +017566.
pub(crate) const DL11_RCSR: u32 = IOPAGE_BASE + 0o017560;
pub(crate) const DL11_RBUF: u32 = IOPAGE_BASE + 0o017562;
pub(crate) const DL11_XCSR: u32 = IOPAGE_BASE + 0o017564;
pub(crate) const DL11_XBUF: u32 = IOPAGE_BASE + 0o017566;
const DL11_XCSR_DONE: u16 = 0o000200;
const DL11_XCSR_IE: u16 = 0o000100;
/// Read-only DL11 serial line rate shown in the terminal's right margin.
pub(crate) const TERMINAL_BAUD_RATE: u32 = 9_600;
/// 10 bits per asynchronous character (start + 8 data + stop) at 480 MHz DWT.
const DL11_TX_CHARACTER_CYCLES: u32 =
    ((480_000_000u64 * 10) / TERMINAL_BAUD_RATE as u64) as u32;
const DL11_RCSR_DONE: u16 = 0o000200;
const DL11_RCSR_IE: u16 = 0o000100;
const DL11_RBUF_OVR: u16 = 0o040000;
const DL11_RBUF_ERR: u16 = 0o100000;
const DL11_TTO_PRIORITY: u8 = 4;
const DL11_TTO_VECTOR: u16 = 0o000064;
const DL11_TTI_PRIORITY: u8 = 4;
const DL11_TTI_VECTOR: u16 = 0o000060;
const CLOCK_PRIORITY: u8 = 6;
const CLOCK_VECTOR: u16 = 0o000100;
static CLOCK_RESTART_PENDING: AtomicBool = AtomicBool::new(false);
const INPUT_QUEUE_MASK: usize = 63;
const CONSOLE_QUEUE_MASK: usize = 255;

/// SIMH access modes passed to iopageR/iopageW.
pub(crate) const ACCESS_READ: i32 = 0;
pub(crate) const ACCESS_WRITE: i32 = 2;
pub(crate) const ACCESS_WRITE_BYTE: i32 = 4;

/// Minimal dispatch table. It owns the KMD register state but performs no
/// storage access; queued KMD work is serviced separately in foreground.
pub(crate) struct Qbus {
    kmd_base: u32,
    kmd: Kmd,
    console_queue: [u8; 256],
    console_head: usize,
    console_tail: usize,
    console_writes: u32,
    tx_deadline: u32,
    tx_deadline_active: bool,
    tto_interrupt_enable: bool,
    tto_done: bool,
    rti_interrupt_enable: bool,
    rti_done: bool,
    rti_interrupt_pending: bool,
    rti_data: u16,
    rti_overrun: bool,
    rti_poll_requested: bool,
    rti_read_count: u32,
    rti_last_read: u8,
    // Most recent DL11 RBUF reads: (byte, guest PC sampled at bus access).
    rti_read_trace: [(u8, u16); 4],
    rti_csr_read_count: u32,
    rti_csr_last_read: u16,
    rti_csr_last_pc: u16,
    // Most recent DL11 RCSR reads: (status, guest PC sampled at bus access).
    rti_csr_read_trace: [(u16, u16); 4],
    input_queue: [u8; 64],
    input_head: usize,
    input_tail: usize,
    io_write_count: u32,
    last_io_address: u32,
    last_io_value: u16,
    clock_done: bool,
    clock_interrupt_enable: bool,
    clock_interrupt_pending: bool,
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
            console_queue: [0; 256],
            console_head: 0,
            console_tail: 0,
            console_writes: 0,
            tx_deadline: 0,
            tx_deadline_active: false,
            tto_interrupt_enable: false,
            tto_done: true,
            rti_interrupt_enable: false,
            rti_done: false,
            rti_interrupt_pending: false,
            rti_data: 0,
            rti_overrun: false,
            rti_poll_requested: false,
            rti_read_count: 0,
            rti_last_read: 0,
            rti_read_trace: [(0, 0); 4],
            rti_csr_read_count: 0,
            rti_csr_last_read: 0,
            rti_csr_last_pc: 0,
            rti_csr_read_trace: [(0, 0); 4],
            input_queue: [0; 64],
            input_head: 0,
            input_tail: 0,
            io_write_count: 0,
            last_io_address: 0,
            last_io_value: 0,
            clock_done: false,
            clock_interrupt_enable: false,
            clock_interrupt_pending: false,
        }
    }

    pub(crate) const fn new(kmd_base: u32) -> Option<Self> {
        if (kmd_base & 3) != 0
            || kmd_base < IOPAGE_BASE
            || kmd_base > IOPAGE_BASE + IOPAGE_BYTES - REGISTER_WINDOW_BYTES
        {
            return None;
        }

        Some(Self {
            kmd_base,
            kmd: Kmd::new(),
            console_queue: [0; 256],
            console_head: 0,
            console_tail: 0,
            console_writes: 0,
            tx_deadline: 0,
            tx_deadline_active: false,
            tto_interrupt_enable: false,
            tto_done: true,
            rti_interrupt_enable: false,
            rti_done: false,
            rti_interrupt_pending: false,
            rti_data: 0,
            rti_overrun: false,
            rti_poll_requested: false,
            rti_read_count: 0,
            rti_last_read: 0,
            rti_read_trace: [(0, 0); 4],
            rti_csr_read_count: 0,
            rti_csr_last_read: 0,
            rti_csr_last_pc: 0,
            rti_csr_read_trace: [(0, 0); 4],
            input_queue: [0; 64],
            input_head: 0,
            input_tail: 0,
            io_write_count: 0,
            last_io_address: 0,
            last_io_value: 0,
            clock_done: false,
            clock_interrupt_enable: false,
            clock_interrupt_pending: false,
        })
    }

    /// Dispatch a physical Qbus read. The original SIMH TTI callback decodes
    /// CSR versus RBUF with address bit 1; address bit 0 and access width do
    /// not select a separate byte lane. It returns the full 16-bit register.
    pub(crate) fn read(&mut self, address: u32, access: i32) -> Option<u16> {
        if (KW11L_CSR..=KW11L_CSR + 1).contains(&address) {
            // Reading LKS returns CLOCK/IE and clears the CLOCK monitor bit.
            let value = (if self.clock_done { KW11L_DONE } else { 0 })
                | if self.clock_interrupt_enable { KW11L_IE } else { 0 };
            self.clock_done = false;
            self.clock_interrupt_pending = false;
            return Some(value);
        }
        if (DL11_RCSR..=DL11_RCSR + 3).contains(&address) {
            return match ((address - DL11_RCSR) >> 1) & 1 {
                0 => {
                    // SIMH tti_rd(): reading RCSR only observes DONE and IE.
                    Some((if self.rti_done { DL11_RCSR_DONE } else { 0 })
                        | if self.rti_interrupt_enable { DL11_RCSR_IE } else { 0 })
                },
                _ => {
                    // Reading RBUF acknowledges the receiver. The character
                    // remains in the holding register until the next arrival.
                    let value = self.rti_data;
                    self.rti_done = false;
                    self.rti_overrun = false;
                    self.rti_data &= !(DL11_RBUF_OVR | DL11_RBUF_ERR);
                    self.rti_interrupt_pending = false;
                    // The guest has consumed the holding register. Let the
                    // foreground scheduler deliver the next queued character
                    // immediately instead of waiting for the next 60-Hz poll.
                    self.rti_poll_requested = true;
                    self.rti_read_count = self.rti_read_count.wrapping_add(1);
                    self.rti_last_read = value as u8;
                    Some(value)
                }
            };
        }
        if access != ACCESS_READ {
            return None;
        }
        if address == DL11_XCSR {
            // DL11 TCSR: DONE is read-only; IE is writable.
            return Some(
                (if self.tto_done { DL11_XCSR_DONE } else { 0 })
                    | if self.tto_interrupt_enable { DL11_XCSR_IE } else { 0 },
            );
        }
        if address == DL11_XBUF {
            return Some(0);
        }
        if !(self.kmd_base..self.kmd_base + REGISTER_WINDOW_BYTES).contains(&address) {
            return None;
        }

        let offset = address - self.kmd_base;
        Some(self.kmd.read_register(offset))
    }

    /// Dispatch a physical Qbus write. The receiver decodes with address bit 1;
    /// a write to RBUF acknowledges the holding register just like a read.
    pub(crate) fn write(&mut self, address: u32, value: u16, access: i32) -> bool {
        self.write_at(address, value, access, 0)
    }

    fn write_at(&mut self, address: u32, value: u16, access: i32, now: u32) -> bool {
        if (KW11L_CSR..=KW11L_CSR + 1).contains(&address) {
            // Only bit 6 is writable. The odd byte lane does not contain it.
            if address & 1 == 0 && (access == ACCESS_WRITE || access == ACCESS_WRITE_BYTE) {
                self.clock_interrupt_enable = (value & KW11L_IE) != 0;
                if !self.clock_interrupt_enable {
                    self.clock_interrupt_pending = false;
                }
            }
            return true;
        }
        if (DL11_RCSR..=DL11_RCSR + 3).contains(&address) {
            match ((address - DL11_RCSR) >> 1) & 1 {
                0 => {
                    if address & 1 == 0 {
                        if value & DL11_RCSR_IE == 0 {
                            self.rti_interrupt_pending = false;
                        } else if !self.rti_interrupt_enable && self.rti_done {
                            self.rti_interrupt_pending = true;
                        }
                        self.rti_interrupt_enable = (value & DL11_RCSR_IE) != 0;
                    }
                }
                _ => {
                    // RBUF writes do not load data; they acknowledge the
                    // receiver and clear DONE/overrun just like an RBUF read.
                    self.rti_done = false;
                    self.rti_overrun = false;
                    self.rti_data &= !(DL11_RBUF_OVR | DL11_RBUF_ERR);
                    self.rti_interrupt_pending = false;
                    self.rti_poll_requested = true;
                }
            }
            return true;
        }
        if access != ACCESS_WRITE && access != ACCESS_WRITE_BYTE {
            return false;
        }
        if address == DL11_XBUF {
            let next = (self.console_head + 1) & CONSOLE_QUEUE_MASK;
            if next != self.console_tail {
                // Preserve every guest output byte in the software queue. Some
                // guest console routines write the next byte without polling DONE;
                // dropping those writes corrupts otherwise valid text output.
                let was_empty = self.console_head == self.console_tail;
                self.console_queue[self.console_head] = value as u8;
                self.console_head = next;
                self.console_writes = self.console_writes.wrapping_add(1);
                self.tto_done = false;
                if was_empty {
                    self.tx_deadline = now.wrapping_add(DL11_TX_CHARACTER_CYCLES);
                    self.tx_deadline_active = true;
                }
            }
            return true;
        }
        if address == DL11_XCSR {
            self.tto_interrupt_enable = (value & DL11_XCSR_IE) != 0;
            return true;
        }
        if !(self.kmd_base..self.kmd_base + REGISTER_WINDOW_BYTES).contains(&address) {
            return false;
        }

        let offset = address - self.kmd_base;
        self.kmd.write_register(offset, value);
        true
    }

    /// Run a queued KMD transaction from foreground context only.
    pub(crate) fn service_kmd<M: KmdMemory, D: KmdDisk>(&mut self, memory: &mut M, disks: &D) {
        self.kmd.service(memory, disks);
    }

    /// Reset device state while preserving the fixed Qbus map.
    pub(crate) fn reset_devices(&mut self) {
        self.kmd.reset();
        self.console_head = 0;
        self.console_tail = 0;
        self.console_writes = 0;
        self.tx_deadline = 0;
        self.tx_deadline_active = false;
        self.tto_interrupt_enable = false;
        self.tto_done = true;
        self.rti_interrupt_enable = false;
        self.rti_done = false;
        self.rti_interrupt_pending = false;
        self.rti_data = 0;
        self.rti_overrun = false;
        self.rti_poll_requested = false;
        self.rti_read_count = 0;
        self.rti_last_read = 0;
        self.rti_read_trace = [(0, 0); 4];
        self.rti_csr_read_count = 0;
        self.rti_csr_last_read = 0;
        self.rti_csr_last_pc = 0;
        self.clock_done = false;
        self.clock_interrupt_enable = false;
        self.clock_interrupt_pending = false;
        self.input_head = 0;
        self.input_tail = 0;
        self.reset_io_trace();
    }

    fn record_io_write(&mut self, address: u32, value: u16) {
        self.io_write_count = self.io_write_count.wrapping_add(1);
        self.last_io_address = address;
        self.last_io_value = value;
    }

    fn reset_io_trace(&mut self) {
        self.io_write_count = 0;
        self.last_io_address = 0;
        self.last_io_value = 0;
    }

    pub(crate) const fn io_write_trace(&self) -> (u32, u32, u16) {
        (self.io_write_count, self.last_io_address, self.last_io_value)
    }

    pub(crate) const fn console_write_count(&self) -> u32 {
        self.console_writes
    }

    /// Snapshot the DL11 receiver and input-queue state for the on-screen diagnostic.
    pub(crate) const fn input_trace(&self) -> (u8, bool, bool, usize, u32, u8, [(u8, u16); 4], u32, u16, u16, [(u16, u16); 4]) {
        (
            self.rti_data as u8,
            self.rti_done,
            self.rti_interrupt_enable,
            self.input_head.wrapping_sub(self.input_tail) & INPUT_QUEUE_MASK,
            self.rti_read_count,
            self.rti_last_read,
            self.rti_read_trace,
            self.rti_csr_read_count,
            self.rti_csr_last_read,
            self.rti_csr_last_pc,
            self.rti_csr_read_trace,
        )
    }

    /// Record the last DL11 RCSR read and the guest PC that issued it.
    pub(crate) fn record_rcsr_pc(&mut self, value: u16, pc: u16) {
        self.rti_csr_read_count = self.rti_csr_read_count.wrapping_add(1);
        self.rti_csr_last_read = value;
        self.rti_csr_last_pc = pc;
        self.rti_csr_read_trace[3] = self.rti_csr_read_trace[2];
        self.rti_csr_read_trace[2] = self.rti_csr_read_trace[1];
        self.rti_csr_read_trace[1] = self.rti_csr_read_trace[0];
        self.rti_csr_read_trace[0] = (value, pc);
    }

    /// Attach the guest PC to the RBUF read just completed by the CPU core.
    pub(crate) fn record_rbuf_pc(&mut self, pc: u16) {
        self.rti_read_trace[3] = self.rti_read_trace[2];
        self.rti_read_trace[2] = self.rti_read_trace[1];
        self.rti_read_trace[1] = self.rti_read_trace[0];
        self.rti_read_trace[0] = (self.rti_last_read, pc);
    }

    /// Stage host keyboard events; the emulated TTI service transfers at most
    /// one event per 60-Hz poll into its single-byte holding register.
    pub(crate) fn queue_console_input(&mut self, byte: u8) {
        let next = (self.input_head + 1) & INPUT_QUEUE_MASK;
        if next != self.input_tail {
            self.input_queue[self.input_head] = byte;
            self.input_head = next;
        }
    }

    /// Consume the immediate-service request set by a guest RBUF read.
    pub(crate) fn take_tti_poll_request(&mut self) -> bool {
        core::mem::replace(&mut self.rti_poll_requested, false)
    }

    /// Transfer one queued host character into the one-byte receiver.
    /// A new arrival replaces unread data and records receiver overrun.
    pub(crate) fn poll_console_input(&mut self, _now: u32) {
        if self.input_tail == self.input_head {
            return;
        }

        if self.rti_done {
            self.rti_overrun = true;
        }
        self.rti_data = u16::from(self.input_queue[self.input_tail]);
        if self.rti_overrun {
            self.rti_data |= DL11_RBUF_OVR | DL11_RBUF_ERR;
        }
        self.input_tail = (self.input_tail + 1) & INPUT_QUEUE_MASK;
        self.rti_done = true;
        if self.rti_interrupt_enable {
            self.rti_interrupt_pending = true;
        }
    }

    /// Transfer queued guest console characters to the display terminal.
    pub(crate) fn drain_console(
        &mut self,
        terminal: &mut crate::dvk_terminal::Terminal,
        now: u32,
    ) {
        if self.console_tail == self.console_head {
            return;
        }

        // Complete the serial frame after 10 bit times from the XBUF write.
        if !self.transmit_frame_complete(now) {
            return;
        }

        let byte = self.console_queue[self.console_tail];
        self.console_tail = (self.console_tail + 1) & CONSOLE_QUEUE_MASK;
        terminal.write_byte(byte);
        if self.console_tail == self.console_head {
            self.tx_deadline_active = false;
            self.tto_done = true;
        } else {
            // Keep the serial cadence continuous across queued characters.
            self.tx_deadline = self.tx_deadline.wrapping_add(DL11_TX_CHARACTER_CYCLES);
            self.tx_deadline_active = true;
        }
    }

    #[inline]
    fn transmit_frame_complete(&self, now: u32) -> bool {
        self.tx_deadline_active && (now.wrapping_sub(self.tx_deadline) as i32) >= 0
    }

/// Return the highest-priority pending clock, KMD or DL11 interrupt.
    /// The fixed DVK-2 vector is paired with the controller's IPL 5.
    pub(crate) fn pending_interrupt(&self) -> Option<(u8, u16)> {
        // KW11-L is BR6 and has priority over KMD (BR5) and DL11 (BR4).
        if self.clock_interrupt_pending {
            Some((CLOCK_PRIORITY, CLOCK_VECTOR))
        } else if self.kmd.interrupt_requested() {
            Some((INTERRUPT_PRIORITY_LEVEL, INTERRUPT_VECTOR))
        } else if self.rti_interrupt_pending {
            Some((DL11_TTI_PRIORITY, DL11_TTI_VECTOR))
        } else if self.tto_interrupt_enable && self.tto_done {
            Some((DL11_TTO_PRIORITY, DL11_TTO_VECTOR))
        } else {
            None
        }
    }

    /// Apply one 50-Hz line-clock edge.
    fn clock_tick(&mut self) {
        self.clock_done = true;
        if self.clock_interrupt_enable {
            self.clock_interrupt_pending = true;
        }
    }

    fn acknowledge_clock_interrupt(&mut self) {
        self.clock_interrupt_pending = false;
    }

    /// The SIMH dli_iack() callback clears the request, not RCSR.DONE.
    fn acknowledge_tti_interrupt(&mut self) {
        self.rti_interrupt_pending = false;
    }
}

#[cfg(test)]
mod tests {
    use super::{
        clock_tick, iopageW, pending_interrupt, reset_devices, take_clock_restart,
        Qbus, ACCESS_READ, ACCESS_WRITE, ACCESS_WRITE_BYTE, CLOCK_PRIORITY, CLOCK_VECTOR,
        KW11L_CSR, KW11L_DONE, KW11L_IE,
        DL11_RBUF, DL11_RBUF_ERR, DL11_RBUF_OVR, DL11_RCSR, DL11_RCSR_DONE, DL11_RCSR_IE,
        DL11_TTO_PRIORITY, DL11_TTO_VECTOR, DL11_XBUF, DL11_XCSR, DVK2_KMD_BASE,
        INTERRUPT_PRIORITY_LEVEL, INTERRUPT_VECTOR, IOPAGE_BASE,
    };

    #[test]
    fn clock_interrupt_has_priority_and_reset_clears_it() {
        reset_devices();
        let _ = take_clock_restart();

        assert_eq!(pending_interrupt(), None);
        assert_eq!(iopageW(KW11L_IE as i32, KW11L_CSR, ACCESS_WRITE), 0);
        assert_eq!(
            iopageW(0o100, DVK2_KMD_BASE, ACCESS_WRITE),
            0
        );
        assert_eq!(
            pending_interrupt(),
            Some((INTERRUPT_PRIORITY_LEVEL, INTERRUPT_VECTOR))
        );

        clock_tick();
        assert_eq!(
            pending_interrupt(),
            Some((CLOCK_PRIORITY, CLOCK_VECTOR))
        );

        reset_devices();
        assert_eq!(pending_interrupt(), None);
        assert!(take_clock_restart());
        assert!(!take_clock_restart());
    }

    #[test]
    fn models_kw11l_clock_status_and_interrupt_enable() {
        let mut bus = Qbus::dvk2();
        assert_eq!(bus.read(KW11L_CSR, ACCESS_READ), Some(0));

        // A tick sets CLOCK, but does not interrupt while IE is clear.
        bus.clock_tick();
        assert_eq!(bus.pending_interrupt(), None);
        assert_eq!(bus.read(KW11L_CSR, ACCESS_READ), Some(KW11L_DONE));

        // Enabling IE takes effect on the next line-clock edge.
        assert!(bus.write(KW11L_CSR, KW11L_IE, ACCESS_WRITE));
        assert_eq!(bus.read(KW11L_CSR, ACCESS_READ), Some(KW11L_IE));
        bus.clock_tick();
        assert_eq!(bus.pending_interrupt(), Some((CLOCK_PRIORITY, CLOCK_VECTOR)));
        assert_eq!(
            bus.read(KW11L_CSR, ACCESS_READ),
            Some(KW11L_DONE | KW11L_IE)
        );
        assert_eq!(bus.pending_interrupt(), None);

        // Interrupt acknowledge clears the request, not the CLOCK status bit.
        bus.clock_tick();
        bus.acknowledge_clock_interrupt();
        assert_eq!(bus.pending_interrupt(), None);
        assert_eq!(
            bus.read(KW11L_CSR, ACCESS_READ),
            Some(KW11L_DONE | KW11L_IE)
        );

        // Disabling IE suppresses subsequent clock interrupts.
        assert!(bus.write(KW11L_CSR, 0, ACCESS_WRITE));
        bus.clock_tick();
        assert_eq!(bus.pending_interrupt(), None);
        assert_eq!(bus.read(KW11L_CSR, ACCESS_READ), Some(KW11L_DONE));
    }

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
        assert_eq!(bus.pending_interrupt(), Some((5, 0o170)));
        assert!(bus.write(DVK2_KMD_BASE, 0o101, ACCESS_WRITE));
        assert_eq!(bus.pending_interrupt(), None);
        assert!(bus.write(DVK2_KMD_BASE + 2, 0x1234, ACCESS_WRITE));
        assert_eq!(bus.read(DVK2_KMD_BASE + 2, ACCESS_READ), Some(0x1234));

        assert_eq!(bus.read(DVK2_KMD_BASE + 4, ACCESS_READ), None);
        assert!(!bus.write(DVK2_KMD_BASE + 4, 0, ACCESS_WRITE));
    }

    #[test]
    fn models_dl11_transmitter_and_console_queue() {
        let mut bus = Qbus::dvk2();
        assert_eq!(bus.read(DL11_XCSR, ACCESS_READ), Some(DL11_XCSR_DONE));
        assert!(bus.write(DL11_XCSR, 0o100, ACCESS_WRITE));
        assert_eq!(bus.pending_interrupt(), Some((DL11_TTO_PRIORITY, DL11_TTO_VECTOR)));
        assert!(bus.write(DL11_XBUF, b'A' as u16, ACCESS_WRITE));
        assert_eq!(bus.read(DL11_XCSR, ACCESS_READ), Some(0o100));
        assert_eq!(bus.pending_interrupt(), None);
        // Back-to-back guest writes must be retained rather than lost.
        assert!(bus.write(DL11_XBUF, b'B' as u16, ACCESS_WRITE));
        assert_eq!(bus.read(DL11_XCSR, ACCESS_READ), Some(0o100));
        assert_eq!(bus.console_queue[bus.console_tail], b'A');
        assert_eq!(bus.console_queue[(bus.console_tail + 1) & CONSOLE_QUEUE_MASK], b'B');
        assert_eq!(bus.console_head, (bus.console_tail + 2) & CONSOLE_QUEUE_MASK);
    }

    #[test]
    fn dl11_transmit_frame_takes_ten_bit_times_at_configured_baud() {
        let mut bus = Qbus::dvk2();
        assert!(bus.write_at(DL11_XBUF, b'X' as u16, ACCESS_WRITE, 100));
        assert_eq!(bus.read(DL11_XCSR, ACCESS_READ), Some(0));
        assert!(!bus.transmit_frame_complete(500_099));
        assert!(bus.transmit_frame_complete(500_100));
    }

    #[test]
    fn models_dl11_keyboard_receiver_and_interrupt() {
        let mut bus = Qbus::dvk2();
        assert_eq!(bus.read(DL11_RCSR, ACCESS_READ), Some(0));
        assert!(bus.write(DL11_RCSR, DL11_RCSR_IE, ACCESS_WRITE));
        bus.queue_console_input(b'X');
        assert_eq!(bus.pending_interrupt(), None);
        assert_eq!(bus.read(DL11_RCSR, ACCESS_READ), Some(DL11_RCSR_IE));

        // The 60-Hz service transfers host input into the one-byte receiver.
        bus.poll_console_input(1_000_000);
        assert_eq!(bus.read(DL11_RCSR, ACCESS_READ), Some(DL11_RCSR_DONE | DL11_RCSR_IE));
        assert_eq!(bus.pending_interrupt(), Some((4, 0o060)));
        bus.acknowledge_tti_interrupt();
        assert_eq!(bus.read(DL11_RCSR, ACCESS_READ), Some(DL11_RCSR_DONE | DL11_RCSR_IE));
        assert_eq!(bus.pending_interrupt(), None);

        // RBUF returns the holding byte and clears DONE and the interrupt.
        assert_eq!(bus.read(DL11_RBUF, ACCESS_READ), Some(b'X' as u16));
        assert_eq!(bus.read(DL11_RCSR, ACCESS_READ), Some(DL11_RCSR_IE));
    }

    #[test]
    fn matches_simh_tti_receiver_register_and_poll_semantics() {
        let mut bus = Qbus::dvk2();

        // Host input is invisible until the periodic terminal service polls it.
        bus.queue_console_input(0xC1);
        assert_eq!(bus.read(DL11_RCSR + 1, ACCESS_READ), Some(0));
        bus.poll_console_input(1_000);
        assert_eq!(bus.read(DL11_RCSR, ACCESS_READ), Some(DL11_RCSR_DONE));

        // RBUF returns the holding byte, then clears DONE.
        assert_eq!(bus.read(DL11_RBUF + 1, ACCESS_READ), Some(b'A' as u16));
        assert_eq!(bus.read(DL11_RCSR, ACCESS_READ), Some(0));

        // Odd CSR writes are ignored; even writes change IE.
        assert!(bus.write(DL11_RCSR + 1, DL11_RCSR_IE, ACCESS_WRITE_BYTE));
        assert_eq!(bus.read(DL11_RCSR, ACCESS_READ), Some(0));
        assert!(bus.write(DL11_RCSR, DL11_RCSR_IE, ACCESS_WRITE_BYTE));
        assert_eq!(bus.read(DL11_RCSR, ACCESS_READ), Some(DL11_RCSR_IE));

        // One service poll transfers one byte; RBUF clears DONE before the next poll.
        bus.queue_console_input(b'X');
        bus.queue_console_input(b'Y');
        bus.poll_console_input(2_000);
        assert_eq!(bus.read(DL11_RCSR, ACCESS_READ), Some(DL11_RCSR_DONE | DL11_RCSR_IE));
        assert_eq!(bus.read(DL11_RBUF, ACCESS_READ), Some(b'X' as u16));
        assert_eq!(bus.read(DL11_RCSR, ACCESS_READ), Some(DL11_RCSR_IE));
        bus.poll_console_input(3_000);
        assert_eq!(bus.read(DL11_RCSR, ACCESS_READ), Some(DL11_RCSR_DONE | DL11_RCSR_IE));
        assert_eq!(bus.read(DL11_RBUF, ACCESS_READ), Some(b'Y' as u16));
        assert_eq!(bus.read(DL11_RCSR, ACCESS_READ), Some(DL11_RCSR_IE));

        // An empty RBUF read retains the previous holding-register value.
        assert_eq!(bus.read(DL11_RBUF, ACCESS_READ), Some(b'Y' as u16));

        // RBUF writes acknowledge the receiver but do not change its data.
        bus.queue_console_input(b'Z');
        bus.poll_console_input(4_000);
        assert!(bus.write(DL11_RBUF, 0x1234, ACCESS_WRITE));
        assert_eq!(bus.read(DL11_RCSR, ACCESS_READ), Some(DL11_RCSR_IE));
        assert_eq!(bus.read(DL11_RBUF, ACCESS_READ), Some(b'Z' as u16));
    }

    #[test]
    fn dl11_receiver_polls_one_byte_and_honors_ie_and_overrun_age() {
        let mut bus = Qbus::dvk2();
        bus.write(DL11_RCSR, DL11_RCSR_IE, ACCESS_WRITE);
        bus.queue_console_input(b'A');
        bus.queue_console_input(b'B');
        assert_eq!(bus.pending_interrupt(), None);

        bus.poll_console_input(1);
        assert_eq!(bus.pending_interrupt(), Some((4, 0o060)));
        assert_eq!(bus.read(DL11_RBUF, ACCESS_READ), Some(b'A' as u16));
        assert_eq!(bus.pending_interrupt(), None);

        bus.poll_console_input(2);
        assert_eq!(bus.read(DL11_RBUF, ACCESS_READ), Some(b'B' as u16));
        assert_eq!(bus.pending_interrupt(), None);

        // With IE disabled, a polled byte sets DONE but not an interrupt.
        bus.write(DL11_RCSR, 0, ACCESS_WRITE);
        bus.queue_console_input(b'C');
        bus.poll_console_input(3);
        assert_eq!(bus.pending_interrupt(), None);
        bus.write(DL11_RCSR, DL11_RCSR_IE, ACCESS_WRITE);
        assert_eq!(bus.pending_interrupt(), Some((4, 0o060)));
        assert_eq!(bus.read(DL11_RBUF, ACCESS_READ), Some(b'C' as u16));

        // A new arrival overwrites unread data immediately and sets OVR/ERR.
        bus.queue_console_input(b'D');
        bus.poll_console_input(10);
        bus.queue_console_input(b'E');
        bus.poll_console_input(11);
        assert_eq!(
            bus.read(DL11_RBUF, ACCESS_READ),
            Some((b'E' as u16) | DL11_RBUF_OVR | DL11_RBUF_ERR)
        );
        assert!(!bus.rti_overrun);

        // Eight-bit input is preserved, including bit 7.
        bus.queue_console_input(0xC1);
        bus.poll_console_input(12);
        assert_eq!(bus.read(DL11_RBUF, ACCESS_READ), Some(0xC1));

        // A write to RBUF acknowledges DONE without changing its data.
        bus.queue_console_input(b'F');
        bus.poll_console_input(13);
        assert!(bus.write(DL11_RBUF, 0x1234, ACCESS_WRITE));
        assert_eq!(bus.read(DL11_RCSR, ACCESS_READ), Some(DL11_RCSR_IE));
        assert_eq!(bus.read(DL11_RBUF, ACCESS_READ), Some(b'F' as u16));
    }

    #[test]
    fn follows_upstream_register_selection_for_odd_addresses() {
        let mut bus = Qbus::dvk2();
        assert!(bus.write(DVK2_KMD_BASE + 2, 0x1234, ACCESS_WRITE));
        assert_eq!(bus.read(DVK2_KMD_BASE + 2, ACCESS_READ), Some(0x1234));
        assert_eq!(bus.read(DVK2_KMD_BASE + 3, ACCESS_READ), Some(0x1234));
        assert!(bus.write(DVK2_KMD_BASE + 3, 0x00ab, ACCESS_WRITE_BYTE));
        assert_eq!(bus.read(DVK2_KMD_BASE + 2, ACCESS_READ), Some(0x00ab));
    }
}

/*
 * Replacement for SIMH's hosted pdp11_io_lib.c iopageR/iopageW entry points.
 * The CPU interpreter calls these synchronously from foreground context.
 * Do not call them from an interrupt handler or concurrently from another
 * execution context: the KMD register model is intentionally single-owner.
 */

/// Service any queued KMD command from the main foreground loop.
///
/// This is intentionally not called by iopageW or an interrupt handler.
pub(crate) fn service_foreground<M: KmdMemory, D: KmdDisk>(memory: &mut M, disks: &D) {
    let bus = unsafe { &mut *core::ptr::addr_of_mut!(EMBEDDED_QBUS) };
    bus.service_kmd(memory, disks);
}

/// Queue one physical keyboard character for the emulated DL11 receiver.
pub(crate) fn queue_console_input(byte: u8) {
    let bus = unsafe { &mut *core::ptr::addr_of_mut!(EMBEDDED_QBUS) };
    bus.queue_console_input(byte);
}


/// Drain characters written to the emulated DL11 console transmitter.
pub(crate) fn drain_console_output(
    terminal: &mut crate::dvk_terminal::Terminal,
    now: u32,
) {
    let bus = unsafe { &mut *core::ptr::addr_of_mut!(EMBEDDED_QBUS) };
    bus.drain_console(terminal, now);
}

/// Number of guest writes to the DL11 transmitter since device reset.
pub(crate) fn console_write_count() -> u32 {
    let bus = unsafe { &*core::ptr::addr_of!(EMBEDDED_QBUS) };
    bus.console_write_count()
}

/// Reset only the diagnostic I/O-write trace, preserving device and console state.
pub(crate) fn reset_io_trace() {
    let bus = unsafe { &mut *core::ptr::addr_of_mut!(EMBEDDED_QBUS) };
    bus.reset_io_trace();
}

/// Return (write count, last physical address, last value) for guest I/O writes.
pub(crate) fn io_write_trace() -> (u32, u32, u16) {
    let bus = unsafe { &*core::ptr::addr_of!(EMBEDDED_QBUS) };
    bus.io_write_trace()
}

/// Return receiver data/status, staged input depth, and the diagnostic read trace.
pub(crate) fn input_trace() -> (u8, bool, bool, usize, u32, u8, [(u8, u16); 4], u32, u16, u16, [(u16, u16); 4]) {
    let bus = unsafe { &*core::ptr::addr_of!(EMBEDDED_QBUS) };
    bus.input_trace()
}

/// Sample the KMD interrupt request after a CPU slice and device service.
///
/// The platform republishes this level/vector to the CPU bridge after each
/// instruction batch because the CPU-side bridge acknowledges accepted requests.
pub(crate) fn pending_interrupt() -> Option<(u8, u16)> {
    let bus = unsafe { &*core::ptr::addr_of!(EMBEDDED_QBUS) };
    bus.pending_interrupt()
}

/// Post one 50-Hz KW11-L line-clock edge.
pub(crate) fn clock_tick() {
    let bus = unsafe { &mut *core::ptr::addr_of_mut!(EMBEDDED_QBUS) };
    bus.clock_tick();
}

/// Consume a request to service TTI immediately after the guest reads RBUF.
pub(crate) fn take_tti_poll_request() -> bool {
    let bus = unsafe { &mut *core::ptr::addr_of_mut!(EMBEDDED_QBUS) };
    bus.take_tti_poll_request()
}

/// Run one 60-Hz DL11 terminal-input service poll.
pub(crate) fn poll_console_input(now: u32) {
    let bus = unsafe { &mut *core::ptr::addr_of_mut!(EMBEDDED_QBUS) };
    bus.poll_console_input(now);
}

/// Consume a device-reset notification so the scheduler restarts the first
/// clock interval from the reset point, as SIMH's clk_reset() does.
pub(crate) fn take_clock_restart() -> bool {
    CLOCK_RESTART_PENDING.swap(false, Ordering::AcqRel)
}

/// The CPU bridge calls this when it accepts an interrupt vector. Clock and
/// DL11 receiver requests are acknowledged independently of their status bits;
/// KMD requests remain owned by the KMD controller.
#[unsafe(no_mangle)]
pub extern "C" fn pdp11_embedded_interrupt_ack(vector: u16) {
    let bus = unsafe { &mut *core::ptr::addr_of_mut!(EMBEDDED_QBUS) };
    if vector == CLOCK_VECTOR {
        bus.acknowledge_clock_interrupt();
    } else if vector == DL11_TTI_VECTOR {
        bus.acknowledge_tti_interrupt();
    }
}

const SCPE_OK: i32 = 0;
const SCPE_NXM: i32 = 64;

static mut EMBEDDED_QBUS: Qbus = Qbus::dvk2();

/// Reset the emulated devices before loading the boot image.
pub(crate) fn reset_devices() {
    CLOCK_RESTART_PENDING.store(true, Ordering::Release);
    let bus = unsafe { &mut *core::ptr::addr_of_mut!(EMBEDDED_QBUS) };
    bus.reset_devices();
}

/// SIMH-compatible Qbus read entry point.
///
/// # Safety
/// When access is READ, data must point to a writable i32.
#[unsafe(no_mangle)]
pub extern "C" fn iopageR(data: *mut i32, address: u32, access: i32) -> i32 {
    if data.is_null() {
        return SCPE_NXM;
    }

    let bus = unsafe { &mut *core::ptr::addr_of_mut!(EMBEDDED_QBUS) };
    let is_dl11_rx = (DL11_RCSR..=DL11_RCSR + 3).contains(&address);
    let is_rbuf = is_dl11_rx && (((address - DL11_RCSR) >> 1) & 1) != 0;
    let pc = if is_dl11_rx { crate::dvk_cpu::program_counter() } else { 0 };
    let Some(value) = bus.read(address, access) else {
        return SCPE_NXM;
    };
    if is_rbuf {
        bus.record_rbuf_pc(pc);
    } else if is_dl11_rx {
        bus.record_rcsr_pc(value, pc);
    }

    unsafe { core::ptr::write(data, i32::from(value)) };
    SCPE_OK
}

/// SIMH-compatible Qbus write entry point.
///
/// This only updates KMD registers and queues work. It never accesses FatFs.
#[unsafe(no_mangle)]
pub extern "C" fn iopageW(data: i32, address: u32, access: i32) -> i32 {
    let bus = unsafe { &mut *core::ptr::addr_of_mut!(EMBEDDED_QBUS) };
    bus.record_io_write(address, data as u16);
    let now = if address == DL11_XBUF {
        cortex_m::peripheral::DWT::cycle_count()
    } else {
        0
    };
    if bus.write_at(address, data as u16, access, now) {
        SCPE_OK
    } else {
        SCPE_NXM
    }
}


/// SIMH CPU RESET instruction callback. Device reset is performed in the
/// instruction's foreground execution context, never from an interrupt.
#[unsafe(no_mangle)]
pub extern "C" fn pdp11_embedded_reset_devices() {
    CLOCK_RESTART_PENDING.store(true, Ordering::Release);
    let bus = unsafe { &mut *core::ptr::addr_of_mut!(EMBEDDED_QBUS) };
    bus.reset_devices();
}


/// Exercise the live C ABI entry points without starting the guest CPU.
/// This verifies the KMD register window and the IPL/vector request contract.
pub(crate) fn smoke_test() -> bool {
    let mut value = 0i32;

    if iopageR(&mut value, DVK2_KMD_BASE, ACCESS_READ) != SCPE_OK || value != 0o40 {
        return false;
    }
    if iopageR(&mut value, DVK2_KMD_BASE + 2, ACCESS_READ) != SCPE_OK || value != 0 {
        return false;
    }
    if iopageR(&mut value, DVK2_KMD_BASE + 4, ACCESS_READ) != SCPE_NXM {
        return false;
    }
    if iopageW(0o100, DVK2_KMD_BASE, ACCESS_WRITE) != SCPE_OK
        || pending_interrupt() != Some((INTERRUPT_PRIORITY_LEVEL, INTERRUPT_VECTOR))
    {
        return false;
    }
    if iopageW(0o101, DVK2_KMD_BASE, ACCESS_WRITE) != SCPE_OK
        || pending_interrupt().is_some()
    {
        return false;
    }

    pdp11_embedded_reset_devices();
    iopageR(&mut value, DVK2_KMD_BASE, ACCESS_READ) == SCPE_OK && value == 0o40
}
