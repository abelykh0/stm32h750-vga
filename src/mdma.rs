//! MDMA linked-list engine for launching every DMA2D glyph in a stripe.
//!
//! The first glyph is launched by an MDMA software request. Every subsequent
//! glyph is launched by a DMA2D transfer-complete hardware request. The CPU
//! prepares the command list and schedules stripes; it never launches glyphs.

use core::ptr::copy_nonoverlapping;
use stm32h7xx_hal::pac;

const GLYPHS_PER_STRIPE: usize = 160;
const COMMAND_WORDS: usize = 18;
const COMMAND_BYTES: usize = COMMAND_WORDS * 4;
const NODE_WORDS: usize = 10;

const MDMA_TCR_HARDWARE: u32 =
    (0b01 << 28)
    | (1 << 25) // PKE: unpack 64-bit source words into 32-bit DMA2D register writes
    | (55 << 18) // TLEN: 56-byte buffer transfers (seven 64-bit source words)
    | (2 << 12) // SBURST: 4-beat source bursts (32 bytes)
    | (0b10 << 10) // DINCOS: 32-bit destination register stride
    | (0b11 << 8) // SINCOS: 64-bit source stride
    | (0b10 << 6) // DSIZE: 32-bit DMA2D register writes
    | (0b11 << 4) // SSIZE: 64-bit AXI-SRAM reads
    | (0b11 << 2) // DINC: decrement through DMA2D registers
    | 0b10; // SINC: increment through command words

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

/// Return the channel-0 register cluster through the PAC.
///
/// The raw pointer dereference is confined here; all register accesses use
/// the PAC's typed register accessors.
#[inline]
fn channel() -> &'static pac::mdma::CH {
    unsafe { &(*pac::MDMA::ptr()).ch0 }
}

/// Write the MDMA transfer configuration using named PAC fields.
///
/// The field encodings are intentionally explicit: this is a custom DMA2D
/// register-stream transfer, not a conventional memory copy.
#[inline]
fn write_transfer_configuration() {
    channel().tcr.write(|w| unsafe {
        w.trgm()
            .bits(0b01)
            .pke()
            .set_bit()
            .tlen()
            .bits(55)
            .sburst()
            .bits(2)
            .dincos()
            .bits(0b10)
            .sincos()
            .bits(0b11)
            .dsize()
            .bits(0b10)
            .ssize()
            .bits(0b11)
            .dinc()
            .bits(0b11)
            .sinc()
            .bits(0b10)
            .swrm()
            .set_bit()
    });
}

/// Values needed to patch one glyph's preinitialized DMA2D command.
pub(crate) struct GlyphCommand {
    pub(crate) source: *const u8,
    pub(crate) destination: *mut u16,
    pub(crate) foreground_rgb888: u32,
    pub(crate) background_rgb888: u32,
}

/// Prepare all glyph commands while the MDMA channel is idle.
///
/// The command buffer is never exposed to callers. Checking the channel once
/// before the batch avoids per-glyph register reads while preventing updates
/// to a command list that MDMA is currently consuming.
pub(crate) fn prepare_glyphs<F>(mut glyph: F) -> Option<(u32, u32)>
where
    F: FnMut(usize) -> GlyphCommand,
{
    if channel().cr.read().en().bit_is_set() {
        return None;
    }

    let mut calculation_cycles = 0u32;
    let mut write_cycles = 0u32;
    let commands = unsafe { core::ptr::addr_of_mut!(COMMANDS.0).cast::<u32>() };
    for index in 0..GLYPHS_PER_STRIPE {
        let calculation_start = cortex_m::peripheral::DWT::cycle_count();
        let values = glyph(index);
        calculation_cycles = calculation_cycles.wrapping_add(
            cortex_m::peripheral::DWT::cycle_count().wrapping_sub(calculation_start),
        );

        let command = commands.wrapping_add(index * COMMAND_WORDS);
        let write_start = cortex_m::peripheral::DWT::cycle_count();
        unsafe {
            command.add(2).write(values.destination as u32); // OMAR
            command.add(7).write(values.background_rgb888); // BGCOLR
            command.add(9).write(values.foreground_rgb888); // FGCOLR
            command.add(14).write(values.source as u32); // FGMAR
        }
        write_cycles = write_cycles.wrapping_add(
            cortex_m::peripheral::DWT::cycle_count().wrapping_sub(write_start),
        );
    }
    Some((calculation_cycles, write_cycles))
}

/// Build the fixed MDMA linked-list nodes once during startup.
///
/// Node addresses and transfer settings do not change between stripes; only
/// the per-glyph DMA2D command images are refreshed by the renderer.
pub(crate) fn init() {
    let commands = unsafe { core::ptr::addr_of_mut!(COMMANDS.0).cast::<u32>() };
    let nodes = core::ptr::addr_of_mut!(NODES).cast::<LinkNode>();

    // Initialize the invariant part of every DMA2D command exactly once.
    // Glyph 159 alone enables the transfer-complete interrupt.
    for glyph in 0..GLYPHS_PER_STRIPE {
        let template = crate::dma2d::async_a4_glyph_command_template(
            glyph + 1 == GLYPHS_PER_STRIPE,
        );
        let command = commands.wrapping_add(glyph * COMMAND_WORDS);
        unsafe { copy_nonoverlapping(template.as_ptr(), command, COMMAND_WORDS) };
    }

    // Each node loads the next command and switches MDMA to DMA2D_TC requests.
    for glyph in 1..GLYPHS_PER_STRIPE {
        let node = nodes.wrapping_add(glyph - 1);
        let next = if glyph + 1 < GLYPHS_PER_STRIPE {
            nodes.wrapping_add(glyph) as u32
        } else {
            0
        };
        let command = commands.wrapping_add(glyph * COMMAND_WORDS);
        let words = [
            MDMA_TCR_HARDWARE,                // CTCR
            COMMAND_BYTES as u32,             // CBNDTR
            command as u32,                   // CSAR
            (pac::DMA2D::ptr() as u32) + 0x44, // CDAR: NLR down to CR
            0,                                // CBRUR
            next,                             // CLAR
            0x19,                             // CTBR: DMA2D transfer-complete request
            0,                                // Reserved
            0,                                // CMAR
            0,                                // CMDR
        ];
        unsafe { copy_nonoverlapping(words.as_ptr(), (*node).0.as_mut_ptr(), NODE_WORDS) };
    }

    // Ensure the linked-list contents reach AXI SRAM before the first transfer.
    cortex_m::asm::dsb();
}

/// Arm a 160-glyph MDMA linked list. Glyph zero starts by software request;
/// each following glyph is launched by the preceding DMA2D transfer-complete request.
pub(crate) fn arm_glyph_chain() -> bool {
    let rcc = unsafe { &*pac::RCC::ptr() };
    rcc.ahb3enr.modify(|_, w| w.mdmaen().set_bit());
    let _ = rcc.ahb3enr.read();

    let channel = channel();
    if channel.cr.read().en().bit_is_set() {
        return false;
    }

    let commands = unsafe { core::ptr::addr_of_mut!(COMMANDS.0).cast::<u32>() };
    let nodes = core::ptr::addr_of_mut!(NODES).cast::<LinkNode>();

    cortex_m::asm::dsb();

    channel.ifcr.write(|w| {
        w.cteif()
            .set_bit()
            .cctcif()
            .set_bit()
            .cbrtif()
            .set_bit()
            .cbtif()
            .set_bit()
            .cltcif()
            .set_bit()
    });
    write_transfer_configuration();
    channel
        .bndtr
        .write(|w| unsafe { w.bndt().bits(COMMAND_BYTES as u32) });
    channel
        .sar
        .write(|w| unsafe { w.sar().bits(commands as u32) });
    channel
        .dar
        .write(|w| unsafe { w.dar().bits((pac::DMA2D::ptr() as u32) + 0x44) });
    channel.brur.write(|w| w);
    channel
        .lar
        .write(|w| unsafe { w.lar().bits(nodes as u32) });
    channel.tbr.write(|w| w);
    channel.mar.write(|w| w);
    channel.mdr.write(|w| w);
    cortex_m::asm::dsb();

    channel.cr.write(|w| unsafe { w.pl().bits(0b10).en().set_bit() });
    channel.cr.modify(|_, w| w.swrq().set_bit());
    true
}

/// Return and clear an MDMA channel-0 transfer error, if one occurred.
pub(crate) fn take_error() -> bool {
    let channel = channel();
    if !channel.isr.read().teif().bit_is_set() {
        return false;
    }

    channel.ifcr.write(|w| w.cteif().set_bit());
    channel.cr.modify(|_, w| w.en().clear_bit());
    true
}

/// Return true when the single MDMA command completed.
pub(crate) fn take_complete() -> bool {
    let channel = channel();
    if !channel.isr.read().ctcif().bit_is_set() {
        return false;
    }

    channel.ifcr.write(|w| w.cctcif().set_bit());
    channel.cr.modify(|_, w| w.en().clear_bit());
    true
}

/// Abort a waiting or failed linked-list transfer.
pub(crate) fn abort() {
    let channel = channel();
    if channel.cr.read().en().bit_is_set() {
        channel.cr.modify(|_, w| w.en().clear_bit());
        while channel.cr.read().en().bit_is_set() {
            core::hint::spin_loop();
        }
    }
    channel.ifcr.write(|w| {
        w.cteif()
            .set_bit()
            .cctcif()
            .set_bit()
            .cbrtif()
            .set_bit()
            .cbtif()
            .set_bit()
            .cltcif()
            .set_bit()
    });
}

/// True while MDMA is waiting for or executing a glyph command.
pub(crate) fn is_enabled() -> bool {
    channel().cr.read().en().bit_is_set()
}
