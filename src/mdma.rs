//! MDMA linked-list engine for launching every DMA2D glyph in a stripe.
//!
//! The first glyph is launched by an MDMA software request. Every subsequent
//! glyph is launched by a DMA2D transfer-complete hardware request. The CPU
//! prepares the command list and schedules stripes; it never launches glyphs.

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

const GLYPHS_PER_STRIPE: usize = 160;
const COMMAND_WORDS: usize = 18;
const COMMAND_BYTES: usize = COMMAND_WORDS * 4;
const NODE_WORDS: usize = 10;

const CCR_ENABLE: u32 = 1;
const CCR_SWRQ: u32 = 1 << 16;
const CISR_TRANSFER_ERROR: u32 = 1 << 0;
const CISR_CHANNEL_TRANSFER_COMPLETE: u32 = 1 << 1;
const CIFCR_CLEAR_ALL: u32 = 0x1F;

// Each DMA2D_TC request transfers one 72-byte command block. Read the
// command list as 64-bit AXI words and unpack to 32-bit DMA2D register writes.
// One 72-byte buffer transfer permits an eight-beat (64-byte) source burst.
const MDMA_TCR_HARDWARE: u32 =
    (0b01 << 28)
    | (1 << 25) // PKE: unpack 64-bit source words into 32-bit DMA2D register writes
    | (71 << 18) // TLEN: 72-byte buffer transfer (nine 64-bit source words)
    | (3 << 12) // SBURST: 8-beat source bursts (64 bytes)
    | (0b10 << 10) // DINCOS: 32-bit destination register stride
    | (0b11 << 8) // SINCOS: 64-bit source stride
    | (0b10 << 6) // DSIZE: 32-bit DMA2D register writes
    | (0b11 << 4) // SSIZE: 64-bit AXI-SRAM reads
    | (0b11 << 2) // DINC: decrement through DMA2D registers
    | 0b10; // SINC: increment through command words

// The first node is software-triggered; after it completes, the linked-list
// node switches the channel to DMA2D_TC hardware requests.
const MDMA_TCR_SOFTWARE: u32 = MDMA_TCR_HARDWARE | (1 << 30);
const MDMA_TBR_DMA2D_TC: u32 = 0x19;
const MDMA_CCR: u32 = (0b10 << 6) | CCR_ENABLE;

#[repr(align(32))]
struct CommandBuffer([[u32; COMMAND_WORDS]; GLYPHS_PER_STRIPE]);

#[repr(C, align(8))]
#[derive(Clone, Copy)]
struct LinkNode([u32; NODE_WORDS]);

const EMPTY_NODE: LinkNode = LinkNode([0; NODE_WORDS]);

#[unsafe(link_section = ".axisram")]
static mut COMMANDS: CommandBuffer = CommandBuffer([[0; COMMAND_WORDS]; GLYPHS_PER_STRIPE]);

#[unsafe(link_section = ".axisram")]
static mut NODES: [LinkNode; GLYPHS_PER_STRIPE - 1] =
    [EMPTY_NODE; GLYPHS_PER_STRIPE - 1];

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

/// Store one glyph's DMA2D register image in the AXI-SRAM command list.
pub fn prepare_command(index: usize, command: &[u32; COMMAND_WORDS]) -> bool {
    if index >= GLYPHS_PER_STRIPE {
        return false;
    }
    let commands = unsafe { core::ptr::addr_of_mut!(COMMANDS.0).cast::<u32>() };
    unsafe {
        copy_nonoverlapping(
            command.as_ptr(),
            commands.add(index * COMMAND_WORDS),
            COMMAND_WORDS,
        );
    }
    true
}

/// Arm a 160-glyph MDMA linked list. Glyph zero starts by software request;
/// each following glyph is launched by the preceding DMA2D transfer-complete request.
pub fn arm_glyph_chain() -> bool {
    let rcc = unsafe { &*pac::RCC::ptr() };
    rcc.ahb3enr.modify(|_, w| w.mdmaen().set_bit());
    let _ = rcc.ahb3enr.read();

    if read_mdma(CCR) & CCR_ENABLE != 0 {
        return false;
    }

    let commands = unsafe { core::ptr::addr_of_mut!(COMMANDS.0).cast::<u32>() };
    let nodes = unsafe { core::ptr::addr_of_mut!(NODES).cast::<LinkNode>() };

    // Each node loads the next command and switches MDMA to DMA2D_TC requests.
    for glyph in 1..GLYPHS_PER_STRIPE {
        let node = unsafe { nodes.add(glyph - 1) };
        let next = if glyph + 1 < GLYPHS_PER_STRIPE {
            unsafe { nodes.add(glyph) as u32 }
        } else {
            0
        };
        let command = unsafe { commands.add(glyph * COMMAND_WORDS) };
        let words = [
            MDMA_TCR_HARDWARE,                 // CTCR
            COMMAND_BYTES as u32,              // CBNDTR
            command as u32,                    // CSAR
            (pac::DMA2D::ptr() as u32) + 0x44, // CDAR: NLR down to CR
            0,                                 // CBRUR
            next,                              // CLAR
            0x19,                              // CTBR: DMA2D transfer-complete request
            0,                                 // Reserved
            0,                                 // CMAR
            0,                                 // CMDR
        ];
        unsafe { copy_nonoverlapping(words.as_ptr(), (*node).0.as_mut_ptr(), NODE_WORDS) };
    }

    cortex_m::asm::dsb();

    write_mdma(CIFCR, CIFCR_CLEAR_ALL);
    write_mdma(CTCR, MDMA_TCR_SOFTWARE);
    write_mdma(CBNDTR, COMMAND_BYTES as u32);
    write_mdma(CSAR, commands as u32);
    write_mdma(CDAR, (pac::DMA2D::ptr() as u32) + 0x44);
    write_mdma(CBRUR, 0);
    write_mdma(CLAR, nodes as u32);
    write_mdma(CTBR, 0);
    write_mdma(CMAR, 0);
    write_mdma(CMDR, 0);
    cortex_m::asm::dsb();

    write_mdma(CCR, MDMA_CCR);
    write_mdma(CCR, MDMA_CCR | CCR_SWRQ);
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

/// Return true when the single MDMA command completed.
pub fn take_complete() -> bool {
    let status = read_mdma(CISR);
    if status & CISR_CHANNEL_TRANSFER_COMPLETE == 0 {
        return false;
    }

    LAST_CISR.store(status, core::sync::atomic::Ordering::Relaxed);
    LAST_CESR.store(read_mdma(CESR), core::sync::atomic::Ordering::Relaxed);
    capture_transfer_registers();
    write_mdma(CIFCR, CISR_CHANNEL_TRANSFER_COMPLETE);
    write_mdma(CCR, read_mdma(CCR) & !CCR_ENABLE);
    true
}

/// Current glyph command index, derived from the MDMA source address.
pub fn current_glyph_index() -> u32 {
    let commands = unsafe { core::ptr::addr_of!(COMMANDS.0).cast::<u32>() as u32 };
    let source = read_mdma(CSAR);
    source.wrapping_sub(commands) / COMMAND_BYTES as u32
}

/// Abort a waiting or failed linked-list transfer.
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

/// True while MDMA is waiting for or executing a glyph command.
pub fn is_enabled() -> bool {
    read_mdma(CCR) & CCR_ENABLE != 0
}
