//! Text-cell storage and status-field updates for the VGA text grid.

pub const CELL_WIDTH: usize = 12;
pub const CELL_HEIGHT: usize = 24;
pub const TEXT_COLUMNS: usize = 160;
pub const TEXT_ROWS: usize = 45;

const CELL_COUNT: usize = TEXT_COLUMNS * TEXT_ROWS;

// One status line immediately above the centered 80x24 guest monitor.
const ERROR_ROW: usize = (TEXT_ROWS - 26) / 2 - 1;
const ERROR_COLUMN: usize = (TEXT_COLUMNS - 82) / 2 + 1;
const ERROR_WIDTH: usize = 80;
const EMPTY_CHARACTER: u16 = b' ' as u16;
const EMPTY_FOREGROUND: u32 = 0xFFFFFF;
const EMPTY_BACKGROUND: u32 = 0x000000;
const EMPTY_ATTRIBUTES: u64 = ((EMPTY_FOREGROUND as u64) << 32) | EMPTY_BACKGROUND as u64;

/// A transient snapshot returned to the renderer.
#[derive(Clone, Copy)]
#[repr(C)]
pub(crate) struct TextCell {
    pub(crate) character: u16,
    pub(crate) foreground: u32,
    pub(crate) background: u32,
}

// Glyph codes and packed color attributes use separate, naturally aligned arrays.
// The upper word is foreground RGB888; the lower word is background.
#[unsafe(link_section = ".axisram")]
static mut TEXT: [u16; CELL_COUNT] = [EMPTY_CHARACTER; CELL_COUNT];

#[unsafe(link_section = ".axisram")]
static mut ATTRIBUTES: [u64; CELL_COUNT] = [EMPTY_ATTRIBUTES; CELL_COUNT];

/// Clear the text grid before the selected screen content is initialized.
pub fn init() {
    let text = unsafe { &mut *core::ptr::addr_of_mut!(TEXT) };
    let attributes = unsafe { &mut *core::ptr::addr_of_mut!(ATTRIBUTES) };
    text.fill(EMPTY_CHARACTER);
    attributes.fill(EMPTY_ATTRIBUTES);
}

/// Set one text cell. Intended for startup/demo setup and individual status fields.
#[inline]
pub(crate) fn set_cell(index: usize, character: u8, foreground: u32, background: u32) {
    if index >= CELL_COUNT {
        return;
    }
    let packed = ((foreground as u64) << 32) | background as u64;
    unsafe {
        core::ptr::addr_of_mut!(TEXT).cast::<u16>().add(index).write(character as u16);
        core::ptr::addr_of_mut!(ATTRIBUTES).cast::<u64>().add(index).write(packed);
    }
}

/// Update the eight-character HH:MM:SS clock in the upper-right header.
#[unsafe(link_section = ".itcm")]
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

    let text = unsafe { &mut *core::ptr::addr_of_mut!(TEXT) };
    let attributes = unsafe { &mut *core::ptr::addr_of_mut!(ATTRIBUTES) };
    for (offset, character) in time.into_iter().enumerate() {
        let index = 1 * TEXT_COLUMNS + 150 + offset;
        text[index] = character as u16;
        attributes[index] = 0x00AD_AAAD_0008_0C10;
    }
}

/// Read one cell for DMA command preparation.
#[inline(always)]
#[unsafe(link_section = ".itcm")]
pub(crate) fn cell_at(index: usize) -> TextCell {
    unsafe {
        let packed = core::ptr::addr_of!(ATTRIBUTES).cast::<u64>().add(index).read();
        TextCell {
            character: core::ptr::addr_of!(TEXT).cast::<u16>().add(index).read(),
            foreground: (packed >> 32) as u32,
            background: packed as u32,
        }
    }
}

/// Read the initial cell colors used to configure the fixed-format glyph pipeline.
#[unsafe(link_section = ".itcm")]
pub(crate) fn initial_colors() -> (u32, u32) {
    unsafe {
        let packed = core::ptr::addr_of!(ATTRIBUTES).cast::<u64>().read();
        ((packed >> 32) as u32, packed as u32)
    }
}

/// Display a transient error on the line immediately above the guest monitor.
pub(crate) fn show_error_message(message: &[u8]) {
    clear_error_message();
    for (offset, character) in message.iter().copied().take(ERROR_WIDTH).enumerate() {
        set_cell(
            ERROR_ROW * TEXT_COLUMNS + ERROR_COLUMN + offset,
            character,
            0xFF0000,
            0x101418,
        );
    }
}

/// Clear the transient error line when the guest is restarted.
pub(crate) fn clear_error_message() {
    for column in 0..ERROR_WIDTH {
        set_cell(
            ERROR_ROW * TEXT_COLUMNS + ERROR_COLUMN + column,
            b' ',
            0xFFFFFF,
            0x101418,
        );
    }
}

/// Display the sampled CPU-free percentage in white on black at the start of row 4.
#[cfg(feature = "cpu-measurement")]
#[unsafe(link_section = ".itcm")]
pub fn set_cpu_free_percent(hundredths: u16) {
    let value = hundredths.min(10_000);
    let integer = value / 100;
    let fraction = value % 100;
    let digits = [
        b'0' + (integer / 100) as u8,
        b'0' + ((integer / 10) % 10) as u8,
        b'0' + (integer % 10) as u8,
        b'.',
        b'0' + (fraction / 10) as u8,
        b'0' + (fraction % 10) as u8,
    ];
    let text = unsafe { &mut *core::ptr::addr_of_mut!(TEXT) };
    let attributes = unsafe { &mut *core::ptr::addr_of_mut!(ATTRIBUTES) };
    let start = 4 * TEXT_COLUMNS;
    for (offset, character) in b"CPU FREE ".iter().copied().chain(digits).chain(core::iter::once(b'%')).enumerate() {
        text[start + offset] = character as u16;
        attributes[start + offset] = 0x00FF_FFFF_0000_0000;
    }
}
