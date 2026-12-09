//! Interrupt-driven A4 glyph renderer using one MDMA linked-list chain and DMA2D.

use crate::{font_data::GLYPHS_A4, text::{self, CELL_HEIGHT, CELL_WIDTH, TEXT_COLUMNS, TEXT_ROWS}};

// A4 glyph for the КГД ROM solid block: 8 pixels wide by 20 physical
// rows (10 logical rows doubled vertically), with a 2-pixel margin on
// every side of the 12x24 cell. Uses private cell token 0x07, not CP1251.
const fn make_solid_block_glyph() -> [u8; 144] {
    let mut glyph = [0u8; 144];
    let mut y = 2usize;
    while y < 22 {
        let mut x = 2usize;
        while x < 10 {
            let index = y * 6 + x / 2;
            if x & 1 == 0 {
                glyph[index] |= 0xF0;
            } else {
                glyph[index] |= 0x0F;
            }
            x += 1;
        }
        y += 1;
    }
    glyph
}

static SOLID_BLOCK_GLYPH: [u8; 144] = make_solid_block_glyph();

// Small 8-pixel-wide, 2-pixel-high underline cursor at the bottom of a cell.
const fn make_cursor_glyph() -> [u8; 144] {
    let mut glyph = [0u8; 144];
    let mut y = 22usize;
    while y < 24 {
        let mut x = 2usize;
        while x < 10 {
            let index = y * 6 + x / 2;
            if x & 1 == 0 {
                glyph[index] |= 0xF0;
            } else {
                glyph[index] |= 0x0F;
            }
            x += 1;
        }
        y += 1;
    }
    glyph
}

static CURSOR_GLYPH: [u8; 144] = make_cursor_glyph();

static ASYNC_STRIPE_ACTIVE: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static ASYNC_STRIPE_START_CYCLE: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static ASYNC_MDMA_PHASE: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static ASYNC_DMA2D_DONE: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);

/// Install the fixed-format/color DMA2D setup before the first MDMA stripe.
pub fn configure_async_renderer() -> bool {
    let (foreground, background) = text::initial_colors();
    crate::dma2d::configure_async_a4_glyph_pitched(
        CELL_WIDTH as u16,
        CELL_HEIGHT as u16,
        1920,
        foreground,
        background,
    )
}

/// Prepare and launch all 160 glyphs through one MDMA channel.
pub fn begin_mdma_stripe(buffer: *mut u16, stripe_index: u16) -> bool {
    use core::sync::atomic::Ordering;
    if buffer.is_null() || stripe_index as usize >= TEXT_ROWS
        || ASYNC_STRIPE_ACTIVE
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    {
        return false;
    }

    let row = stripe_index as usize;
    ASYNC_STRIPE_START_CYCLE.store(
        cortex_m::peripheral::DWT::cycle_count(),
        Ordering::Relaxed,
    );
    if !crate::mdma::prepare_glyphs(|column| {
        let cell = text::cell_at(row * TEXT_COLUMNS + column);
        crate::mdma::GlyphCommand {
            source: match cell.character {
                0x07 => SOLID_BLOCK_GLYPH.as_ptr(),
                0x08 => CURSOR_GLYPH.as_ptr(),
                _ => GLYPHS_A4[cell.character as usize].as_ptr(),
            },
            destination: buffer.wrapping_add(column * CELL_WIDTH),
            foreground_rgb888: crate::dma2d::rgb565_to_rgb888(cell.foreground),
            background_rgb888: crate::dma2d::rgb565_to_rgb888(cell.background),
        }
    }) {
        ASYNC_STRIPE_ACTIVE.store(0, Ordering::Release);
        return false;
    }

    ASYNC_DMA2D_DONE.store(0, Ordering::Relaxed);
    ASYNC_MDMA_PHASE.store(0, Ordering::Relaxed);

    if !crate::dma2d::mark_async_glyph_chain_started() {
        ASYNC_STRIPE_ACTIVE.store(0, Ordering::Release);
        return false;
    }

    if !crate::mdma::arm_glyph_chain() {
        crate::dma2d::reset_async_glyph_state();
        ASYNC_STRIPE_ACTIVE.store(0, Ordering::Release);
        return false;
    }

    ASYNC_MDMA_PHASE.store(1, Ordering::Release);
    true
}

fn stop_failed_mdma_stripe() {
    crate::mdma::abort();
    ASYNC_MDMA_PHASE.store(0, core::sync::atomic::Ordering::Release);
    ASYNC_DMA2D_DONE.store(0, core::sync::atomic::Ordering::Release);
    ASYNC_STRIPE_ACTIVE.store(0, core::sync::atomic::Ordering::Release);
    crate::dma2d::reset_async_glyph_state();
    let _ = configure_async_renderer();
}

/// Service MDMA/DMA2D completion from the stripe timer interrupt.
pub fn service_async_stripe() -> bool {
    use core::sync::atomic::Ordering;
    if ASYNC_STRIPE_ACTIVE.load(Ordering::Acquire) == 0 {
        return false;
    }

    if crate::mdma::take_error() {
        stop_failed_mdma_stripe();
        return false;
    }

    if crate::mdma::take_complete() {
        ASYNC_MDMA_PHASE.store(2, Ordering::Release);
    }

    if let Some(success) = crate::dma2d::take_async_glyph_result() {
        if !success {
            stop_failed_mdma_stripe();
            return false;
        }
        ASYNC_DMA2D_DONE.store(1, Ordering::Release);
    }

    if ASYNC_DMA2D_DONE.load(Ordering::Acquire) != 0
        && ASYNC_MDMA_PHASE.load(Ordering::Acquire) == 2
        && !crate::mdma::is_enabled()
    {
        ASYNC_MDMA_PHASE.store(0, Ordering::Release);
        ASYNC_STRIPE_ACTIVE.store(0, Ordering::Release);
        return false;
    }

    // Retain recovery if a hardware chain stalls, so later stripes can proceed.
    let now = cortex_m::peripheral::DWT::cycle_count();
    if now.wrapping_sub(ASYNC_STRIPE_START_CYCLE.load(Ordering::Relaxed)) > 1_000_000 {
        stop_failed_mdma_stripe();
        return false;
    }
    true
}
