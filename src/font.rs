//! 12x24 CP1251 A4 bitmap font derived from Terminus Font 4.49.1 normal.
//! Glyphs are preconverted and stored in src/font_data.rs; no 1-bpp table remains.

use crate::font_data::GLYPHS_A4;

pub const CELL_WIDTH: usize = 12;
pub const CELL_HEIGHT: usize = 24;
const FONT_WIDTH: usize = CELL_WIDTH;
const FONT_HEIGHT: usize = CELL_HEIGHT;
pub const TEXT_COLUMNS: usize = 160;
pub const TEXT_ROWS: usize = 45;

const _: () = assert!(FONT_WIDTH == CELL_WIDTH && FONT_HEIGHT == CELL_HEIGHT);
const CELL_COUNT: usize = TEXT_COLUMNS * TEXT_ROWS;

#[derive(Clone, Copy)]
#[repr(C)]
struct TextCell {
    character: u8,
    foreground: u16,
    background: u16,
}

const EMPTY_CELL: TextCell = TextCell {
    character: b' ',
    foreground: 0xFFFF,
    background: 0x0000,
};

#[unsafe(link_section = ".axisram")]
static mut TEXT_BUFFER: [TextCell; CELL_COUNT] = [EMPTY_CELL; CELL_COUNT];

// All 256 glyphs are already stored as A4 coverage in flash.

/// Clear the text grid before the selected screen content is initialized.
pub fn init() {
    let cells = unsafe { &mut *core::ptr::addr_of_mut!(TEXT_BUFFER) };
    for cell in cells.iter_mut() {
        *cell = EMPTY_CELL;
    }
}

/// Set one text cell. Intended for startup/demo setup and individual status fields.
#[inline]
pub(crate) fn set_cell(index: usize, character: u8, foreground: u16, background: u16) {
    if index >= CELL_COUNT {
        return;
    }
    let cells = unsafe { &mut *core::ptr::addr_of_mut!(TEXT_BUFFER) };
    cells[index] = TextCell { character, foreground, background };
}

/// Display the sampled CPU-free percentage in white on black at the start of row 4.
#[cfg(feature = "cpu-measurement")]
pub fn set_cpu_free_percent(percent: u8) {
    let value = percent.min(100);
    let digits = [
        b'0' + value / 100,
        b'0' + (value / 10) % 10,
        b'0' + value % 10,
    ];
    let cells = unsafe { &mut *core::ptr::addr_of_mut!(TEXT_BUFFER) };
    let start = 4 * TEXT_COLUMNS;
    for (offset, character) in b"CPU ".iter().copied().chain(digits).chain(core::iter::once(b'%')).enumerate() {
        let cell = &mut cells[start + offset];
        cell.character = character;
        cell.foreground = 0xFFFF;
        cell.background = 0x0000;
    }
}

/// Update the eight-character HH:MM:SS field in row two.
pub fn set_clock_time(hours: u8, minutes: u8, seconds: u8) {
    let time = [
        b'0' + hours / 10,
        b'0' + hours % 10,
        b':',
        b'0' + minutes / 10,
        b'0' + minutes % 10,
        b':',
        b'0' + seconds / 10,
        b'0' + seconds % 10,
    ];

    let cells = unsafe { &mut *core::ptr::addr_of_mut!(TEXT_BUFFER) };
    for (offset, character) in time.into_iter().enumerate() {
        let cell = &mut cells[2 * TEXT_COLUMNS + 8 + offset];
        cell.character = character;
        cell.foreground = 0xFFFF;
        cell.background = 0x001F;
    }
}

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
    let cells = unsafe { &*core::ptr::addr_of!(TEXT_BUFFER) };
    let first = cells[0];
    crate::dma2d::configure_async_a4_glyph_pitched(
        CELL_WIDTH as u16,
        CELL_HEIGHT as u16,
        1920,
        first.foreground,
        first.background,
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
    let cells = unsafe { &*core::ptr::addr_of!(TEXT_BUFFER) };
    for column in 0..TEXT_COLUMNS {
        let cell = cells[row * TEXT_COLUMNS + column];
        let source = GLYPHS_A4[cell.character as usize].as_ptr();
        let destination = buffer.wrapping_add(column * CELL_WIDTH);
        let command = crate::dma2d::build_async_a4_glyph_command(
            source,
            destination,
            CELL_WIDTH as u16,
            CELL_HEIGHT as u16,
            1920,
            cell.foreground,
            cell.background,
            column + 1 == TEXT_COLUMNS,
        );
        if !crate::mdma::prepare_command(column, &command) {
            ASYNC_STRIPE_ACTIVE.store(0, Ordering::Release);
            return false;
        }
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

/// Service MDMA/DMA2D completion from the stripe timer interrupt; no
/// per-glyph foreground launch or polling loop is required.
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
