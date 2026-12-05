//! Three-channel MDMA sequencer for DMA2D glyph rendering.
//!
//! Channel 0 writes FGCOLR then BGCOLR, channel 1 writes FGMAR then OMAR,
//! and channel 2 writes CR.START. Priority arbitration orders the operations.
//! All channels are triggered by DMA2D_TC.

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
const CCR_PRIORITY_HIGH: u32 = 0b10 << 6;
const CCR_PRIORITY_LOW: u32 = 0b00 << 6;
const CISR_TRANSFER_ERROR: u32 = 1 << 0;
const CISR_CHANNEL_TRANSFER_COMPLETE: u32 = 1 << 1;
const CIFCR_CLEAR_ALL: u32 = 0x1F;

const MDMA_TBR_DMA2D_TC: u32 = 0x19;

// Two repeated word writes: FGCOLR (0x20) then BGCOLR (0x28).
const TCR_COLOR_PAIR: u32 =
    (0b10 << 28) | (0b10 << 8) | (0b10 << 6) | (0b10 << 4) | 0b10;

// Two repeated word writes: FGMAR (0x0C) then OMAR (0x3C).
const TCR_ADDRESS_PAIR: u32 =
    (0b10 << 28) | (0b10 << 8) | (0b10 << 6) | (0b10 << 4) | 0b10;

// One fixed-source word write to DMA2D_CR for each DMA2D_TC event.
const TCR_START: u32 =
    (0b01 << 28) | // block transfer
    (0b10 << 6)  | // destination data size: word
    (0b10 << 4);    // source data size: word; source/destination fixed

const PAIR_BNDTR: u32 = (1 << 20) | 4; // BRC=1 means two blocks.
const COLOR_PAIR_BRUR: u32 = (0x08 << 16) | 4; // DUV=8, SUV=4.
const ADDRESS_PAIR_BRUR: u32 = (0x30 << 16) | 4; // DUV=0x30, SUV=4.
const START_BNDTR: u32 = 4;

#[repr(C, align(8))]
#[derive(Clone, Copy)]
struct LinkNode([u32; NODE_WORDS]);

const EMPTY_NODE: LinkNode = LinkNode([0; NODE_WORDS]);

#[repr(align(32))]
struct ColorPairs([[u32; 2]; GLYPHS_PER_STRIPE]);

#[repr(align(32))]
struct AddressPairs([[u32; 2]; GLYPHS_PER_STRIPE]);

#[repr(align(32))]
struct StartWords([u32; GLYPHS_PER_STRIPE]);

#[unsafe(link_section = ".axisram")]
static mut COLOR_PAIRS: ColorPairs = ColorPairs([[0; 2]; GLYPHS_PER_STRIPE]);

#[unsafe(link_section = ".axisram")]
static mut ADDRESS_PAIRS: AddressPairs = AddressPairs([[0; 2]; GLYPHS_PER_STRIPE]);

#[unsafe(link_section = ".axisram")]
static mut START_WORDS: StartWords = StartWords([0; GLYPHS_PER_STRIPE]);

#[unsafe(link_section = ".axisram")]
static mut COLOR_NODES: [LinkNode; NODE_COUNT] = [EMPTY_NODE; NODE_COUNT];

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
    LAST_CTCR.store(read_mdma(1, CTCR), Ordering::Relaxed);
    LAST_CBNDTR.store(read_mdma(1, CBNDTR), Ordering::Relaxed);
    LAST_CSAR.store(read_mdma(1, CSAR), Ordering::Relaxed);
    LAST_CDAR.store(read_mdma(1, CDAR), Ordering::Relaxed);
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

/// Store one glyph's colors, source/destination addresses, and start word in AXI SRAM.
pub fn prepare_glyph(
    index: usize,
    source: *const u8,
    destination: *mut u16,
    foreground: u16,
    background: u16,
    start_word: u32,
) -> bool {
    if index == 0 || index >= GLYPHS_PER_STRIPE || source.is_null() || destination.is_null() {
        return false;
    }

    let colors = unsafe { core::ptr::addr_of_mut!(COLOR_PAIRS.0).cast::<u32>() };
    let addresses = unsafe { core::ptr::addr_of_mut!(ADDRESS_PAIRS.0).cast::<u32>() };
    let starts = unsafe { core::ptr::addr_of_mut!(START_WORDS.0).cast::<u32>() };
    let to_rgb888 = |color: u16| -> u32 {
        let r5 = ((color >> 11) & 0x1F) as u32;
        let g6 = ((color >> 5) & 0x3F) as u32;
        let b5 = (color & 0x1F) as u32;
        let r = (r5 << 3) | (r5 >> 2);
        let g = (g6 << 2) | (g6 >> 4);
        let b = (b5 << 3) | (b5 >> 2);
        (r << 16) | (g << 8) | b
    };
    unsafe {
        write_volatile(colors.add(index * 2), to_rgb888(foreground));
        write_volatile(colors.add(index * 2 + 1), to_rgb888(background));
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

/// Arm all three sequencers for glyphs 1..159. Glyph zero is started by DMA2D
/// after the channels are armed; later glyphs are hardware chained.
pub fn arm_glyph_chain() -> bool {
    let rcc = unsafe { &*pac::RCC::ptr() };
    rcc.ahb3enr.modify(|_, w| w.mdmaen().set_bit());
    let _ = rcc.ahb3enr.read();

    if (0..=2).any(|channel| read_mdma(channel, CCR) & CCR_ENABLE != 0) {
        return false;
    }

    let colors = unsafe { core::ptr::addr_of_mut!(COLOR_PAIRS.0).cast::<u32>() };
    let addresses = unsafe { core::ptr::addr_of_mut!(ADDRESS_PAIRS.0).cast::<u32>() };
    let starts = unsafe { core::ptr::addr_of_mut!(START_WORDS.0).cast::<u32>() };
    let color_nodes = unsafe { core::ptr::addr_of_mut!(COLOR_NODES).cast::<LinkNode>() };
    let address_nodes = unsafe { core::ptr::addr_of_mut!(ADDRESS_NODES).cast::<LinkNode>() };
    let start_nodes = unsafe { core::ptr::addr_of_mut!(START_NODES).cast::<LinkNode>() };
    let dma2d = pac::DMA2D::ptr() as u32;

    // Initial channel registers handle glyph 1. Linked nodes handle glyphs 2..159.
    for glyph in 2..GLYPHS_PER_STRIPE {
        let node_index = glyph - 2;
        let next_color = if glyph + 1 < GLYPHS_PER_STRIPE {
            unsafe { color_nodes.add(node_index + 1) as u32 }
        } else { 0 };
        unsafe {
            write_node(
                color_nodes.add(node_index), TCR_COLOR_PAIR, PAIR_BNDTR,
                colors.add(glyph * 2) as u32, dma2d + 0x20,
                COLOR_PAIR_BRUR, next_color, MDMA_TBR_DMA2D_TC,
            );
        }

        let next_address = if glyph + 1 < GLYPHS_PER_STRIPE {
            unsafe { address_nodes.add(node_index + 1) as u32 }
        } else { 0 };
        unsafe {
            write_node(
                address_nodes.add(node_index), TCR_ADDRESS_PAIR, PAIR_BNDTR,
                addresses.add(glyph * 2) as u32, dma2d + 0x0C,
                ADDRESS_PAIR_BRUR, next_address, MDMA_TBR_DMA2D_TC,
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
    for channel in 0..=2 {
        write_mdma(channel, CIFCR, CIFCR_CLEAR_ALL);
    }

    // Channel 0 writes FGCOLR and BGCOLR first.
    write_mdma(0, CTCR, TCR_COLOR_PAIR);
    write_mdma(0, CBNDTR, PAIR_BNDTR);
    write_mdma(0, CSAR, unsafe { colors.add(2) as u32 });
    write_mdma(0, CDAR, dma2d + 0x20);
    write_mdma(0, CBRUR, COLOR_PAIR_BRUR);
    write_mdma(0, CLAR, unsafe { color_nodes as u32 });
    write_mdma(0, CTBR, MDMA_TBR_DMA2D_TC);
    write_mdma(0, CMAR, 0);
    write_mdma(0, CMDR, 0);

    // Channel 1 writes FGMAR and OMAR after the color pair.
    write_mdma(1, CTCR, TCR_ADDRESS_PAIR);
    write_mdma(1, CBNDTR, PAIR_BNDTR);
    write_mdma(1, CSAR, unsafe { addresses.add(2) as u32 });
    write_mdma(1, CDAR, dma2d + 0x0C);
    write_mdma(1, CBRUR, ADDRESS_PAIR_BRUR);
    write_mdma(1, CLAR, unsafe { address_nodes as u32 });
    write_mdma(1, CTBR, MDMA_TBR_DMA2D_TC);
    write_mdma(1, CMAR, 0);
    write_mdma(1, CMDR, 0);

    // Channel 2 writes CR.START after the colors and addresses are ready.
    write_mdma(2, CTCR, TCR_START);
    write_mdma(2, CBNDTR, START_BNDTR);
    write_mdma(2, CSAR, unsafe { starts.add(1) as u32 });
    write_mdma(2, CDAR, dma2d);
    write_mdma(2, CBRUR, 0);
    write_mdma(2, CLAR, unsafe { start_nodes as u32 });
    write_mdma(2, CTBR, MDMA_TBR_DMA2D_TC);
    write_mdma(2, CMAR, 0);
    write_mdma(2, CMDR, 0);

    cortex_m::asm::dsb();
    write_mdma(0, CCR, CCR_PRIORITY_VERY_HIGH | CCR_ENABLE);
    write_mdma(1, CCR, CCR_PRIORITY_HIGH | CCR_ENABLE);
    write_mdma(2, CCR, CCR_PRIORITY_LOW | CCR_ENABLE);
    true
}

/// Return and clear an error from either channel.
pub fn take_error() -> bool {
    let statuses = [read_mdma(0, CISR), read_mdma(1, CISR), read_mdma(2, CISR)];
    if statuses.iter().all(|status| status & CISR_TRANSFER_ERROR == 0) {
        return false;
    }

    use core::sync::atomic::Ordering;
    let channel = statuses.iter().position(|status| status & CISR_TRANSFER_ERROR != 0).unwrap_or(0);
    LAST_CISR.store(statuses[channel] | ((channel as u32) << 16), Ordering::Relaxed);
    LAST_CESR.store(read_mdma(channel, CESR), Ordering::Relaxed);
    capture_transfer_registers();

    for index in 0..=2 {
        write_mdma(index, CIFCR, CIFCR_CLEAR_ALL);
        write_mdma(index, CCR, read_mdma(index, CCR) & !CCR_ENABLE);
    }
    true
}

/// Return true only after all three linked lists have launched their final glyph.
pub fn take_complete() -> bool {
    let status0 = read_mdma(0, CISR);
    let status1 = read_mdma(1, CISR);
    let status2 = read_mdma(2, CISR);
    if status0 & CISR_CHANNEL_TRANSFER_COMPLETE == 0
        || status1 & CISR_CHANNEL_TRANSFER_COMPLETE == 0
        || status2 & CISR_CHANNEL_TRANSFER_COMPLETE == 0
    { return false; }

    use core::sync::atomic::Ordering;
    LAST_CISR.store(status0 | (status1 << 8) | (status2 << 16), Ordering::Relaxed);
    LAST_CESR.store(read_mdma(0, CESR) | (read_mdma(1, CESR) << 16), Ordering::Relaxed);
    capture_transfer_registers();
    for channel in 0..=2 {
        write_mdma(channel, CIFCR, CISR_CHANNEL_TRANSFER_COMPLETE);
    }
    true
}

/// Current glyph index from the address sequencer's source address.
pub fn current_glyph_index() -> u32 {
    let addresses = unsafe { core::ptr::addr_of!(ADDRESS_PAIRS.0).cast::<u32>() as u32 };
    read_mdma(1, CSAR).wrapping_sub(addresses) / 8
}

/// Abort all waiting or failed linked-list channels.
pub fn abort() {
    for channel in 0..=2 {
        let control = read_mdma(channel, CCR);
        if control & CCR_ENABLE != 0 {
            write_mdma(channel, CCR, control & !CCR_ENABLE);
        }
    }
    for channel in 0..=2 {
        while read_mdma(channel, CCR) & CCR_ENABLE != 0 {
            core::hint::spin_loop();
        }
        write_mdma(channel, CIFCR, CIFCR_CLEAR_ALL);
    }
}

/// True while any sequencer channel is waiting for or executing a glyph update.
pub fn is_enabled() -> bool {
    (0..=2).any(|channel| read_mdma(channel, CCR) & CCR_ENABLE != 0)
}
