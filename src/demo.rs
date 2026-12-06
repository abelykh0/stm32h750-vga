//! Diagnostic screen content: RGB565 gradients, palette test, and glyph coverage.
//! This module is separate from the text storage and DMA rendering engine.

use crate::font::{self, TEXT_COLUMNS, TEXT_ROWS};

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
            font::set_cell(row * TEXT_COLUMNS + column, b' ', 0xFFFF, background);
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
            font::set_cell(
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
            font::set_cell(row * TEXT_COLUMNS + column, b' ', 0xFFFF, 0x001F);
        }
        for index in 0..128 {
            font::set_cell(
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
        font::set_cell(4 * TEXT_COLUMNS + offset, character, 0xFFFF, 0x0000);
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

/*
 * Retained palette-test implementation notes:
 *
 * Original 256-color RGB332 palette test:
 * - 8 columns × 32 rows.
 * - Each entry displayed its 8-bit binary index and a color bar.
 * - RGB332 channels were expanded to RGB565:
 *     red5 = red3 * 31 / 7
 *     green6 = green3 * 63 / 7
 *     blue5 = blue2 * 31 / 3
 * - Each 19-cell field used vertical bars, eight binary digits, and eight
 *   lower-half block glyphs (character 127).
 *
 * Previous font/line-number demo:
 * - Filled each row with sequential character codes.
 * - Replaced the first four cells with a decimal row number.
 * - Displayed "RTC --:--:--" on row zero.
 *
 * These test layouts are kept here as reference; the active screen remains
 * the seven RGB565 gradients and the 256-glyph coverage strip.
 */
