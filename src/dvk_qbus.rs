//! Embedded Qbus I/O-page dispatch for the first target device.
//!
//! The DVK-2 base is taken from the fixed-map SIMH DVK implementation. A
//! the firmware uses the fixed DVK-2 hardware map.

use core::sync::atomic::{AtomicBool, Ordering};

unsafe extern "C" {
    fn pdp11_embedded_set_interrupt(priority_level: u8, vector: u16);
    fn pdp11_embedded_clear_interrupt();
}

use crate::dvk_kmd::{
    Kmd, KmdDisk, KmdMemory, INTERRUPT_PRIORITY_LEVEL, INTERRUPT_VECTOR, REGISTER_WINDOW_BYTES,
};
use crate::dvk_dw::{Dw, DwDisk, INTERRUPT_PRIORITY_LEVEL as DW_PRIORITY, INTERRUPT_VECTOR as DW_VECTOR};

/// PDP-11 physical I/O page constants from SIMH's pdp11_defs.h.
pub(crate) const IOPAGE_BASE: u32 = 0o17760000;
#[cfg(test)]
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
#[cfg(test)]
pub(crate) const DL11_RBUF: u32 = IOPAGE_BASE + 0o017562;
pub(crate) const DL11_XCSR: u32 = IOPAGE_BASE + 0o017564;
pub(crate) const DL11_XBUF: u32 = IOPAGE_BASE + 0o017566;
const DL11_XCSR_DONE: u16 = 0o000200;
const DL11_XCSR_IE: u16 = 0o000100;
/// Read-only DL11 serial line rate shown in the terminal's right margin.
static TERMINAL_BAUD_RATE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(9_600);
pub(crate) fn configure_terminal_baud(baud:u32){TERMINAL_BAUD_RATE.store(baud,Ordering::Relaxed);}
pub(crate) fn terminal_baud_rate()->u32{TERMINAL_BAUD_RATE.load(Ordering::Relaxed)}
pub(crate) fn tti_rbuf_repoll_cycles()->u32{((480_000_000u64*10)/terminal_baud_rate()as u64)as u32}
/// DWT cycles required to transmit one 10-bit serial character.
#[inline]
fn dl11_tx_character_cycles() -> u32 {
    ((480_000_000u64 * 10) / terminal_baud_rate() as u64) as u32
}
const DL11_RCSR_DONE: u16 = 0o000200;
const DL11_RCSR_IE: u16 = 0o000100;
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
    dw: Dw,
    console_queue: [u8; 256],
    console_head: usize,
    console_tail: usize,
    tx_deadline: u32,
    tx_deadline_active: bool,
    tto_interrupt_enable: bool,
    tto_done: bool,
    tto_interrupt_pending: bool,
    rti_interrupt_enable: bool,
    rti_done: bool,
    rti_interrupt_pending: bool,
    rti_data: u16,
    tti_poll_reschedule_requested: bool,
    input_queue: [u8; 64],
    input_head: usize,
    input_tail: usize,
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
            dw: Dw::new(),
            console_queue: [0; 256],
            console_head: 0,
            console_tail: 0,
            tx_deadline: 0,
            tx_deadline_active: false,
            tto_interrupt_enable: false,
            tto_done: true,
            tto_interrupt_pending: false,
            rti_interrupt_enable: false,
            rti_done: false,
            rti_interrupt_pending: false,
            rti_data: 0,
            tti_poll_reschedule_requested: false,
            input_queue: [0; 64],
            input_head: 0,
            input_tail: 0,
            clock_done: false,
            clock_interrupt_enable: false,
            clock_interrupt_pending: false,
        }
    }

    #[cfg(test)]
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
            dw: Dw::new(),
            console_queue: [0; 256],
            console_head: 0,
            console_tail: 0,
            tx_deadline: 0,
            tx_deadline_active: false,
            tto_interrupt_enable: false,
            tto_done: true,
            tto_interrupt_pending: false,
            rti_interrupt_enable: false,
            rti_done: false,
            rti_interrupt_pending: false,
            rti_data: 0,
            tti_poll_reschedule_requested: false,
            input_queue: [0; 64],
            input_head: 0,
            input_tail: 0,
            clock_done: false,
            clock_interrupt_enable: false,
            clock_interrupt_pending: false,
        })
    }

    /// Dispatch a physical Qbus read. The original SIMH TTI callback decodes
    /// CSR versus RBUF with address bit 1; address bit 0 and access width do
    /// not select a separate byte lane. It returns the full 16-bit register.
    pub(crate) fn read(&mut self, address: u32, access: i32) -> Option<u16> {
        if access == ACCESS_READ
            && (crate::dvk_dw::REGISTER_BASE..crate::dvk_dw::REGISTER_BASE + crate::dvk_dw::REGISTER_WINDOW_BYTES).contains(&address)
        {
            if let Some(value) = self.dw.read(address, cortex_m::peripheral::DWT::cycle_count()) {
                return Some(value);
            }
        }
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
                    // RCSR reports the receiver holding register, not the host
                    // input queue. DONE is cleared only by an RBUF read.
                    Some((if self.rti_done { DL11_RCSR_DONE } else { 0 })
                        | if self.rti_interrupt_enable { DL11_RCSR_IE } else { 0 })
                },
                _ => {
                    // SIMH TTI: reading RBUF clears DONE and the interrupt
                    // request, returns the last byte, and schedules the next
                    // input-service poll. An empty read retains the last byte.
                    self.rti_done = false;
                    self.rti_interrupt_pending = false;
                    self.tti_poll_reschedule_requested = true;
                    Some(self.rti_data)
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
    /// RBUF writes are ignored and do not consume queued keyboard input.
    #[cfg(test)]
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
                    // RBUF is read-only; writes do not consume queued input.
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
                self.tto_done = false;
                self.tto_interrupt_pending = false;
                if was_empty {
                    self.tx_deadline = now.wrapping_add(dl11_tx_character_cycles());
                    self.tx_deadline_active = true;
                }
            }
            return true;
        }
        if address == DL11_XCSR {
            let enable = (value & DL11_XCSR_IE) != 0;
            if !enable {
                self.tto_interrupt_pending = false;
            } else if !self.tto_interrupt_enable && self.tto_done {
                self.tto_interrupt_pending = true;
            }
            self.tto_interrupt_enable = enable;
            return true;
        }
        if self.dw.write(address, value, access, now) { return true; }
        if !(self.kmd_base..self.kmd_base + REGISTER_WINDOW_BYTES).contains(&address) {
            return false;
        }

        let offset = address - self.kmd_base;
        self.kmd.write_register(offset, value);
        true
    }

    /// Service queued KMD and DW operations from foreground context only.
    pub(crate) fn service_kmd<M: KmdMemory, D: KmdDisk + DwDisk>(
        &mut self, memory: &mut M, disks: &D, now: u32,
    ) {
        self.kmd.service(memory, disks);
        self.dw.service(disks, now);
    }

    /// Reset device state while preserving the fixed Qbus map.
    pub(crate) fn reset_devices(&mut self) {
        self.kmd.reset();
        self.dw.reset(cortex_m::peripheral::DWT::cycle_count());
        self.console_head = 0;
        self.console_tail = 0;
        self.tx_deadline = 0;
        self.tx_deadline_active = false;
        self.tto_interrupt_enable = false;
        self.tto_done = true;
        self.tto_interrupt_pending = false;
        self.rti_interrupt_enable = false;
        self.rti_done = false;
        self.rti_interrupt_pending = false;
        self.rti_data = 0;
        self.tti_poll_reschedule_requested = false;
        self.clock_done = false;
        self.clock_interrupt_enable = false;
        self.clock_interrupt_pending = false;
        self.input_head = 0;
        self.input_tail = 0;
    }

    /// Queue host keyboard input. The bytes become visible to the emulated
    /// DL11 only when the periodic TTI service transfers one into its BUF.
    pub(crate) fn queue_console_input(&mut self, byte: u8) {
        let next = (self.input_head + 1) & INPUT_QUEUE_MASK;
        if next != self.input_tail {
            self.input_queue[self.input_head] = byte;
            self.input_head = next;
        }
    }

    /// RBUF reads reschedule the next SIMH-style TTI input service.
    pub(crate) fn take_tti_poll_reschedule(&mut self) -> bool {
        core::mem::replace(&mut self.tti_poll_reschedule_requested, false)
    }

    /// Run one terminal-input service poll. Like SIMH TTI, a new character
    /// is transferred only when the one-byte receiver is empty.
    pub(crate) fn poll_console_input(&mut self, _now: u32) {
        if self.rti_done || self.input_tail == self.input_head {
            return;
        }

        self.rti_data = u16::from(self.input_queue[self.input_tail]);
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
            if self.tto_interrupt_enable {
                self.tto_interrupt_pending = true;
            }
        } else {
            // Keep the serial cadence continuous across queued characters.
            self.tx_deadline = self.tx_deadline.wrapping_add(dl11_tx_character_cycles());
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
        } else if self.dw.interrupt_requested() {
            Some((DW_PRIORITY, DW_VECTOR))
        } else if self.kmd.interrupt_requested() {
            Some((INTERRUPT_PRIORITY_LEVEL, INTERRUPT_VECTOR))
        } else if self.rti_interrupt_pending {
            Some((DL11_TTI_PRIORITY, DL11_TTI_VECTOR))
        } else if self.tto_interrupt_pending {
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

    /// CPU interrupt acceptance clears the request only. RCSR.DONE and BUF
    /// remain untouched until the guest reads RBUF.
    fn acknowledge_tti_interrupt(&mut self) {
        self.rti_interrupt_pending = false;
    }

    fn acknowledge_tto_interrupt(&mut self) {
        self.tto_interrupt_pending = false;
    }
}

/// Publish the live Qbus interrupt line to the CPU immediately after a
/// guest-visible register side effect. eCat3 updates VIRQ synchronously.
fn sync_interrupt_bridge() {
    let pending = EMBEDDED_QBUS.0.borrow().pending_interrupt();
    unsafe {
        match pending {
            Some((level, vector)) => pdp11_embedded_set_interrupt(level, vector),
            None => pdp11_embedded_clear_interrupt(),
        }
    }
}

#[cfg(test)]
#[path = "dvk_qbus_tests.rs"]
mod tests;

/*
 * Replacement for SIMH's hosted pdp11_io_lib.c iopageR/iopageW entry points.
 * The CPU interpreter calls these synchronously from foreground context.
 * Do not call them from an interrupt handler or concurrently from another
 * execution context: the KMD register model is intentionally single-owner.
 */

/// Service any queued KMD command from the main foreground loop.
///
/// This is intentionally not called by iopageW or an interrupt handler.
pub(crate) fn service_foreground<M: KmdMemory, D: KmdDisk + DwDisk>(memory: &mut M, disks: &D) {
    let now = cortex_m::peripheral::DWT::cycle_count();
    EMBEDDED_QBUS.0.borrow_mut().service_kmd(memory, disks, now);
}

/// Queue one physical keyboard character for the emulated DL11 receiver.
pub(crate) fn queue_console_input(byte: u8) {
    EMBEDDED_QBUS.0.borrow_mut().queue_console_input(byte);
}


/// Drain characters written to the emulated DL11 console transmitter.
pub(crate) fn drain_console_output(
    terminal: &mut crate::dvk_terminal::Terminal,
    now: u32,
) {
    EMBEDDED_QBUS.0.borrow_mut().drain_console(terminal, now);
}

/// Sample the KMD interrupt request after a CPU slice and device service.
///
/// The platform republishes this level/vector to the CPU bridge after each
/// instruction batch because the CPU-side bridge acknowledges accepted requests.
pub(crate) fn pending_interrupt() -> Option<(u8, u16)> {
    EMBEDDED_QBUS.0.borrow().pending_interrupt()
}

/// Post one 50-Hz KW11-L line-clock edge.
pub(crate) fn clock_tick() {
    EMBEDDED_QBUS.0.borrow_mut().clock_tick();
}

/// Consume the request to reschedule TTI after the guest reads RBUF.
pub(crate) fn take_tti_poll_reschedule() -> bool {
    EMBEDDED_QBUS.0.borrow_mut().take_tti_poll_reschedule()
}

/// Run one 60-Hz DL11 terminal-input service poll.
pub(crate) fn poll_console_input(now: u32) {
    EMBEDDED_QBUS.0.borrow_mut().poll_console_input(now);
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
    {
        let mut bus = EMBEDDED_QBUS.0.borrow_mut();
        if vector == DW_VECTOR {
            bus.dw.acknowledge_interrupt(vector);
        } else if vector == CLOCK_VECTOR {
            bus.acknowledge_clock_interrupt();
        } else if vector == DL11_TTI_VECTOR {
            bus.acknowledge_tti_interrupt();
        } else if vector == DL11_TTO_VECTOR {
            bus.acknowledge_tto_interrupt();
        }
    }
    sync_interrupt_bridge();
}

const SCPE_OK: i32 = 0;
const SCPE_NXM: i32 = 64;

// The Qbus is accessed only by the single-core foreground CPU and its
// synchronous C callbacks. No interrupt handler accesses this object.
// RefCell detects accidental reentrant mutable access.
// SAFETY: the firmware has one execution core and the access restriction above
// prevents concurrent access while a Ref/RefMut is live.
struct SharedQbus(core::cell::RefCell<Qbus>);
unsafe impl Sync for SharedQbus {}

static EMBEDDED_QBUS: SharedQbus = SharedQbus(core::cell::RefCell::new(Qbus::dvk2()));

/// Reset all emulated devices before loading the guest boot image.
pub(crate) fn reset_for_boot() {
    CLOCK_RESTART_PENDING.store(true, Ordering::Release);
    EMBEDDED_QBUS.0.borrow_mut().reset_devices();
    sync_interrupt_bridge();
}

#[cfg(test)]
pub(crate) fn reset_devices() {
    reset_for_boot();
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

    let value = {
        EMBEDDED_QBUS.0.borrow_mut().read(address, access)
    };
    let Some(value) = value else {
        return SCPE_NXM;
    };

    unsafe { core::ptr::write(data, i32::from(value)) };
    sync_interrupt_bridge();
    SCPE_OK
}

/// SIMH-compatible Qbus write entry point.
///
/// This only updates KMD registers and queues work. It never accesses FatFs.
#[unsafe(no_mangle)]
pub extern "C" fn iopageW(data: i32, address: u32, access: i32) -> i32 {
    let is_dw = (crate::dvk_dw::REGISTER_BASE..crate::dvk_dw::REGISTER_BASE + crate::dvk_dw::REGISTER_WINDOW_BYTES).contains(&address);
    let now = if is_dw || address == DL11_XBUF {
        cortex_m::peripheral::DWT::cycle_count()
    } else {
        0
    };
    let handled = {
        EMBEDDED_QBUS.0.borrow_mut().write_at(address, data as u16, access, now)
    };
    if handled {
        sync_interrupt_bridge();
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
    EMBEDDED_QBUS.0.borrow_mut().reset_devices();
    sync_interrupt_bridge();
}


