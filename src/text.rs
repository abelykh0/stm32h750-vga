//! Text-cell storage and status-field updates for the VGA text grid.

pub const CELL_WIDTH: usize = 12;
pub const CELL_HEIGHT: usize = 24;
pub const TEXT_COLUMNS: usize = 160;
pub const TEXT_ROWS: usize = 45;

const CELL_COUNT: usize = TEXT_COLUMNS * TEXT_ROWS;
const EMPTY_CHARACTER: u8 = b' ';
const EMPTY_FOREGROUND: u16 = 0xFFFF;
const EMPTY_BACKGROUND: u16 = 0x0000;

/// A transient snapshot returned to the renderer; backing storage is SoA.
#[derive(Clone, Copy)]
#[repr(C)]
pub(crate) struct TextCell {
    pub(crate) character: u8,
    pub(crate) foreground: u16,
    pub(crate) background: u16,
}

// Keep character bytes and color attributes in independent contiguous arrays.
// This avoids loading color data when terminal operations touch only text.
#[unsafe(link_section = ".axisram")]
static mut CHARACTERS: [u8; CELL_COUNT] = [EMPTY_CHARACTER; CELL_COUNT];

#[unsafe(link_section = ".axisram")]
static mut FOREGROUNDS: [u16; CELL_COUNT] = [EMPTY_FOREGROUND; CELL_COUNT];

#[unsafe(link_section = ".axisram")]
static mut BACKGROUNDS: [u16; CELL_COUNT] = [EMPTY_BACKGROUND; CELL_COUNT];

/// Clear the text grid before the selected screen content is initialized.
pub fn init() {
    let characters = unsafe { &mut *core::ptr::addr_of_mut!(CHARACTERS) };
    let foregrounds = unsafe { &mut *core::ptr::addr_of_mut!(FOREGROUNDS) };
    let backgrounds = unsafe { &mut *core::ptr::addr_of_mut!(BACKGROUNDS) };
    characters.fill(EMPTY_CHARACTER);
    foregrounds.fill(EMPTY_FOREGROUND);
    backgrounds.fill(EMPTY_BACKGROUND);
}

/// Set one text cell. Intended for startup/demo setup and individual status fields.
#[inline]
pub(crate) fn set_cell(index: usize, character: u8, foreground: u16, background: u16) {
    if index >= CELL_COUNT {
        return;
    }
    unsafe {
        core::ptr::addr_of_mut!(CHARACTERS).cast::<u8>().add(index).write(character);
        core::ptr::addr_of_mut!(FOREGROUNDS).cast::<u16>().add(index).write(foreground);
        core::ptr::addr_of_mut!(BACKGROUNDS).cast::<u16>().add(index).write(background);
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
    let characters = unsafe { &mut *core::ptr::addr_of_mut!(CHARACTERS) };
    let foregrounds = unsafe { &mut *core::ptr::addr_of_mut!(FOREGROUNDS) };
    let backgrounds = unsafe { &mut *core::ptr::addr_of_mut!(BACKGROUNDS) };
    let start = 4 * TEXT_COLUMNS;
    for (offset, character) in b"CPU ".iter().copied().chain(digits).chain(core::iter::once(b'%')).enumerate() {
        characters[start + offset] = character;
        foregrounds[start + offset] = 0xFFFF;
        backgrounds[start + offset] = 0x0000;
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

    let characters = unsafe { &mut *core::ptr::addr_of_mut!(CHARACTERS) };
    let foregrounds = unsafe { &mut *core::ptr::addr_of_mut!(FOREGROUNDS) };
    let backgrounds = unsafe { &mut *core::ptr::addr_of_mut!(BACKGROUNDS) };
    for (offset, character) in time.into_iter().enumerate() {
        let index = 1 * TEXT_COLUMNS + 148 + offset;
        characters[index] = character;
        foregrounds[index] = 0xAD55;
        backgrounds[index] = 0x0862;
    }
}

/// Read one cell for DMA command preparation.
#[inline(always)]
pub(crate) fn cell_at(index: usize) -> TextCell {
    unsafe {
        TextCell {
            character: core::ptr::addr_of!(CHARACTERS).cast::<u8>().add(index).read(),
            foreground: core::ptr::addr_of!(FOREGROUNDS).cast::<u16>().add(index).read(),
            background: core::ptr::addr_of!(BACKGROUNDS).cast::<u16>().add(index).read(),
        }
    }
}

/// Read the initial cell colors used to configure the fixed-format glyph pipeline.
pub(crate) fn initial_colors() -> (u16, u16) {
    unsafe {
        (
            core::ptr::addr_of!(FOREGROUNDS).cast::<u16>().read(),
            core::ptr::addr_of!(BACKGROUNDS).cast::<u16>().read(),
        )
    }
}
