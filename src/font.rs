//! Spleen 12x24 bitmap font, embedded from the upstream BDF data.
//! Copyright (c) 2018-2026, Frederic Cambus.
//! Licensed under BSD-2-Clause; see fonts/spleen-LICENSE.txt.
//! Upstream: https://github.com/fcambus/spleen
//!
//! Printable ASCII (U+0020..U+007E), stored as 24 rows of 12 MSB-first pixels.
//! Each glyph is centered in the project's 16x24 text cell.

const CELL_WIDTH: usize = 16;
const CELL_HEIGHT: usize = 24;
const FONT_WIDTH: usize = 12;
const FONT_HEIGHT: usize = 24;
const FONT_X_OFFSET: usize = (CELL_WIDTH - FONT_WIDTH) / 2;
const TEXT_COLUMNS: usize = 120;
const TEXT_ROWS: usize = 45;
const CELL_COUNT: usize = TEXT_COLUMNS * TEXT_ROWS;
const MESSAGE: &[u8] = b"The quick brown fox jumps over the lazy dog. ";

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

// Each row is the 16-bit BDF bitmap word; the 12 glyph pixels occupy its
// most-significant 12 bits, in left-to-right order.
const GLYPHS: [[u16; FONT_HEIGHT];

/// Initialize the 120x45 character grid. Each cell stores its character
/// and independent RGB565 foreground/background colors.
pub fn init() {
    let cells = unsafe { &mut *core::ptr::addr_of_mut!(TEXT_BUFFER) };
    for row in 0..TEXT_ROWS {
        for column in 0..TEXT_COLUMNS {
            let message_index = (column + row * 7) % MESSAGE.len();
            cells[row * TEXT_COLUMNS + column] = TextCell {
                character: MESSAGE[message_index],
                foreground: 0xFFFF,
                background: 0x0000,
            };
        }
    }
}

/// Draw one character row (one 24-line LTDC stripe).
pub fn draw_stripe(buffer: *mut u16, stripe_index: u16) {
    let row = stripe_index as usize;
    if row >= TEXT_ROWS {
        return;
    }

    let cells = unsafe { &*core::ptr::addr_of!(TEXT_BUFFER) };
    for column in 0..TEXT_COLUMNS {
        let cell = cells[row * TEXT_COLUMNS + column];
        let cell_x = column * CELL_WIDTH;
        let cell_pixels = cell_x;

        // Paint this cell's stored background before its glyph.
        let background = unsafe { buffer.add(cell_pixels) };
        if !crate::dma2d::fill_rgb565(
            background,
            CELL_WIDTH as u16,
            CELL_HEIGHT as u16,
            cell.background,
        ) {
            unsafe {
                for y in 0..CELL_HEIGHT {
                    core::slice::from_raw_parts_mut(
                        buffer.add(y * 1920 + cell_pixels),
                        CELL_WIDTH,
                    ).fill(cell.background);
                }
            }
        }

        let code = if (32..=126).contains(&cell.character) {
            cell.character
        } else {
            b'?'
        };
        let glyph_rows = &GLYPHS[(code - 32) as usize];
        let glyph_x = cell_x + FONT_X_OFFSET;

        for y in 0..FONT_HEIGHT {
            let bits = glyph_rows[y];
            let row_start = y * 1920 + glyph_x;
            let mut x = 0;
            while x < FONT_WIDTH {
                if bits & (0x8000 >> x) == 0 {
                    x += 1;
                    continue;
                }

                let run_start = x;
                while x < FONT_WIDTH && bits & (0x8000 >> x) != 0 {
                    x += 1;
                }
                let run_width = x - run_start;
                let destination = unsafe { buffer.add(row_start + run_start) };

                if !crate::dma2d::fill_rgb565(
                    destination,
                    run_width as u16,
                    1,
                    cell.foreground,
                ) {
                    unsafe {
                        core::slice::from_raw_parts_mut(destination, run_width)
                            .fill(cell.foreground);
                    }
                }
            }
        }
    }
}
