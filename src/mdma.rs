//! Two-channel MDMA sequencer for DMA2D glyph rendering.
//!
//! Channel 0 writes FGMAR then OMAR using a two-block repeat transfer.
//! Channel 1 writes CR.START only after channel 0 has completed, enforced by
//! MDMA request arbitration priority. Both channels are triggered by DMA2D_TC.

use core::ptr::{copy_nonoverlapping, read_volatile, write_volatile};
use stm32h7xx_hal::pac;

const CHANNEL0: usize = 0x40;
const CHANNEL_STRIDE: usize = 0x40;
const CISR: usize = 0x00;
const CIFCR: usize = 0x04;
const CESR: usize = 0x08;
const CCR: usize = 0x0C;
const CTCR: usize = 0x10;
const CBNDTR: usize = 0x14;
const CSAR: usize = 0x18;
const CDAR: usize = 0x1C;
const CBRUR: usize = 0x20;
const CLAR: usize = 0x24;
const CTBR: usize = 0x28;
const CMAR: usize = 0x30;
const CMDR: usize = 0x34;

const GLYPHS_PER_STRIPE: usize = 160;
const NODE_COUNT: usize = GLYPHS_PER_STRIPE - 2;
const NODE_WORDS: usize = 10;

const CCR_ENABLE: u32 = 1;
const CCR_PRIORITY_VERY_HIGH: u32 = 0b11 << 6;
const CCR_PRIORITY_LOW: u32 = 0b00 << 6;
const CISR_TRANSFER_ERROR: u32 = 1 << 0;
const CISR_CHANNEL_TRANSFER_COMPLETE: u32 = 1 << 1;
const CIFCR_CLEAR_ALL: u32 = 0x1F;

const MDMA_TBR_DMA2D_TC: u32 = 0x19;

// One word per block, two repeated blocks. Source increments by one word;
// destination is fixed within each block and advances +0x30 between blocks
// (DMA2D FGMAR 0x0C -> OMAR 0x3C).
const TCR_ADDRESS_PAIR: u32 =
    (0b10 << 28) | // repeated-block transfer
    (0b10 << 8)  | // source increment size: word
    (0b10 << 6)  | // destination data size: word
    (0b10 << 4)  | // source data size: word
    0b10;          // source increment

// One fixed-source word write to DMA2D_CR for each DMA2D_TC event.
const TCR_START: u32 =
    (0b01 << 28) | // block transfer
    (0b10 << 6)  | // destination data size: word
    (0b10 << 4);    // source data size: word; source/destination fixed

const ADDRESS_PAIR_BNDTR: u32 = (1 << 20) | 4; // BRC=1 means two blocks.
const ADDRESS_PAIR_BRUR: u32 = (0x30 << 16) | 4; // DUV=0x30, SUV=4.
const START_BNDTR: u32 = 4;

#[repr(C, align(8))]
#[derive(Clone, Copy)]
struct LinkNode([u32; NODE_WORDS]);

const EMPTY_NODE: LinkNode = LinkNode([0; NODE_WORDS]);

#[repr(align(32))]
struct AddressPairs([[u32; 2]; GLYPHS_PER_STRIPE]);

#[repr(align(32))]
struct StartWords([u32; GLYPHS_PER_STRIPE]);

#[unsafe(link_section = ".axisram")]
static mut ADDRESS_PAIRS: AddressPairs = AddressPairs([[0; 2]; GLYPHS_PER_STRIPE]);

#[unsafe(link_section = ".axisram")]
static mut START_WORDS: StartWords = StartWords([0; GLYPHS_PER_STRIPE]);

#[unsafe(link_section = ".axisram")]
static mut ADDRESS_NODES: [LinkNode; NODE_COUNT] = [EMPTY_NODE; NODE_COUNT];

#[unsafe(link_section = ".axisram")]
static mut START_NODES: [LinkNode; NODE_COUNT] = [EMPTY_NODE; NODE_COUNT];

static LAST_CISR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_CESR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_CTCR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_CBNDTR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_CSAR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_CDAR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

#[inline]
fn channel_register(channel: usize, register: usize) -> usize {
    CHANNEL0 + channel * CHANNEL_STRIDE + register
}

#[inline]
fn mdma_register(offset: usize) -> *mut u32 {
    unsafe { (pac::MDMA::ptr() as *mut u8).add(offset).cast::<u32>() }
}

#[inline]
fn write_mdma(channel: usize, register: usize, value: u32) {
    unsafe { write_volatile(mdma_register(channel_register(channel, register)), value) };
}

#[inline]
fn read_mdma(channel: usize, register: usize) -> u32 {
    unsafe { read_volatile(mdma_register(channel_register(channel, register))) }
}

fn capture_transfer_registers() {
    use core::sync::atomic::Ordering;
    LAST_CTCR.store(read_mdma(0, CTCR), Ordering::Relaxed);
    LAST_CBNDTR.store(read_mdma(0, CBNDTR), Ordering::Relaxed);
    LAST_CSAR.store(read_mdma(0, CSAR), Ordering::Relaxed);
    LAST_CDAR.store(read_mdma(0, CDAR), Ordering::Relaxed);
}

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

/// Store one glyph's source, destination, and DMA2D start word in AXI SRAM.
pub fn prepare_glyph(
    index: usize,
    source: *const u8,
    destination: *mut u16,
    start_word: u32,
) -> bool {
    if index == 0 || index >= GLYPHS_PER_STRIPE || source.is_null() || destination.is_null() {
        return false;
    }

    let addresses = unsafe { core::ptr::addr_of_mut!(ADDRESS_PAIRS.0).cast::<u32>() };
    let starts = unsafe { core::ptr::addr_of_mut!(START_WORDS.0).cast::<u32>() };
    unsafe {
        write_volatile(addresses.add(index * 2), source as u32);
        write_volatile(addresses.add(index * 2 + 1), destination as u32);
        write_volatile(starts.add(index), start_word);
    }
    true
}

fn write_node(
    node: *mut LinkNode,
    transfer_config: u32,
    block_count: u32,
    source: u32,
    destination: u32,
    repeat_update: u32,
    next: u32,
    request: u32,
) {
    let words = [
        transfer_config, // CTCR
        block_count,     // CBNDTR
        source,          // CSAR
        destination,     // CDAR
        repeat_update,   // CBRUR
        next,            // CLAR
        request,         // CTBR
        0,               // Reserved
        0,               // CMAR
        0,               // CMDR
    ];
    unsafe { copy_nonoverlapping(words.as_ptr(), (*node).0.as_mut_ptr(), NODE_WORDS) };
}

/// Arm both sequencers for glyphs 1..159. Glyph zero is started by DMA2D
/// after the channels are armed; later glyphs are hardware chained.
pub fn arm_glyph_chain() -> bool {
    let rcc = unsafe { &*pac::RCC::ptr() };
    rcc.ahb3enr.modify(|_, w| w.mdmaen().set_bit());
    let _ = rcc.ahb3enr.read();

    if read_mdma(0, CCR) & CCR_ENABLE != 0 || read_mdma(1, CCR) & CCR_ENABLE != 0 {
        return false;
    }

    let addresses = unsafe { core::ptr::addr_of_mut!(ADDRESS_PAIRS.0).cast::<u32>() };
    let starts = unsafe { core::ptr::addr_of_mut!(START_WORDS.0).cast::<u32>() };
    let address_nodes = unsafe { core::ptr::addr_of_mut!(ADDRESS_NODES).cast::<LinkNode>() };
    let start_nodes = unsafe { core::ptr::addr_of_mut!(START_NODES).cast::<LinkNode>() };
    let dma2d = pac::DMA2D::ptr() as u32;

    // Initial channel registers handle glyph 1. Linked nodes handle glyphs 2..159.
    for glyph in 2..GLYPHS_PER_STRIPE {
        let node_index = glyph - 2;
        let next_address = if glyph + 1 < GLYPHS_PER_STRIPE {
            unsafe { address_nodes.add(node_index + 1) as u32 }
        } else {
            0
        };
        unsafe {
            write_node(
                address_nodes.add(node_index),
                TCR_ADDRESS_PAIR,
                ADDRESS_PAIR_BNDTR,
                addresses.add(glyph * 2) as u32,
                dma2d + 0x0C,
                ADDRESS_PAIR_BRUR,
                next_address,
                MDMA_TBR_DMA2D_TC,
            );
        }

        let next_start = if glyph + 1 < GLYPHS_PER_STRIPE {
            unsafe { start_nodes.add(node_index + 1) as u32 }
        } else {
            0
        };
        unsafe {
            write_node(
                start_nodes.add(node_index),
                TCR_START,
                START_BNDTR,
                starts.add(glyph) as u32,
                dma2d,
                0,
                next_start,
                MDMA_TBR_DMA2D_TC,
            );
        }
    }

    cortex_m::asm::dsb();
    for channel in 0..=1 {
        write_mdma(channel, CIFCR, CIFCR_CLEAR_ALL);
    }

    // Channel 0 writes FGMAR and OMAR. Its repeated-block request remains
    // active across both writes and outranks channel 1 at each arbitration.
    write_mdma(0, CTCR, TCR_ADDRESS_PAIR);
    write_mdma(0, CBNDTR, ADDRESS_PAIR_BNDTR);
    write_mdma(0, CSAR, unsafe { addresses.add(2) as u32 });
    write_mdma(0, CDAR, dma2d + 0x0C);
    write_mdma(0, CBRUR, ADDRESS_PAIR_BRUR);
    write_mdma(0, CLAR, unsafe { address_nodes as u32 });
    write_mdma(0, CTBR, MDMA_TBR_DMA2D_TC);
    write_mdma(0, CMAR, 0);
    write_mdma(0, CMDR, 0);

    // Channel 1 writes CR.START after channel 0 completes both address writes.
    write_mdma(1, CTCR, TCR_START);
    write_mdma(1, CBNDTR, START_BNDTR);
    write_mdma(1, CSAR, unsafe { starts.add(1) as u32 });
    write_mdma(1, CDAR, dma2d);
    write_mdma(1, CBRUR, 0);
    write_mdma(1, CLAR, unsafe { start_nodes as u32 });
    write_mdma(1, CTBR, MDMA_TBR_DMA2D_TC);
    write_mdma(1, CMAR, 0);
    write_mdma(1, CMDR, 0);

    cortex_m::asm::dsb();
    write_mdma(0, CCR, CCR_PRIORITY_VERY_HIGH | CCR_ENABLE);
    write_mdma(1, CCR, CCR_PRIORITY_LOW | CCR_ENABLE);
    true
}

/// Return and clear an error from either channel.
pub fn take_error() -> bool {
    let status0 = read_mdma(0, CISR);
    let status1 = read_mdma(1, CISR);
    if (status0 | status1) & CISR_TRANSFER_ERROR == 0 {
        return false;
    }

    use core::sync::atomic::Ordering;
    let channel = if status0 & CISR_TRANSFER_ERROR != 0 { 0 } else { 1 };
    LAST_CISR.store((if channel == 0 { status0 } else { status1 }) | ((channel as u32) << 16), Ordering::Relaxed);
    LAST_CESR.store(read_mdma(channel, CESR), Ordering::Relaxed);
    capture_transfer_registers();

    for index in 0..=1 {
        write_mdma(index, CIFCR, CIFCR_CLEAR_ALL);
        write_mdma(index, CCR, read_mdma(index, CCR) & !CCR_ENABLE);
    }
    true
}

/// Return true only after both linked lists have launched their final glyph.
pub fn take_complete() -> bool {
    let status0 = read_mdma(0, CISR);
    let status1 = read_mdma(1, CISR);
    if status0 & CISR_CHANNEL_TRANSFER_COMPLETE == 0
        || status1 & CISR_CHANNEL_TRANSFER_COMPLETE == 0
    {
        return false;
    }

    use core::sync::atomic::Ordering;
    LAST_CISR.store(status0 | (status1 << 8), Ordering::Relaxed);
    LAST_CESR.store(read_mdma(0, CESR) | (read_mdma(1, CESR) << 16), Ordering::Relaxed);
    capture_transfer_registers();
    write_mdma(0, CIFCR, CISR_CHANNEL_TRANSFER_COMPLETE);
    write_mdma(1, CIFCR, CISR_CHANNEL_TRANSFER_COMPLETE);
    true
}

/// Current glyph index from channel 0's source address.
pub fn current_glyph_index() -> u32 {
    let addresses = unsafe { core::ptr::addr_of!(ADDRESS_PAIRS.0).cast::<u32>() as u32 };
    read_mdma(0, CSAR).wrapping_sub(addresses) / 8
}

/// Abort both waiting or failed linked-list channels.
pub fn abort() {
    for channel in 0..=1 {
        let control = read_mdma(channel, CCR);
        if control & CCR_ENABLE != 0 {
            write_mdma(channel, CCR, control & !CCR_ENABLE);
        }
    }
    for channel in 0..=1 {
        while read_mdma(channel, CCR) & CCR_ENABLE != 0 {
            core::hint::spin_loop();
        }
        write_mdma(channel, CIFCR, CIFCR_CLEAR_ALL);
    }
}

/// True while either channel is waiting for or executing a glyph update.
pub fn is_enabled() -> bool {
    read_mdma(0, CCR) & CCR_ENABLE != 0 || read_mdma(1, CCR) & CCR_ENABLE != 0
}
