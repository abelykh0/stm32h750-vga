//! Interrupt-driven A4 glyph renderer using one MDMA linked-list chain and DMA2D.

use crate::{font_data::GLYPHS_A4, text::{self, CELL_HEIGHT, CELL_WIDTH, TEXT_COLUMNS, TEXT_ROWS}};

static ASYNC_STRIPE_ACTIVE: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static ASYNC_STRIPE_START_CYCLE: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static ASYNC_MDMA_PHASE: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static ASYNC_DMA2D_DONE: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static CURSOR_POSITION: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(u32::MAX);
static CURSOR_VISIBLE: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static DISPLAY_FRAME_COUNT: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static ASYNC_STRIPE_BUFFER: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);
static ASYNC_STRIPE_INDEX: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);

// Exponentially smoothed DWT-cycle averages; updated once per completed stripe.
static DIAG_AVG: [core::sync::atomic::AtomicU32; 5] = [
    core::sync::atomic::AtomicU32::new(0),
    core::sync::atomic::AtomicU32::new(0),
    core::sync::atomic::AtomicU32::new(0),
    core::sync::atomic::AtomicU32::new(0),
    core::sync::atomic::AtomicU32::new(0),
];
static ASYNC_PREP_START: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static ASYNC_PREP_CYCLES: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static ASYNC_PREP_CALC_CYCLES: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static ASYNC_PREP_WRITE_CYCLES: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static ASYNC_ARM_START: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static ASYNC_MDMA_CYCLES: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);

/// Advance once at the start-of-frame LTDC stripe event (60 Hz).
#[inline]
pub fn on_display_frame() {
    DISPLAY_FRAME_COUNT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
}

/// Read the monotonic display frame counter.
#[inline]
pub fn display_frame_count() -> u32 {
    DISPLAY_FRAME_COUNT.load(core::sync::atomic::Ordering::Relaxed)
}

/// Publish cursor position/visibility independently of the text-cell buffer.
pub fn set_cursor_overlay(row: u16, column: u16, visible: bool) {
    use core::sync::atomic::Ordering;
    CURSOR_POSITION.store((row as u32) * TEXT_COLUMNS as u32 + column as u32, Ordering::Relaxed);
    CURSOR_VISIBLE.store(visible as u32, Ordering::Release);
}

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

/// Return smoothed average microseconds:
/// [glyph calculation, command writes, MDMA, DMA2D, total stripe]. DWT runs at 480 MHz.
pub(crate) fn take_diagnostics_us() -> [u32; 5] {
    use core::sync::atomic::Ordering;
    core::array::from_fn(|index| {
        DIAG_AVG[index].load(Ordering::Acquire) / 480
    })
}

#[inline]
fn update_diagnostic_average(index: usize, sample: u32) {
    use core::sync::atomic::Ordering;
    let average = &DIAG_AVG[index];
    let mut old = average.load(Ordering::Relaxed);
    loop {
        let next = if old == 0 {
            sample
        } else if sample >= old {
            old + (sample - old) / 16
        } else {
            old - (old - sample) / 16
        };
        match average.compare_exchange_weak(old, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break,
            Err(actual) => old = actual,
        }
    }
}

#[inline]
fn record_diagnostic_sample(calc: u32, writes: u32, mdma: u32, dma2d: u32, total: u32) {
    update_diagnostic_average(0, calc);
    update_diagnostic_average(1, writes);
    update_diagnostic_average(2, mdma);
    update_diagnostic_average(3, dma2d);
    update_diagnostic_average(4, total);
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
    ASYNC_STRIPE_BUFFER.store(buffer as usize, core::sync::atomic::Ordering::Relaxed);
    ASYNC_STRIPE_INDEX.store(row as u32, core::sync::atomic::Ordering::Relaxed);
    let prep_start = cortex_m::peripheral::DWT::cycle_count();
    ASYNC_PREP_START.store(prep_start, Ordering::Relaxed);
    ASYNC_STRIPE_START_CYCLE.store(prep_start, Ordering::Relaxed);
    let Some((calculation_cycles, write_cycles)) = crate::mdma::prepare_glyphs(|column| {
        let cell = text::cell_at(row * TEXT_COLUMNS + column);
        crate::mdma::GlyphCommand {
            source: GLYPHS_A4[cell.character as usize].as_ptr(),
            destination: buffer.wrapping_add(column * CELL_WIDTH),
            foreground_rgb888: crate::dma2d::rgb565_to_rgb888(cell.foreground),
            background_rgb888: crate::dma2d::rgb565_to_rgb888(cell.background),
        }
    }) else {
        ASYNC_STRIPE_ACTIVE.store(0, Ordering::Release);
        return false;
    };

    ASYNC_PREP_CALC_CYCLES.store(calculation_cycles, Ordering::Relaxed);
    ASYNC_PREP_WRITE_CYCLES.store(write_cycles, Ordering::Relaxed);
    ASYNC_PREP_CYCLES.store(
        calculation_cycles.wrapping_add(write_cycles),
        Ordering::Relaxed,
    );
    ASYNC_DMA2D_DONE.store(0, Ordering::Relaxed);
    ASYNC_MDMA_PHASE.store(0, Ordering::Relaxed);

    if !crate::dma2d::mark_async_glyph_chain_started() {
        ASYNC_STRIPE_ACTIVE.store(0, Ordering::Release);
        return false;
    }

    ASYNC_ARM_START.store(cortex_m::peripheral::DWT::cycle_count(), Ordering::Relaxed);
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
        let observed = cortex_m::peripheral::DWT::cycle_count();
        let start = ASYNC_ARM_START.load(Ordering::Relaxed);
        ASYNC_MDMA_CYCLES.store(observed.wrapping_sub(start), Ordering::Relaxed);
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
        // Draw the cursor as a post-render pixel overlay. The text cell and
        // font glyph remain untouched; only eight pixels across the three-row
        // underline are written when this stripe contains the visible cursor.
        let position = CURSOR_POSITION.load(Ordering::Relaxed);
        let stripe_row = ASYNC_STRIPE_INDEX.load(Ordering::Relaxed);
        if CURSOR_VISIBLE.load(Ordering::Acquire) != 0
            && position / TEXT_COLUMNS as u32 == stripe_row
        {
            let column = (position % TEXT_COLUMNS as u32) as usize;
            let cell_index = stripe_row as usize * TEXT_COLUMNS + column;
            let cell = text::cell_at(cell_index);
            let buffer = ASYNC_STRIPE_BUFFER.load(Ordering::Relaxed) as *mut u16;
            if !buffer.is_null() {
                let color = cell.foreground;
                let start = (column * CELL_WIDTH) + 2;
                for y in 21..24 {
                    for x in start..(start + 8) {
                        unsafe { buffer.add(y * 1920 + x).write_volatile(color); }
                    }
                }
            }
        }
        let completed = cortex_m::peripheral::DWT::cycle_count();
        let arm_start = ASYNC_ARM_START.load(Ordering::Relaxed);
        let prep_start = ASYNC_PREP_START.load(Ordering::Relaxed);
        record_diagnostic_sample(
            ASYNC_PREP_CALC_CYCLES.load(Ordering::Relaxed),
            ASYNC_PREP_WRITE_CYCLES.load(Ordering::Relaxed),
            ASYNC_MDMA_CYCLES.load(Ordering::Relaxed),
            completed.wrapping_sub(arm_start),
            completed.wrapping_sub(prep_start),
        );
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
