//! Diagnostic screen content: RGB565 gradients, palette test, and glyph coverage.
//! This module is separate from the text storage and DMA rendering engine.

use crate::text::{self, TEXT_COLUMNS, TEXT_ROWS};

/// Initialize the demonstration screen while preserving the renderer's normal
/// text-cell format and per-cell foreground/background colors.
pub fn init() {
    // Seven full-width RGB565 gradients: the three primaries, three
    // secondaries, and white. Each band sweeps from black to its full color.
    const LABELS: [&[u8]; 7] = [
        b"RED",
        b"GREEN",
        b"BLUE",
        b"YELLOW",
        b"CYAN",
        b"MAGENTA",
        b"WHITE",
    ];
    const LABEL_FOREGROUNDS: [u16; 7] = [
        0xFFFF, // red
        0xFFFF, // green
        0xFFFF, // blue
        0x0000, // yellow
        0x0000, // cyan
        0xFFFF, // magenta
        0x0000, // white
    ];

    for row in 0..TEXT_ROWS {
        let band = row * LABELS.len() / TEXT_ROWS;
        for column in 0..TEXT_COLUMNS {
            let level = column as u32;
            let maximum = (TEXT_COLUMNS - 1) as u32;
            let red = if matches!(band, 0 | 3 | 5 | 6) { level * 31 / maximum } else { 0 };
            let green = if matches!(band, 1 | 3 | 4 | 6) { level * 63 / maximum } else { 0 };
            let blue = if matches!(band, 2 | 4 | 5 | 6) { level * 31 / maximum } else { 0 };
            let background = ((red << 11) | (green << 5) | blue) as u16;
            text::set_cell(row * TEXT_COLUMNS + column, b' ', 0xFFFF, background);
        }
    }

    // Put each color name on the middle row of its band. The underlying
    // gradient is retained in each text cell's background color.
    for (band, label) in LABELS.iter().enumerate() {
        let first_row = band * TEXT_ROWS / LABELS.len();
        let end_row = (band + 1) * TEXT_ROWS / LABELS.len();
        let label_row = (first_row + end_row - 1) / 2;
        let start_column = (TEXT_COLUMNS - label.len()) / 2;
        for (offset, character) in label.iter().copied().enumerate() {
            text::set_cell(
                label_row * TEXT_COLUMNS + start_column + offset,
                character,
                LABEL_FOREGROUNDS[band],
                // Retain the gradient background already assigned above.
                gradient_color(band, start_column + offset),
            );
        }
    }

    // Show all 256 font slots across the first two rows, 128 glyphs per row.
    // Center the glyph run in the 160-column display; use white on RGB565 blue.
    for row in 0..2 {
        for column in 0..TEXT_COLUMNS {
            text::set_cell(row * TEXT_COLUMNS + column, b' ', 0xFFFF, 0x001F);
        }
        for index in 0..128 {
            text::set_cell(
                row * TEXT_COLUMNS + 16 + index,
                (row * 128 + index) as u8,
                0xFFFF,
                0x001F,
            );
        }
    }

    // Show a placeholder only when the optional CPU measurement is enabled.
    #[cfg(feature = "cpu-measurement")]
    for (offset, character) in b"CPU ---%".iter().copied().enumerate() {
        text::set_cell(4 * TEXT_COLUMNS + offset, character, 0xFFFF, 0x0000);
    }
}

// Reconstruct the same band color used by the full-width gradient. This lets
// label cells retain their original gradient backgrounds after setting text.
fn gradient_color(band: usize, column: usize) -> u16 {
    let level = column as u32;
    let maximum = (TEXT_COLUMNS - 1) as u32;
    let red = if matches!(band, 0 | 3 | 5 | 6) { level * 31 / maximum } else { 0 };
    let green = if matches!(band, 1 | 3 | 4 | 6) { level * 63 / maximum } else { 0 };
    let blue = if matches!(band, 2 | 4 | 5 | 6) { level * 31 / maximum } else { 0 };
    ((red << 11) | (green << 5) | blue) as u16
}

/// Alternative diagnostic: display all 256 RGB332 palette entries as RGB565 bars.
/// This is intentionally not called by `init()`; select it when testing color conversion.
#[allow(dead_code)]
pub fn init_palette_test() {
    const GROUP_CELLS: usize = 19;
    const LABEL_CELLS: usize = 8;
    const BAR_CELLS: usize = 8;
    const LEFT_MARGIN: usize = 1;
    const TEXT_BG: u16 = 0x0010;

    for index in 0..256usize {
        let row = index / 8;
        let group = index % 8;
        let first = row * TEXT_COLUMNS + LEFT_MARGIN + group * GROUP_CELLS;

        // Expand RGB332 channels to the native RGB565 channel widths.
        let red3 = ((index >> 5) & 0x07) as u32;
        let green3 = ((index >> 2) & 0x07) as u32;
        let blue2 = (index & 0x03) as u32;
        let red5 = red3 * 31 / 7;
        let green6 = green3 * 63 / 7;
        let blue5 = blue2 * 31 / 3;
        let color = ((red5 << 11) | (green6 << 5) | blue5) as u16;

        // Each 19-character field is: |, eight binary digits, |,
        // eight lower-half block characters, |.
        for border in [0, 9, 18] {
            text::set_cell(first + border, b'|', 0x7BEF, TEXT_BG);
        }

        for bit in 0..LABEL_CELLS {
            let character = if index & (1 << (7 - bit)) != 0 { b'1' } else { b'0' };
            text::set_cell(first + 1 + bit, character, 0xFFFF, TEXT_BG);
        }

        for offset in 0..BAR_CELLS {
            text::set_cell(first + 10 + offset, 127, color, TEXT_BG);
        }
    }
}

/*
 * Previous font/line-number demo, retained for reference:
 * - Filled each row with sequential character codes.
 * - Replaced the first four cells with a decimal row number.
 * - Displayed "RTC --:--:--" on row zero.
 */
