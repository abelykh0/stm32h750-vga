//! MDMA-triggered DMA2D glyph handoff experiment.
//!
//! A single MDMA block writes the DMA2D register image in descending address
//! order. CR is therefore written last and starts the next glyph only after
//! all of its addresses and format registers have been loaded.

use core::ptr::{copy_nonoverlapping, read_volatile, write_volatile};
use stm32h7xx_hal::pac;

const CHANNEL0: usize = 0x40;
const CISR: usize = CHANNEL0 + 0x00;
const CIFCR: usize = CHANNEL0 + 0x04;
const CESR: usize = CHANNEL0 + 0x08;
const CCR: usize = CHANNEL0 + 0x0C;
const CTCR: usize = CHANNEL0 + 0x10;
const CBNDTR: usize = CHANNEL0 + 0x14;
const CSAR: usize = CHANNEL0 + 0x18;
const CDAR: usize = CHANNEL0 + 0x1C;
const CBRUR: usize = CHANNEL0 + 0x20;
const CLAR: usize = CHANNEL0 + 0x24;
const CTBR: usize = CHANNEL0 + 0x28;
const CMAR: usize = CHANNEL0 + 0x30;
const CMDR: usize = CHANNEL0 + 0x34;

const CCR_ENABLE: u32 = 1;
const CISR_TRANSFER_ERROR: u32 = 1 << 0;
const CISR_BLOCK_TRANSFER_COMPLETE: u32 = 1 << 3;
const CIFCR_CLEAR_ALL: u32 = 0x1F;

static LAST_CISR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_CESR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_CTCR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_CBNDTR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_CSAR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_CDAR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

pub fn last_error_registers() -> (u32, u32) {
    use core::sync::atomic::Ordering;
    (LAST_CISR.load(Ordering::Relaxed), LAST_CESR.load(Ordering::Relaxed))
}

pub fn last_transfer_registers() -> (u32, u32, u32, u32) {
    use core::sync::atomic::Ordering;
    (
        LAST_CTCR.load(Ordering::Relaxed),
        LAST_CBNDTR.load(Ordering::Relaxed),
        LAST_CSAR.load(Ordering::Relaxed),
        LAST_CDAR.load(Ordering::Relaxed),
    )
}

fn capture_transfer_registers() {
    use core::sync::atomic::Ordering;
    LAST_CTCR.store(read_mdma(CTCR), Ordering::Relaxed);
    LAST_CBNDTR.store(read_mdma(CBNDTR), Ordering::Relaxed);
    LAST_CSAR.store(read_mdma(CSAR), Ordering::Relaxed);
    LAST_CDAR.store(read_mdma(CDAR), Ordering::Relaxed);
}

// One 72-byte block: 18 32-bit DMA2D registers, written NLR -> CR.
// One DMA2D_TC request triggers one complete block.
const MDMA_TCR: u32 =
    (0b01 << 28) // TRGM: one block per request
    | (3 << 18) // TLEN: 4-byte buffer transfer
    | (0b10 << 10) // DINCOS: 32-bit destination decrement
    | (0b10 << 8) // SINCOS: 32-bit source increment
    | (0b10 << 6) // DSIZE: 32-bit
    | (0b10 << 4) // SSIZE: 32-bit
    | (0b10 << 2) // DINC: decrement (DINC=10; DINCOS=10 selects word stride)
    | 0b10; // SINC: increment

// MDMA uses its AXI master port for peripheral-register accesses and
// ordinary SRAM. The AHB master port is only for Cortex-M7 TCM accesses.
// TSEL=0x19 is the DMA2D transfer-complete request; DBUS and SBUS stay 0.
const MDMA_TBR: u32 = 0x19;
const MDMA_CCR: u32 = (0b10 << 6) | CCR_ENABLE; // high priority, enabled

#[repr(align(32))]
struct CommandBuffer([u32; 18]);

#[unsafe(link_section = ".axisram")]
static mut COMMAND: CommandBuffer = CommandBuffer([0; 18]);

#[inline]
fn mdma_register(offset: usize) -> *mut u32 {
    unsafe { (pac::MDMA::ptr() as *mut u8).add(offset).cast::<u32>() }
}

#[inline]
fn write_mdma(offset: usize, value: u32) {
    unsafe { write_volatile(mdma_register(offset), value) };
}

#[inline]
fn read_mdma(offset: usize) -> u32 {
    unsafe { read_volatile(mdma_register(offset)) }
}

/// Arm MDMA to launch one glyph on the next DMA2D transfer-complete event.
///
/// The command must contain 18 words ordered from DMA2D NLR (offset 0x44)
/// down to CR (offset 0x00). The final CR write starts DMA2D.
pub fn arm_dma2d_glyph(command: &[u32; 18]) -> bool {
    let rcc = unsafe { &*pac::RCC::ptr() };
    rcc.ahb3enr.modify(|_, w| w.mdmaen().set_bit());
    let _ = rcc.ahb3enr.read();

    if read_mdma(CCR) & CCR_ENABLE != 0 {
        return false;
    }

    let command_ptr = unsafe { core::ptr::addr_of_mut!(COMMAND.0).cast::<u32>() };
    unsafe { copy_nonoverlapping(command.as_ptr(), command_ptr, 18) };
    cortex_m::asm::dsb();

    write_mdma(CIFCR, CIFCR_CLEAR_ALL);
    write_mdma(CTCR, MDMA_TCR);
    write_mdma(CBNDTR, 18 * 4);
    write_mdma(CSAR, command_ptr as u32);
    write_mdma(
        CDAR,
        (pac::DMA2D::ptr() as u32).wrapping_add(0x44),
    );
    write_mdma(CBRUR, 0);
    write_mdma(CLAR, 0);
    write_mdma(CTBR, MDMA_TBR);
    write_mdma(CMAR, 0);
    write_mdma(CMDR, 0);
    cortex_m::asm::dsb();
    write_mdma(CCR, MDMA_CCR);
    true
}

/// Return and clear an MDMA channel-0 transfer error, if one occurred.
pub fn take_error() -> bool {
    let status = read_mdma(CISR);
    if status & CISR_TRANSFER_ERROR == 0 {
        return false;
    }

    LAST_CISR.store(status, core::sync::atomic::Ordering::Relaxed);
    LAST_CESR.store(read_mdma(CESR), core::sync::atomic::Ordering::Relaxed);
    capture_transfer_registers();
    write_mdma(CIFCR, CISR_TRANSFER_ERROR);
    write_mdma(CCR, read_mdma(CCR) & !CCR_ENABLE);
    true
}

/// Return true only when MDMA reports completion of the entire block.
/// TCIF (bit 4) only reports an individual buffer transfer; BTIF (bit 3)
/// is the event required before DMA2D may be handed back to the CPU.
pub fn take_complete() -> bool {
    let status = read_mdma(CISR);
    if status & CISR_BLOCK_TRANSFER_COMPLETE == 0 {
        return false;
    }

    LAST_CISR.store(status, core::sync::atomic::Ordering::Relaxed);
    LAST_CESR.store(read_mdma(CESR), core::sync::atomic::Ordering::Relaxed);
    capture_transfer_registers();
    write_mdma(CIFCR, CISR_BLOCK_TRANSFER_COMPLETE);
    true
}

/// Abort a waiting or failed one-block handoff.
pub fn abort() {
    let control = read_mdma(CCR);
    if control & CCR_ENABLE != 0 {
        write_mdma(CCR, control & !CCR_ENABLE);
        while read_mdma(CCR) & CCR_ENABLE != 0 {
            core::hint::spin_loop();
        }
    }
    write_mdma(CIFCR, CIFCR_CLEAR_ALL);
}


/// True while MDMA is waiting for or executing the DMA2D request.
pub fn is_enabled() -> bool {
    read_mdma(CCR) & CCR_ENABLE != 0
}
