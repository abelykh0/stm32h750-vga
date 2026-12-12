//! Text-cell storage and status-field updates for the VGA text grid.

pub const CELL_WIDTH: usize = 12;
pub const CELL_HEIGHT: usize = 24;
pub const TEXT_COLUMNS: usize = 160;
pub const TEXT_ROWS: usize = 45;

const CELL_COUNT: usize = TEXT_COLUMNS * TEXT_ROWS;
const EMPTY_CHARACTER: u16 = b' ' as u16;
const EMPTY_FOREGROUND: u16 = 0xFFFF;
const EMPTY_BACKGROUND: u16 = 0x0000;
const EMPTY_ATTRIBUTES: u32 = ((EMPTY_FOREGROUND as u32) << 16) | EMPTY_BACKGROUND as u32;

/// A transient snapshot returned to the renderer.
#[derive(Clone, Copy)]
#[repr(C)]
pub(crate) struct TextCell {
    pub(crate) character: u16,
    pub(crate) foreground: u16,
    pub(crate) background: u16,
}

// Glyph codes and packed color attributes use separate, naturally aligned arrays.
// The upper halfword is foreground RGB565; the lower halfword is background.
#[unsafe(link_section = ".axisram")]
static mut TEXT: [u16; CELL_COUNT] = [EMPTY_CHARACTER; CELL_COUNT];

#[unsafe(link_section = ".axisram")]
static mut ATTRIBUTES: [u32; CELL_COUNT] = [EMPTY_ATTRIBUTES; CELL_COUNT];

/// Clear the text grid before the selected screen content is initialized.
pub fn init() {
    let text = unsafe { &mut *core::ptr::addr_of_mut!(TEXT) };
    let attributes = unsafe { &mut *core::ptr::addr_of_mut!(ATTRIBUTES) };
    text.fill(EMPTY_CHARACTER);
    attributes.fill(EMPTY_ATTRIBUTES);
}

/// Set one text cell. Intended for startup/demo setup and individual status fields.
#[inline]
pub(crate) fn set_cell(index: usize, character: u8, foreground: u16, background: u16) {
    if index >= CELL_COUNT {
        return;
    }
    let packed = ((foreground as u32) << 16) | background as u32;
    unsafe {
        core::ptr::addr_of_mut!(TEXT).cast::<u16>().add(index).write(character as u16);
        core::ptr::addr_of_mut!(ATTRIBUTES).cast::<u32>().add(index).write(packed);
    }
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
    let text = unsafe { &mut *core::ptr::addr_of_mut!(TEXT) };
    let attributes = unsafe { &mut *core::ptr::addr_of_mut!(ATTRIBUTES) };
    let start = 4 * TEXT_COLUMNS;
    for (offset, character) in b"CPU ".iter().copied().chain(digits).chain(core::iter::once(b'%')).enumerate() {
        text[start + offset] = character as u16;
        attributes[start + offset] = 0xFFFF_0000;
    }
}

/// Update the eight-character HH:MM:SS clock in the upper-right header.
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
        attributes[index] = 0xAD55_0862;
    }
}

/// Read one cell for DMA command preparation.
#[inline(always)]
pub(crate) fn cell_at(index: usize) -> TextCell {
    unsafe {
        let packed = core::ptr::addr_of!(ATTRIBUTES).cast::<u32>().add(index).read();
        TextCell {
            character: core::ptr::addr_of!(TEXT).cast::<u16>().add(index).read(),
            foreground: (packed >> 16) as u16,
            background: packed as u16,
        }
    }
}

/// Read the initial cell colors used to configure the fixed-format glyph pipeline.
pub(crate) fn initial_colors() -> (u16, u16) {
    unsafe {
        let packed = core::ptr::addr_of!(ATTRIBUTES).cast::<u32>().read();
        ((packed >> 16) as u16, packed as u16)
    }
}
