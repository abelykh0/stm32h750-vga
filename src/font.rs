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

/// Initialize a 256-color RGB332 palette test:
/// 8 columns × 32 rows; each entry shows its 8-bit binary index and a color bar.
pub fn init() {
    let cells = unsafe { &mut *core::ptr::addr_of_mut!(TEXT_BUFFER) };
    for cell in cells.iter_mut() {
        *cell = EMPTY_CELL;
    }

    /*
     * Original 256-color RGB332 palette test, retained for later use.
     * It occupied rows 0..31 and displayed binary indices plus color bars.
        const GROUP_CELLS: usize = 19;
        const LABEL_CELLS: usize = 8;
        const BAR_CELLS: usize = 8;
        const LEFT_MARGIN: usize = 1;
        const TEXT_BG: u16 = 0x0010;
    
        let cells = unsafe { &mut *core::ptr::addr_of_mut!(TEXT_BUFFER) };
        for cell in cells.iter_mut() {
            *cell = EMPTY_CELL;
            cell.background = TEXT_BG;
        }
    
        for index in 0..256usize {
            let row = index / 8;
            let group = index % 8;
            let first = row * TEXT_COLUMNS + LEFT_MARGIN + group * GROUP_CELLS;
    
            // 3:3:2 RGB palette expanded to the native RGB565 channel widths.
            let red3 = ((index >> 5) & 0x07) as u32;
            let green3 = ((index >> 2) & 0x07) as u32;
            let blue2 = (index & 0x03) as u32;
            let red5 = red3 * 31 / 7;
            let green6 = green3 * 63 / 7;
            let blue5 = blue2 * 31 / 3;
            let color = ((red5 << 11) | (green6 << 5) | blue5) as u16;
    
            // Each palette entry is a 19-character field: |, eight binary
            // digits, |, eight lower-half block characters, |.
            for border in [0, 9, 18] {
                let cell = &mut cells[first + border];
                cell.character = b'|';
                cell.foreground = 0x7BEF;
                cell.background = TEXT_BG;
            }
    
            for bit in 0..LABEL_CELLS {
                let cell = &mut cells[first + 1 + bit];
                cell.character = if index & (1 << (7 - bit)) != 0 { b'1' } else { b'0' };
                cell.foreground = 0xFFFF;
                cell.background = TEXT_BG;
            }
    
            for offset in 0..BAR_CELLS {
                let cell = &mut cells[first + 10 + offset];
                cell.character = 127; // custom lower-half block glyph (▄)
                cell.foreground = color;
                cell.background = TEXT_BG;
            }
        }
    
     */

    /*
     * Previous font/line-number demo, retained for easy restoration:
     *
     * for row in 0..TEXT_ROWS {
     *     let row_cells = &mut cells[row * TEXT_COLUMNS..(row + 1) * TEXT_COLUMNS];
     *     for (column, cell) in row_cells.iter_mut().enumerate() {
     *         cell.character = (row * TEXT_COLUMNS + column) as u8;
     *         cell.foreground = 0xFFFF;
     *         cell.background = 0x001F;
     *     }
     *     row_cells[0].character = b'0' + (row / 10) as u8;
     *     row_cells[1].character = b'0' + (row % 10) as u8;
     *     row_cells[2].character = b':';
     *     row_cells[3].character = b' ';
     * }
     *
     * for (offset, character) in b"RTC --:--:--".iter().copied().enumerate() {
     *     let cell = &mut cells[4 + offset];
     *     cell.character = character;
     *     cell.foreground = 0xFFFF;
     *     cell.background = 0x001F;
     * }
     */

    // Three full-width RGB565 gradients made entirely from space glyphs.
    // Rows 0..14: red, 15..29: green, 30..44: blue.
    // Each row sweeps from channel minimum to maximum across all 160 columns.
    for row in 0..TEXT_ROWS {
        let channel = row / 15;
        let row_cells = &mut cells[row * TEXT_COLUMNS..(row + 1) * TEXT_COLUMNS];

        for (column, cell) in row_cells.iter_mut().enumerate() {
            let level = column as u32;
            let maximum = (TEXT_COLUMNS - 1) as u32;
            let red = if channel == 0 { level * 31 / maximum } else { 0 };
            let green = if channel == 1 { level * 63 / maximum } else { 0 };
            let blue = if channel == 2 { level * 31 / maximum } else { 0 };

            cell.character = b' ';
            cell.foreground = 0xFFFF;
            cell.background = ((red << 11) | (green << 5) | blue) as u16;
        }
    }
}

/// Display the sampled CPU-free percentage in white on black at the end of row 4.
pub fn set_cpu_free_percent(percent: u8) {
    let value = percent.min(100);
    let digits = [
        b'0' + value / 100,
        b'0' + (value / 10) % 10,
        b'0' + value % 10,
    ];
    let cells = unsafe { &mut *core::ptr::addr_of_mut!(TEXT_BUFFER) };
    let start = 4 * TEXT_COLUMNS + 145;
    for (offset, character) in b"CPU ".iter().copied().chain(digits).chain(core::iter::once(b'%')).enumerate() {
        let cell = &mut cells[start + offset];
        cell.character = character;
        cell.foreground = 0xFFFF;
        cell.background = 0x0000;
    }
}

/// Display measured DWT cycles between RTC one-second boundaries.
pub fn set_cycles_per_second(cycles: u32) {
    let digits = [
        b'0' + ((cycles / 100_000_000) % 10) as u8,
        b'0' + ((cycles / 10_000_000) % 10) as u8,
        b'0' + ((cycles / 1_000_000) % 10) as u8,
        b'0' + ((cycles / 100_000) % 10) as u8,
        b'0' + ((cycles / 10_000) % 10) as u8,
        b'0' + ((cycles / 1_000) % 10) as u8,
        b'0' + ((cycles / 100) % 10) as u8,
        b'0' + ((cycles / 10) % 10) as u8,
        b'0' + (cycles % 10) as u8,
    ];
    let cells = unsafe { &mut *core::ptr::addr_of_mut!(TEXT_BUFFER) };
    let start = 4 * TEXT_COLUMNS + 124;
    for (offset, character) in b"CPS ".iter().copied().chain(digits).enumerate() {
        let cell = &mut cells[start + offset];
        cell.character = character;
        cell.foreground = 0xFFFF;
        cell.background = 0x0000;
    }
}

/// Update the eight-character HH:MM:SS field in row zero.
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
        let cell = &mut cells[8 + offset];
        cell.character = character;
        cell.foreground = 0xFFFF;
        cell.background = 0x001F;
    }
}

/// Render a complete stripe using the CPU-orchestrated DMA2D path.
pub fn draw_stripe(buffer: *mut u16, stripe_index: u16) -> u32 {
    const FRAMEBUFFER_PITCH: usize = 1920;

    let row = stripe_index as usize;
    if buffer.is_null() || row >= TEXT_ROWS {
        return 0;
    }


    let cells = unsafe { &*core::ptr::addr_of!(TEXT_BUFFER) };
    for column in 0..154 {
        let cell = cells[row * TEXT_COLUMNS + column];
        let source = GLYPHS_A4[cell.character as usize].as_ptr();
        let destination = unsafe { buffer.add(column * CELL_WIDTH) };

        let _ = crate::dma2d::blend_a4_glyph_pitched(
            source,
            destination,
            CELL_WIDTH as u16,
            CELL_HEIGHT as u16,
            FRAMEBUFFER_PITCH as u16,
            cell.foreground,
            cell.background,
        );
    }

    0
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

/// Start one A4 glyph directly with DMA2D. MDMA is not involved.
pub fn begin_async_stripe(buffer: *mut u16, stripe_index: u16) -> bool {
    use core::sync::atomic::Ordering;
    if buffer.is_null() || stripe_index as usize >= TEXT_ROWS
        || ASYNC_STRIPE_ACTIVE
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    {
        return false;
    }

    let row = stripe_index as usize;
    let cell = unsafe { &*core::ptr::addr_of!(TEXT_BUFFER) }[row * TEXT_COLUMNS];
    let source = GLYPHS_A4[cell.character as usize].as_ptr();
    ASYNC_DMA2D_DONE.store(0, Ordering::Relaxed);
    ASYNC_MDMA_PHASE.store(0, Ordering::Relaxed);
    ASYNC_STRIPE_START_CYCLE.store(
        cortex_m::peripheral::DWT::cycle_count(),
        Ordering::Relaxed,
    );

    if !crate::dma2d::start_async_a4_glyph(
        source, buffer, cell.foreground, cell.background,
    ) {
        ASYNC_STRIPE_ACTIVE.store(0, Ordering::Release);
        return false;
    }
    true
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
        let destination = unsafe { buffer.add(column * CELL_WIDTH) };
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
