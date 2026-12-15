//! DMA2D setup and completion handling for MDMA-driven RGB565 glyph rendering.
//!
//! The CPU prepares register images; MDMA launches each glyph transfer, and
//! the DMA2D interrupt publishes completion or error state.

use core::sync::atomic::Ordering;
use stm32h7xx_hal::{interrupt, pac};

// These encodings are retained only for the MDMA register-image template.
// The runtime setup and interrupt handler below use PAC register fields.
const CR_MODE_MEMORY_TO_MEMORY_BLEND_FIXED_BG: u32 = 0b101 << 16;
const INPUT_FORMAT_A4: u32 = pac::dma2d::fgpfccr::CM_A::A4 as u32;
const INPUT_FORMAT_RGB888: u32 = pac::dma2d::bgpfccr::CM_A::Rgb888 as u32;
const CR_START: u32 = 1 << 0;
const ISR_TRANSFER_COMPLETE: u32 = 1 << 1;
const ISR_TRANSFER_ERROR: u32 = 1 << 0;
const ISR_CONFIGURATION_ERROR: u32 = 1 << 5;
const IFCR_CLEAR_TRANSFER_FLAGS: u32 = ISR_TRANSFER_COMPLETE | ISR_TRANSFER_ERROR;
const IFCR_CLEAR_GLYPH_FLAGS: u32 = IFCR_CLEAR_TRANSFER_FLAGS | ISR_CONFIGURATION_ERROR;
const OUTPUT_FORMAT_RGB565: u32 = 0b0010;

#[inline]
#[unsafe(link_section = ".itcm")]
fn registers() -> &'static pac::dma2d::RegisterBlock {
    unsafe { &*pac::DMA2D::ptr() }
}

#[inline]
#[unsafe(link_section = ".itcm")]
fn clear_glyph_flags(dma2d: &pac::dma2d::RegisterBlock) {
    dma2d.ifcr.write(|w| {
        w.cteif()
            .set_bit()
            .ctcif()
            .set_bit()
            .cceif()
            .set_bit()
    });
}

/// Enable the DMA2D bus clock and select RGB565 as its output format.
pub fn init(_peripheral: pac::DMA2D, nvic: &mut cortex_m::peripheral::NVIC) {
    let rcc = unsafe { &*pac::RCC::ptr() };
    rcc.ahb3enr.modify(|_, w| w.dma2den().set_bit());
    let _ = rcc.ahb3enr.read();

    let dma2d = registers();
    while dma2d.cr.read().start().bit_is_set() {
        core::hint::spin_loop();
    }
    // PAC write() starts from the register reset value (zero for DMA2D_CR).
    dma2d.cr.write(|w| {
        w.mode()
            .variant(pac::dma2d::cr::MODE_A::RegisterToMemory)
    });
    dma2d.opfccr.write(|w| {
        w.cm().variant(pac::dma2d::opfccr::CM_A::Rgb565)
    });
    dma2d.ifcr.write(|w| w.cteif().set_bit().ctcif().set_bit());

    // DMA2D glyph transfers complete asynchronously; keep its IRQ below the
    // raster-switch interrupts and enable it only after the peripheral is ready.
    unsafe { nvic.set_priority(pac::Interrupt::DMA2D, 2) };
    unsafe { cortex_m::peripheral::NVIC::unmask(pac::Interrupt::DMA2D) }
}

/// Convert an RGB888 color to the RGB565 framebuffer format for cursor pixels.
#[inline]
pub(crate) const fn rgb888_to_rgb565(color: u32) -> u16 {
    let red = (color >> 16) & 0xFF;
    let green = (color >> 8) & 0xFF;
    let blue = color & 0xFF;
    (((red >> 3) << 11) | ((green >> 2) << 5) | (blue >> 3)) as u16
}

/// Build a 16-word DMA2D register image beginning at OMAR for one glyph.
///
/// NLR and OOR are configured once by `configure_async_a4_glyph_pitched`.
/// OMAR, BGCOLR, FGCOLR, and FGMAR are patched for each glyph; the remaining
/// registers retain their fixed pipeline configuration.
pub(crate) fn async_a4_glyph_command_template(complete_interrupt: bool) -> [u32; 16] {
    let mut control = CR_MODE_MEMORY_TO_MEMORY_BLEND_FIXED_BG
        | CR_TRANSFER_ERROR_INTERRUPT
        | CR_START;
    if complete_interrupt {
        control |= CR_TRANSFER_COMPLETE_INTERRUPT;
    }

    [
        0,                           // OMAR: patched per stripe
        0,                           // OCOLR
        OUTPUT_FORMAT_RGB565,        // OPFCCR
        0,                           // BGCMAR
        0,                           // FGCMAR
        0,                           // BGCOLR: patched per cell
        INPUT_FORMAT_RGB888,         // BGPFCCR
        0,                           // FGCOLR: patched per cell
        INPUT_FORMAT_A4,             // FGPFCCR
        0,                           // BGOR
        0,                           // BGMAR
        0,                           // FGOR
        0,                           // FGMAR: patched per cell
        IFCR_CLEAR_GLYPH_FLAGS,      // IFCR
        0,                           // ISR (read-only; write ignored)
        control,                     // CR: deliberately last
    ]
}

/// Nonblocking A4 glyph transfer state:
/// 0 = idle, 1 = transfer active, 2 = completed, 3 = transfer/configuration error.
static ASYNC_GLYPH_STATE: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static ASYNC_STRIPE_START_CYCLE: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static MIN_ASYNC_STRIPE_CYCLES: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(u32::MAX);
static MAX_ASYNC_STRIPE_CYCLES: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);

const CR_TRANSFER_ERROR_INTERRUPT: u32 = 1 << 8;
const CR_TRANSFER_COMPLETE_INTERRUPT: u32 = 1 << 9;

/// Configure the fixed A4-to-RGB565 glyph pipeline once.
/// The MDMA command list supplies the complete register image for each glyph.
#[unsafe(link_section = ".itcm")]
pub fn configure_async_a4_glyph_pitched(
    width: u16,
    height: u16,
    destination_pitch: u16,
    foreground: u32,
    background: u32,
) -> bool {
    if width != 12 || height != 24 || destination_pitch < width
        || destination_pitch - width > 0x3FFF
    {
        return false;
    }
    let dma2d = registers();
    if ASYNC_GLYPH_STATE.load(Ordering::Acquire) != 0
        || dma2d.cr.read().start().bit_is_set()
    {
        return false;
    }

    clear_glyph_flags(dma2d);
    dma2d.cr.write(|w| w);
    dma2d.fgor.write(|w| w.lo().bits(0));
    dma2d.fgpfccr.write(|w| {
        w.cm().variant(pac::dma2d::fgpfccr::CM_A::A4)
    });
    dma2d.fgcolr.write(|w| {
        w.red().bits(((foreground >> 16) & 0xFF) as u8)
            .green().bits(((foreground >> 8) & 0xFF) as u8)
            .blue().bits((foreground & 0xFF) as u8)
    });
    // Fixed-color background does not fetch memory; keep its address/offset zero.
    dma2d.bgmar.write(|w| w);
    dma2d.bgor.write(|w| w.lo().bits(0));
    dma2d.bgpfccr.write(|w| {
        w.cm().variant(pac::dma2d::bgpfccr::CM_A::Rgb888)
    });
    dma2d.bgcolr.write(|w| {
        w.red().bits(((background >> 16) & 0xFF) as u8)
            .green().bits(((background >> 8) & 0xFF) as u8)
            .blue().bits((background & 0xFF) as u8)
    });
    dma2d.opfccr.write(|w| {
        w.cm().variant(pac::dma2d::opfccr::CM_A::Rgb565)
    });
    dma2d.oor.write(|w| w.lo().bits(destination_pitch - width));
    dma2d.nlr.write(|w| {
        w.pl().bits(width).nl().bits(height)
    });
    cortex_m::asm::dsb();
    // MODE=0b101 is the H750 fixed-background blend mode. The PAC does not
    // expose this encoding as a named MODE_A variant, so only this field uses
    // the raw PAC field writer.
    // Start from DMA2D_CR's zero reset value; set only the required fields.
    dma2d.cr.write(|w| w.mode().bits(0b101)
        .teie().set_bit()
        .tcie().set_bit());
    true
}

/// Start total-stripe timing before CPU command preparation begins.
#[unsafe(link_section = ".itcm")]
pub fn start_async_stripe_measurement() {
    ASYNC_STRIPE_START_CYCLE.store(
        cortex_m::peripheral::DWT::cycle_count(),
        Ordering::Relaxed,
    );
}

/// Mark the final DMA2D glyph as pending before MDMA launches the clear command.
#[unsafe(link_section = ".itcm")]
pub fn mark_async_glyph_chain_started() -> bool {
    if ASYNC_GLYPH_STATE
        .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return false;
    }
    true
}

/// Return cumulative minimum and maximum total-stripe durations in CPU cycles.
#[unsafe(link_section = ".itcm")]
pub fn async_stripe_min_max_cycles() -> (u32, u32) {
    (
        MIN_ASYNC_STRIPE_CYCLES.load(Ordering::Acquire),
        MAX_ASYNC_STRIPE_CYCLES.load(Ordering::Acquire),
    )
}

/// Reset software state after an aborted asynchronous transfer and fallback.
#[unsafe(link_section = ".itcm")]
pub fn reset_async_glyph_state() {
    ASYNC_GLYPH_STATE.store(0, Ordering::Release);
}

/// Consume the result of the asynchronous glyph transfer.
/// Returns None while idle or while DMA2D is still working.
#[unsafe(link_section = ".itcm")]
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
    let dma2d = registers();
    let status = dma2d.isr.read();
    if status.teif().bit_is_set() || status.ceif().bit_is_set() {
        clear_glyph_flags(dma2d);
        ASYNC_GLYPH_STATE.store(3, Ordering::Release);
    } else if status.tcif().bit_is_set() {
        let elapsed = cortex_m::peripheral::DWT::cycle_count().wrapping_sub(
            ASYNC_STRIPE_START_CYCLE.load(Ordering::Relaxed),
        );
        MIN_ASYNC_STRIPE_CYCLES.fetch_min(elapsed, Ordering::Relaxed);
        MAX_ASYNC_STRIPE_CYCLES.fetch_max(elapsed, Ordering::Relaxed);
        clear_glyph_flags(dma2d);
        cortex_m::asm::dsb();
        ASYNC_GLYPH_STATE.store(2, Ordering::Release);
    } else {
        clear_glyph_flags(dma2d);
    }
}
