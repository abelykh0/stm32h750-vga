//! DMA2D setup and completion handling for MDMA-driven RGB565 glyph rendering.
//!
//! The CPU prepares register images; MDMA launches each glyph transfer, and
//! the DMA2D interrupt publishes completion or error state.

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::Ordering;
use stm32h7xx_hal::{interrupt, pac};

const CR: usize = 0x00;
const ISR: usize = 0x04;
const IFCR: usize = 0x08;
const FGOR: usize = 0x10;
const FGPFCCR: usize = 0x1C;
const FGCOLR: usize = 0x20;
const BGPFCCR: usize = 0x24;
const BGCOLR: usize = 0x28;

// RM0433 DMA2D_CR.MODE = 101: memory-to-memory blend with fixed BG.
const CR_MODE_MEMORY_TO_MEMORY_BLEND_FIXED_BG: u32 = 0b101 << 16;
const INPUT_FORMAT_A4: u32 = 0b1010;
const INPUT_FORMAT_RGB888: u32 = 0b0001;
const OPFCCR: usize = 0x34;
const OOR: usize = 0x40;
const NLR: usize = 0x44;

const CR_START: u32 = 1 << 0;
const CR_MODE_REGISTER_TO_MEMORY: u32 = 0b011 << 16;
const ISR_TRANSFER_COMPLETE: u32 = 1 << 1;
const ISR_TRANSFER_ERROR: u32 = 1 << 0;
const ISR_CONFIGURATION_ERROR: u32 = 1 << 5;
const IFCR_CLEAR_TRANSFER_FLAGS: u32 = ISR_TRANSFER_COMPLETE | ISR_TRANSFER_ERROR;
const IFCR_CLEAR_GLYPH_FLAGS: u32 = IFCR_CLEAR_TRANSFER_FLAGS | ISR_CONFIGURATION_ERROR;
const OUTPUT_FORMAT_RGB565: u32 = 0b0010;

#[inline]
fn register(offset: usize) -> *mut u32 {
    (pac::DMA2D::ptr() as *mut u8).wrapping_add(offset).cast::<u32>()
}

#[inline]
fn write_register(offset: usize, value: u32) {
    unsafe { write_volatile(register(offset), value) };
}

#[inline]
fn read_register(offset: usize) -> u32 {
    unsafe { read_volatile(register(offset)) }
}

/// Enable the DMA2D bus clock and select RGB565 as its output format.
pub fn init(_peripheral: pac::DMA2D, nvic: &mut cortex_m::peripheral::NVIC) {
    let rcc = unsafe { &*pac::RCC::ptr() };
    rcc.ahb3enr.modify(|_, w| w.dma2den().set_bit());
    let _ = rcc.ahb3enr.read();

    while read_register(CR) & CR_START != 0 {
        core::hint::spin_loop();
    }
    write_register(CR, CR_MODE_REGISTER_TO_MEMORY);
    write_register(OPFCCR, OUTPUT_FORMAT_RGB565);
    write_register(IFCR, IFCR_CLEAR_TRANSFER_FLAGS);

    // DMA2D glyph transfers complete asynchronously; keep its IRQ below the
    // raster-switch interrupts and enable it only after the peripheral is ready.
    unsafe { nvic.set_priority(pac::Interrupt::DMA2D, 2) };
    unsafe { cortex_m::peripheral::NVIC::unmask(pac::Interrupt::DMA2D) }
}

/// Convert an RGB565 color to the RGB888 format used by DMA2D color registers.
#[inline]
fn rgb565_to_rgb888(color: u16) -> u32 {
    let red5 = ((color >> 11) & 0x1F) as u32;
    let green6 = ((color >> 5) & 0x3F) as u32;
    let blue5 = (color & 0x1F) as u32;
    let red = (red5 << 3) | (red5 >> 2);
    let green = (green6 << 2) | (green6 >> 4);
    let blue = (blue5 << 3) | (blue5 >> 2);
    (red << 16) | (green << 8) | blue
}

/// Build the 18-word DMA2D register image used by the MDMA handoff.
///
/// Words are ordered from NLR (0x44) down to CR (0x00), so a decrementing
/// MDMA destination writes CR.START last.
pub fn build_async_a4_glyph_command(
    source: *const u8,
    destination: *mut u16,
    width: u16,
    height: u16,
    destination_pitch: u16,
    foreground: u16,
    background: u16,
    complete_interrupt: bool,
) -> [u32; 18] {
    const CR_TRANSFER_COMPLETE_INTERRUPT: u32 = 1 << 9;
    let mut control = CR_MODE_MEMORY_TO_MEMORY_BLEND_FIXED_BG
        | CR_TRANSFER_ERROR_INTERRUPT
        | CR_START;
    if complete_interrupt {
        control |= CR_TRANSFER_COMPLETE_INTERRUPT;
    }

    [
        ((width as u32) << 16) | height as u32, // NLR
        (destination_pitch - width) as u32,     // OOR
        destination as u32,                    // OMAR
        0,                                      // OCOLR
        OUTPUT_FORMAT_RGB565,                   // OPFCCR
        0,                                      // BGCMAR
        0,                                      // FGCMAR
        rgb565_to_rgb888(background),                     // BGCOLR
        INPUT_FORMAT_RGB888,                    // BGPFCCR
        rgb565_to_rgb888(foreground),                     // FGCOLR
        INPUT_FORMAT_A4,                        // FGPFCCR
        0,                                      // BGOR
        0,                                      // BGMAR
        0,                                      // FGOR
        source as u32,                          // FGMAR
        IFCR_CLEAR_GLYPH_FLAGS,                 // IFCR
        0,                                      // ISR (read-only; write ignored)
        control,                                // CR: deliberately last
    ]
}

/// Nonblocking A4 glyph transfer state:
/// 0 = idle, 1 = transfer active, 2 = completed, 3 = transfer/configuration error.
static ASYNC_GLYPH_STATE: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);

const CR_TRANSFER_ERROR_INTERRUPT: u32 = 1 << 8;
const CR_TRANSFER_COMPLETE_INTERRUPT: u32 = 1 << 9;

/// Configure the fixed A4-to-RGB565 glyph pipeline once.
/// The MDMA command list supplies the complete register image for each glyph.
pub fn configure_async_a4_glyph_pitched(
    width: u16,
    height: u16,
    destination_pitch: u16,
    foreground: u16,
    background: u16,
) -> bool {
    if width != 12 || height != 24 || destination_pitch < width
        || destination_pitch - width > 0x3FFF
    {
        return false;
    }
    if ASYNC_GLYPH_STATE.load(Ordering::Acquire) != 0
        || read_register(CR) & CR_START != 0
    {
        return false;
    }

    let rgb888 = |color: u16| -> u32 {
        let red5 = ((color >> 11) & 0x1F) as u32;
        let green6 = ((color >> 5) & 0x3F) as u32;
        let blue5 = (color & 0x1F) as u32;
        let red = (red5 << 3) | (red5 >> 2);
        let green = (green6 << 2) | (green6 >> 4);
        let blue = (blue5 << 3) | (blue5 >> 2);
        (red << 16) | (green << 8) | blue
    };

    write_register(IFCR, IFCR_CLEAR_GLYPH_FLAGS);
    write_register(CR, 0);
    write_register(FGOR, 0);
    write_register(FGPFCCR, INPUT_FORMAT_A4);
    write_register(FGCOLR, rgb888(foreground));
    write_register(0x14, 0); // BGMAR: fixed-color background does not fetch memory.
    write_register(0x18, 0); // BGOR
    write_register(BGPFCCR, INPUT_FORMAT_RGB888);
    write_register(BGCOLR, rgb888(background));
    write_register(OPFCCR, OUTPUT_FORMAT_RGB565);
    write_register(OOR, (destination_pitch - width) as u32);
    write_register(NLR, ((width as u32) << 16) | height as u32);
    cortex_m::asm::dsb();
    write_register(
        CR,
        CR_MODE_MEMORY_TO_MEMORY_BLEND_FIXED_BG
            | CR_TRANSFER_ERROR_INTERRUPT
            | CR_TRANSFER_COMPLETE_INTERRUPT,
    );
    true
}

/// Mark the final DMA2D glyph as pending before MDMA launches the clear command.
pub fn mark_async_glyph_chain_started() -> bool {
    ASYNC_GLYPH_STATE
        .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

/// Reset software state after an aborted asynchronous transfer and fallback.
pub fn reset_async_glyph_state() {
    ASYNC_GLYPH_STATE.store(0, Ordering::Release);
}

/// Consume the result of the asynchronous glyph transfer.
/// Returns None while idle or while DMA2D is still working.
pub fn take_async_glyph_result() -> Option<bool> {
    match ASYNC_GLYPH_STATE.load(Ordering::Acquire) {
        2 => {
            ASYNC_GLYPH_STATE.store(0, Ordering::Release);
            Some(true)
        }
        3 => {
            ASYNC_GLYPH_STATE.store(0, Ordering::Release);
            Some(false)
        }
        _ => None,
    }
}

/// DMA2D transfer-complete/error interrupt. The ISR only acknowledges the
/// hardware event and publishes its result; foreground code schedules work.
#[allow(non_snake_case)]
#[interrupt]
fn DMA2D() {
    let status = read_register(ISR);
    if status & (ISR_TRANSFER_ERROR | ISR_CONFIGURATION_ERROR) != 0 {
        write_register(IFCR, IFCR_CLEAR_GLYPH_FLAGS);
        ASYNC_GLYPH_STATE.store(3, Ordering::Release);
    } else if status & ISR_TRANSFER_COMPLETE != 0 {
        write_register(IFCR, IFCR_CLEAR_GLYPH_FLAGS);
        cortex_m::asm::dsb();
        ASYNC_GLYPH_STATE.store(2, Ordering::Release);
    } else {
        write_register(IFCR, IFCR_CLEAR_GLYPH_FLAGS);
    }
}
