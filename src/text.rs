//! Text-cell storage and status-field updates for the VGA text grid.

pub const CELL_WIDTH: usize = 12;
pub const CELL_HEIGHT: usize = 24;
pub const TEXT_COLUMNS: usize = 160;
pub const TEXT_ROWS: usize = 45;

const CELL_COUNT: usize = TEXT_COLUMNS * TEXT_ROWS;

#[derive(Clone, Copy)]
#[repr(C)]
pub(crate) struct TextCell {
    pub(crate) character: u8,
    pub(crate) foreground: u16,
    pub(crate) background: u16,
}

const EMPTY_CELL: TextCell = TextCell {
    character: b' ',
    foreground: 0xFFFF,
    background: 0x0000,
};

#[unsafe(link_section = ".axisram")]
static mut TEXT_BUFFER: [TextCell; CELL_COUNT] = [EMPTY_CELL; CELL_COUNT];

/// Clear the text grid before the selected screen content is initialized.
pub fn init() {
    let cells = unsafe { &mut *core::ptr::addr_of_mut!(TEXT_BUFFER) };
    for cell in cells.iter_mut() {
        *cell = EMPTY_CELL;
    }
}

/// Initialize a blank text screen with every cell using a solid RGB565 blue background.
/// The demo and file-browser implementations remain available but are not drawn.
pub(crate) fn init_blue_background() {
    let cells = unsafe { &mut *core::ptr::addr_of_mut!(TEXT_BUFFER) };
    for cell in cells.iter_mut() {
        *cell = TextCell {
            character: b' ',
            foreground: 0xFFFF,
            background: 0x001F,
        };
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

/// Change cell colors without touching the characters already in the text buffer.
#[inline]
pub(crate) fn set_row_colors(row: usize, column: usize, width: usize, foreground: u16, background: u16) {
    if row >= TEXT_ROWS { return; }
    let end = column.saturating_add(width).min(TEXT_COLUMNS);
    let cells = unsafe { &mut *core::ptr::addr_of_mut!(TEXT_BUFFER) };
    for cell in &mut cells[row * TEXT_COLUMNS + column.min(TEXT_COLUMNS)..row * TEXT_COLUMNS + end] {
        cell.foreground = foreground;
        cell.background = background;
    }
}

/// Read one cell for DMA command preparation.
#[inline(always)]
pub(crate) fn cell_at(index: usize) -> TextCell {
    let cells = unsafe { &*core::ptr::addr_of!(TEXT_BUFFER) };
    cells[index]
}

/// Read the initial cell colors used to configure the fixed-format glyph pipeline.
pub(crate) fn initial_colors() -> (u16, u16) {
    let cells = unsafe { &*core::ptr::addr_of!(TEXT_BUFFER) };
    (cells[0].foreground, cells[0].background)
}
