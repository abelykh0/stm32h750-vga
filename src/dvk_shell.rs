//! Host workstation shell UI, separate from the emulated guest terminal.
//!
//! Owns the background, host header/footer, and STORAGE/SYSTEM/KEYBOARD panels.
//! The guest terminal parser and 80x24 viewport live in dvk_terminal.rs.

use crate::text::{self, TEXT_COLUMNS};

const COLS: usize = 80;
const ROWS: usize = 24;
const LEFT: usize = (text::TEXT_COLUMNS - (COLS + 2)) / 2;
const TOP: usize = (text::TEXT_ROWS - (ROWS + 2)) / 2;
const SHELL_BG: u16 = 0x0862;
const OUTER_BG: u16 = 0x0017;
const PANEL_BG: u16 = 0x10A3;
const GREEN_BRIGHT: u16 = 0x06C0;
const TEXT_MUTED: u16 = 0xAD55;
const FILE_NAME_FG: u16 = 0xBFFF;
const ACCENT: u16 = 0x5DDF;
const STATUS_RO: u16 = 0xFDC0;
const STATUS_RW: u16 = 0x7FDF;

const HORIZONTAL: u8 = 0x01;
const VERTICAL: u8 = 0x02;
const TOP_LEFT: u8 = 0x1E;
const TOP_RIGHT: u8 = 0x1F;
const BOTTOM_LEFT: u8 = 0x07;
const BOTTOM_RIGHT: u8 = 0x08;

const fn windows1251_len(value: &str) -> usize {
    let bytes = value.as_bytes();
    let mut index = 0;
    let mut length = 0;
    while index < bytes.len() {
        let first = bytes[index];
        index += if first < 0x80 { 1 } else if first & 0xE0 == 0xC0 { 2 } else if first & 0xF0 == 0xE0 { 3 } else { 4 };
        length += 1;
    }
    length
}

const fn unicode_to_windows1251(codepoint: u32) -> u8 {
    match codepoint {
        0x0000..=0x007F => codepoint as u8,
        0x0401 => 0xA8,
        0x0451 => 0xB8,
        0x0410..=0x042F => (codepoint - 0x0410 + 0xC0) as u8,
        0x0430..=0x044F => (codepoint - 0x0430 + 0xE0) as u8,
        _ => b'?',
    }
}

const fn encode_windows1251<const N: usize>(value: &str) -> [u8; N] {
    let bytes = value.as_bytes();
    let mut output = [0; N];
    let mut input_index = 0;
    let mut output_index = 0;
    while input_index < bytes.len() {
        let first = bytes[input_index];
        let (codepoint, width) = if first < 0x80 {
            (first as u32, 1)
        } else if first & 0xE0 == 0xC0 {
            ((((first & 0x1F) as u32) << 6) | (bytes[input_index + 1] & 0x3F) as u32, 2)
        } else if first & 0xF0 == 0xE0 {
            (
                (((first & 0x0F) as u32) << 12)
                    | (((bytes[input_index + 1] & 0x3F) as u32) << 6)
                    | (bytes[input_index + 2] & 0x3F) as u32,
                3,
            )
        } else {
            (
                (((first & 0x07) as u32) << 18)
                    | (((bytes[input_index + 1] & 0x3F) as u32) << 12)
                    | (((bytes[input_index + 2] & 0x3F) as u32) << 6)
                    | (bytes[input_index + 3] & 0x3F) as u32,
                4,
            )
        };
        output[output_index] = unicode_to_windows1251(codepoint);
        input_index += width;
        output_index += 1;
    }
    output
}

macro_rules! win1251 {
    ($value:literal) => {{
        const LENGTH: usize = windows1251_len($value);
        const BYTES: [u8; LENGTH] = encode_windows1251::<LENGTH>($value);
        &BYTES
    }};
}

/// Draw the host shell once, before constructing the guest terminal viewport.
pub(crate) fn draw(images: Option<&crate::dvk_disk::DiskImages>) {
    draw_shell_background();
    draw_outer_frame();
    draw_header();
    draw_storage_panel(images);
    draw_system_panel(false);
    draw_keyboard_panel();
    draw_host_footer();
}

/// Refresh the four KMD slots after storage state changes.
pub(crate) fn draw_disk_status(images: Option<&crate::dvk_disk::DiskImages>) {
    draw_storage_panel(images);
}

/// Refresh the host's RUS/LAT indicator from the guest terminal's current mode.
pub(crate) fn set_keyboard_layout(russian: bool) {
    let row = TOP + 15 + 7;
    draw_text(row, 12, b"LAYOUT:", TEXT_MUTED, PANEL_BG);
    let layout = if russian { win1251!("РУС") } else { win1251!("ЛАТ") };
    draw_text(row, 20, layout, GREEN_BRIGHT, PANEL_BG);
}

fn draw_storage_panel(images: Option<&crate::dvk_disk::DiskImages>) {
    const COLUMN: usize = 4;
    draw_block(2, TOP + 1, 34, 14, ACCENT, PANEL_BG);
    draw_text(TOP + 1, COLUMN - 1, b" STORAGE / KMD ", ACCENT, SHELL_BG);
    draw_text(TOP + 4, COLUMN, b"IMAGE", TEXT_MUTED, PANEL_BG);
    draw_text(TOP + 4, COLUMN + 25, b"MODE", TEXT_MUTED, PANEL_BG);

    for unit in 0..4u8 {
        let row = TOP + 6 + unit as usize * 2;
        let mut name_buffer = [b' '; 18];
        let mut mode: &[u8] = b"EMPTY";
        if let Some((name, read_only)) = images.and_then(|disk| disk.image_status(unit)) {
            let bytes = name.as_bytes();
            let count = bytes.len().min(name_buffer.len());
            name_buffer[..count].copy_from_slice(&bytes[..count]);
            mode = if read_only { b"RO" } else { b"RW" };
        }
        let prefix: &[u8] = match unit {
            0 => b"MY0: ",
            1 => b"MY1: ",
            2 => b"MY2: ",
            _ => b"MY3: ",
        };
        draw_text(row, COLUMN, prefix, ACCENT, PANEL_BG);
        let name_color = if mode == b"EMPTY" { TEXT_MUTED } else { FILE_NAME_FG };
        draw_text(row, COLUMN + 5, &name_buffer, name_color, PANEL_BG);
        let mode_color = match mode {
            b"RO" => STATUS_RO,
            b"RW" => STATUS_RW,
            _ => TEXT_MUTED,
        };
        let mut mode_field = [b' '; 5];
        mode_field[..mode.len()].copy_from_slice(mode);
        draw_text(row, COLUMN + 25, &mode_field, mode_color, PANEL_BG);
    }
}

fn draw_system_panel(russian: bool) {
    const COLUMN: usize = 4;
    let top = TOP + 15;
    draw_block(2, top, 34, 14, ACCENT, PANEL_BG);
    draw_text(top + 1, COLUMN - 1, b" SYSTEM ", ACCENT, SHELL_BG);

    draw_text(top + 3, COLUMN, b"BAUD:", TEXT_MUTED, PANEL_BG);
    let mut baud = [b' '; 5];
    let mut value = crate::dvk_qbus::TERMINAL_BAUD_RATE;
    for index in (0..5).rev() {
        baud[index] = b'0' + (value % 10) as u8;
        value /= 10;
    }
    draw_text(top + 3, COLUMN + 6, &baud, GREEN_BRIGHT, PANEL_BG);

    draw_text(top + 5, COLUMN, b"CPU:", TEXT_MUTED, PANEL_BG);
    let mhz = crate::dvk_cpu::CPU_FREQUENCY_HZ / 1_000_000;
    let mut digits = [b' '; 3];
    let mut value = mhz;
    for index in (0..3).rev() {
        digits[index] = b'0' + (value % 10) as u8;
        value /= 10;
    }
    draw_text(top + 5, COLUMN + 6, &digits, GREEN_BRIGHT, PANEL_BG);
    draw_text(top + 5, COLUMN + 10, b"MHz", TEXT_MUTED, PANEL_BG);
    draw_text(top + 7, COLUMN, b"LAYOUT:", TEXT_MUTED, PANEL_BG);
    set_keyboard_layout(russian);
}

fn draw_keyboard_panel() {
    let right_left = LEFT + COLS + 5;
    let right_width = text::TEXT_COLUMNS - 2 - right_left;
    draw_block(right_left, TOP + 1, right_width, 28, ACCENT, PANEL_BG);

    let column = right_left + 3;
    draw_text(TOP + 1, right_left + 2, b" KEYBOARD ", ACCENT, SHELL_BG);
    draw_text(TOP + 3, column, b"HOST", GREEN_BRIGHT, PANEL_BG);
    draw_text(TOP + 5, column, win1251!("СБРОС  BOX"), FILE_NAME_FG, PANEL_BG);
    draw_text(TOP + 6, column, b"SETTINGS  F2", FILE_NAME_FG, PANEL_BG);

    for col in (right_left + 2)..(right_left + right_width - 1) {
        draw_text(TOP + 8, col, &[HORIZONTAL], ACCENT, PANEL_BG);
    }
    draw_text(TOP + 9, column, b"GUEST", GREEN_BRIGHT, PANEL_BG);

    const LINES: [&[u8]; 12] = [
        win1251!("РУС   Left Win"),
        win1251!("ЛАТ   Menu"),
        win1251!("ПС    F10"),
        win1251!("АР1   F3"),
        win1251!("АР2   Alt"),
        win1251!("ESC   Esc"),
        win1251!("СТОП  F12"),
        win1251!("ГТ    Tab"),
        win1251!("С1    F4"),
        win1251!("СУ    Ctrl"),
        win1251!("ПРЕД КАДР  PgUp"),
        win1251!("СЛЕД КАДР  PgDn"),
    ];
    for (line, bytes) in LINES.iter().enumerate() {
        draw_text(TOP + 11 + line, column, bytes, FILE_NAME_FG, PANEL_BG);
    }
}

fn draw_shell_background() {
    for index in 0..(text::TEXT_COLUMNS * text::TEXT_ROWS) {
        let cell = text::cell_at(index);
        text::set_cell(index, cell.character as u8, cell.foreground, SHELL_BG);
    }
}

fn draw_outer_frame() {
    let right = text::TEXT_COLUMNS - 1;
    let bottom = text::TEXT_ROWS - 1;
    for col in 0..text::TEXT_COLUMNS {
        text::set_cell(col, b' ', 0xFFFF, OUTER_BG);
        text::set_cell(bottom * TEXT_COLUMNS + col, b' ', 0xFFFF, OUTER_BG);
    }
    for row in 1..bottom {
        text::set_cell(row * TEXT_COLUMNS, b' ', 0xFFFF, OUTER_BG);
        text::set_cell(row * TEXT_COLUMNS + right, b' ', 0xFFFF, OUTER_BG);
    }
}

fn draw_host_footer() {
    const FOOTER_LEFT: usize = 22;
    const FOOTER_TOP: usize = 40;
    const FOOTER_WIDTH: usize = 116;
    draw_block(FOOTER_LEFT, FOOTER_TOP, FOOTER_WIDTH, 3, ACCENT, PANEL_BG);
    draw_text(
        FOOTER_TOP + 1,
        52,
        b"STM32H750  |  480 MHz  |  1 MB RAM  |  1920x1080 @ 60 Hz",
        FILE_NAME_FG,
        PANEL_BG,
    );
}

fn draw_header() {
    draw_text(1, 2, win1251!("ДВК-3  /  PDP-11 WORKSTATION"), GREEN_BRIGHT, SHELL_BG);
    draw_text(1, 114, win1251!("КМ1801ВМ2 CPU 8 MHz 56 KB RAM"), TEXT_MUTED, SHELL_BG);
    draw_text(40, 2, b"----------------------------------------------------------------", ACCENT, SHELL_BG);
    draw_text(40, 2, b"STM32H750  /  LOCAL CONSOLE", TEXT_MUTED, SHELL_BG);
    draw_text(42, 2, b"BOX  RESET  |  F2  SETTINGS", ACCENT, SHELL_BG);
    draw_text(42, 119, b"DVK TERMINAL", TEXT_MUTED, SHELL_BG);
    for row in (TOP + 1)..=(TOP + ROWS) {
        text::set_cell(row * TEXT_COLUMNS + LEFT - 2, b'|', ACCENT, SHELL_BG);
        text::set_cell(row * TEXT_COLUMNS + LEFT + COLS + 3, b'|', ACCENT, SHELL_BG);
    }
}

/// Draw a filled rectangular block with a one-cell pseudo-graphic border.
/// The interior is filled with spaces using `background`; the border uses
/// the supplied foreground color and the shell background.
fn draw_block(left: usize, top: usize, width: usize, height: usize, border: u16, background: u16) {
    if width < 2 || height < 2 {
        return;
    }
    for row in top + 1..top + height - 1 {
        for column in left + 1..left + width - 1 {
            text::set_cell(row * TEXT_COLUMNS + column, b' ', TEXT_MUTED, background);
        }
    }

    let right = left + width - 1;
    let bottom = top + height - 1;
    draw_text(top, left, &[TOP_LEFT], border, SHELL_BG);
    draw_text(top, right, &[TOP_RIGHT], border, SHELL_BG);
    draw_text(bottom, left, &[BOTTOM_LEFT], border, SHELL_BG);
    draw_text(bottom, right, &[BOTTOM_RIGHT], border, SHELL_BG);
    for column in left + 1..right {
        draw_text(top, column, &[HORIZONTAL], border, SHELL_BG);
        draw_text(bottom, column, &[HORIZONTAL], border, SHELL_BG);
    }
    for row in top + 1..bottom {
        draw_text(row, left, &[VERTICAL], border, SHELL_BG);
        draw_text(row, right, &[VERTICAL], border, SHELL_BG);
    }
}

fn draw_text(row: usize, column: usize, bytes: &[u8], foreground: u16, background: u16) {
    for (offset, byte) in bytes.iter().copied().enumerate() {
        text::set_cell(row * TEXT_COLUMNS + column + offset, byte, foreground, background);
    }
}
