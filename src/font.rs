//! Minimal 8x8 bitmap glyphs rendered at 2x horizontal and 3x vertical scale.
//! The first diagnostic font intentionally contains only the characters used
//! by the "STM32H750" test string.

const TEXT: &[u8] = b"STM32H750";
// 120 columns x 45 rows: one 16x24 glyph cell per text-grid cell.
// Place this text on stripe row 2 (y = 2 * 24).
const TEXT_X: usize = 64;
const TEXT_Y: usize = 48;
const GLYPH_WIDTH: usize = 16;
const GLYPH_HEIGHT: usize = 24;
const GLYPH_ADVANCE: usize = 16;

const WHITE: u16 = 0xFFFF;

fn glyph_rows(ch: u8) -> [u8; 8] {
    match ch {
        b'S' => [0x00, 0x3C, 0x42, 0x40, 0x3C, 0x02, 0x42, 0x3C],
        b'T' => [0x00, 0x7E, 0x18, 0x18, 0x18, 0x18, 0x18, 0x18],
        b'M' => [0x00, 0x42, 0x66, 0x5A, 0x5A, 0x42, 0x42, 0x42],
        b'3' => [0x00, 0x3C, 0x42, 0x02, 0x1C, 0x02, 0x42, 0x3C],
        b'2' => [0x00, 0x3C, 0x42, 0x02, 0x0C, 0x30, 0x40, 0x7E],
        b'H' => [0x00, 0x42, 0x42, 0x42, 0x7E, 0x42, 0x42, 0x42],
        b'7' => [0x00, 0x7E, 0x02, 0x04, 0x08, 0x10, 0x10, 0x10],
        b'5' => [0x00, 0x7E, 0x40, 0x40, 0x7C, 0x02, 0x42, 0x3C],
        b'0' => [0x00, 0x3C, 0x42, 0x46, 0x4A, 0x52, 0x42, 0x3C],
        _ => [0; 8],
    }
}

/// Draw the portion of the diagnostic text that intersects one 24-line stripe.
///
/// The caller has already filled the stripe with its background color. Only
/// foreground glyph pixels are written, so the stripe color remains visible.
pub fn draw_stripe(buffer: *mut u16, stripe_index: u16) {
    let stripe_y = stripe_index as usize * 24;
    let stripe_end = stripe_y + 24;
    let text_end = TEXT_Y + GLYPH_HEIGHT;

    if stripe_y >= text_end || stripe_end <= TEXT_Y {
        return;
    }

    let visible_start = core::cmp::max(stripe_y, TEXT_Y);
    let visible_end = core::cmp::min(stripe_end, text_end);

    for (glyph_index, &ch) in TEXT.iter().enumerate() {
        let rows = glyph_rows(ch);
        let glyph_x = TEXT_X + glyph_index * GLYPH_ADVANCE;

        for y in visible_start..visible_end {
            let source_y = (y - TEXT_Y) / 3;
            let bits = rows[source_y];
            let local_y = y - stripe_y;

            for x in 0..GLYPH_WIDTH {
                let source_x = x / 2;
                if bits & (0x80 >> source_x) != 0 {
                    let pixel = local_y * 1920 + glyph_x + x;
                    unsafe { buffer.add(pixel).write(WHITE) };
                }
            }
        }
    }
}
