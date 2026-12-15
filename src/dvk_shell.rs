//! Host workstation shell UI, separate from the emulated guest terminal.
//!
//! Owns the background, host header/footer, and STORAGE/SYSTEM/KEYBOARD panels.
//! The guest terminal parser and 80x24 viewport live in dvk_terminal.rs.

use crate::text::{self, TEXT_COLUMNS};

const COLS: usize = 80;
const ROWS: usize = 24;
const LEFT: usize = (text::TEXT_COLUMNS - (COLS + 2)) / 2;
const TOP: usize = (text::TEXT_ROWS - (ROWS + 2)) / 2;
const SHELL_BG: u32 = 0x101418;
const OUTER_BG: u32 = 0x0000BD;
const PANEL_BG: u32 = 0x101418;
const INFO_AMBER: u32 = 0xFF7D00;
const TEXT_MUTED: u32 = 0xADAAAD;
const FILE_NAME_FG: u32 = 0xBDFFFF;
const ACCENT: u32 = 0x5ABAFF;
const STATUS_RO: u32 = 0xFFBA00;
const STATUS_RW: u32 = 0x7BFBFF;
const STATUS_BAD: u32 = 0xFF3030;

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
    draw_system_panel();
    draw_keyboard_panel();
    draw_host_footer();
}

static LAST_STRIPE_DISPLAY_CYCLE: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);

/// Update the shell from foreground context, at most once per second.
pub(crate) fn service_stripe_measurement() {
    let now = cortex_m::peripheral::DWT::cycle_count();
    let previous = LAST_STRIPE_DISPLAY_CYCLE.load(core::sync::atomic::Ordering::Relaxed);
    if now.wrapping_sub(previous) < 480_000_000 {
        return;
    }
    LAST_STRIPE_DISPLAY_CYCLE.store(now, core::sync::atomic::Ordering::Relaxed);

    let (minimum, maximum) = crate::dma2d::async_stripe_min_max_cycles();
    if minimum == u32::MAX {
        return;
    }

    let mut line = [b' '; 60];
    let label = b"Stripe total min/max: ";
    line[..label.len()].copy_from_slice(label);
    let mut pos = label.len();
    pos = append_tenths_us(&mut line, pos, minimum);
    line[pos..pos + 3].copy_from_slice(b" / ");
    pos += 3;
    pos = append_tenths_us(&mut line, pos, maximum);
    line[pos..pos + 3].copy_from_slice(b" us");
    pos += 3;
    draw_text(41, 52, &line[..pos], FILE_NAME_FG, PANEL_BG);
}

fn append_tenths_us(line: &mut [u8; 60], mut pos: usize, cycles: u32) -> usize {
    let tenths = cycles / 48;
    let mut value = tenths / 10;
    let mut digits = [b'0'; 10];
    let mut count = 0;
    loop {
        digits[count] = b'0' + (value % 10) as u8;
        count += 1;
        value /= 10;
        if value == 0 || count == digits.len() { break; }
    }
    for index in (0..count).rev() {
        line[pos] = digits[index];
        pos += 1;
    }
    line[pos] = b'.';
    line[pos + 1] = b'0' + (tenths % 10) as u8;
    pos + 2
}

/// Refresh the host's RUS/LAT indicator from the guest terminal's current mode.
pub(crate) fn set_keyboard_layout(russian: bool) {
    let row = TOP + 14 + 7;
    let layout = if russian { win1251!("РУС") } else { win1251!("ЛАТ") };
    draw_text(row, 12, layout, INFO_AMBER, PANEL_BG);
}

fn draw_storage_panel(images: Option<&crate::dvk_disk::DiskImages>) {
    const COLUMN: usize = 4;
    draw_block(2, TOP, 34, 14, ACCENT, PANEL_BG);
    draw_text(TOP, COLUMN - 1, b" STORAGE / KMD + DW ", ACCENT, SHELL_BG);
    draw_text(TOP + 2, COLUMN + 5, b"IMAGE", TEXT_MUTED, PANEL_BG);
    draw_text(TOP + 2, COLUMN + 25, b"MODE", TEXT_MUTED, PANEL_BG);

    let boot_unit = crate::dvk_disk::configured_boot_unit();
    for unit in 0..4u8 {
        let row = TOP + 4 + unit as usize * 2;
        if unit == boot_unit {
            draw_text(row, COLUMN - 1, b">", INFO_AMBER, PANEL_BG);
        }
        let mut name_buffer = [b' '; 18];
        let mut mode: &[u8] = b"EMPTY";
        let mut valid = false;
        if let Some((name, read_only, available)) = images.and_then(|disk| disk.image_status(unit)) {
            valid = available;
            let bytes = name.as_bytes();
            let count = bytes.len().min(name_buffer.len());
            name_buffer[..count].copy_from_slice(&bytes[..count]);
            mode = if !available { b"NA" } else if read_only { b"RO" } else { b"RW" };
        }
        let prefix: &[u8] = match unit {
            0 => b"MY0: ",
            1 => b"MY1: ",
            2 => b"MY2: ",
            _ => b"MY3: ",
        };
        draw_text(row, COLUMN, prefix, ACCENT, PANEL_BG);
        let name_color = if mode == b"EMPTY" { TEXT_MUTED } else if !valid { STATUS_BAD } else { FILE_NAME_FG };
        draw_text(row, COLUMN + 5, &name_buffer, name_color, PANEL_BG);
        let mode_color = match mode {
            b"RO" => STATUS_RO,
            b"RW" => STATUS_RW,
            b"NA" => STATUS_BAD,
            _ => TEXT_MUTED,
        };
        let mut mode_field = [b' '; 5];
        mode_field[..mode.len()].copy_from_slice(mode);
        draw_text(row, COLUMN + 25, &mode_field, mode_color, PANEL_BG);
    }

    // Optional DW hard disk uses its own controller, not a KMD floppy unit.
    let dw_row = TOP + 12;
    if boot_unit == 4 {
        draw_text(dw_row, COLUMN - 1, b">", INFO_AMBER, PANEL_BG);
    }
    draw_text(dw_row, COLUMN, b"DW: ", ACCENT, PANEL_BG);
    let mut dw_name = [b' '; 18];
    let mut dw_mode: &[u8] = b"EMPTY";
    let mut dw_valid = false;
    if let Some((name, read_only, available, _cylinders)) = images.and_then(|disk| disk.dw_image_status()) {
        dw_valid = available;
        let bytes = name.as_bytes();
        let count = bytes.len().min(dw_name.len());
        dw_name[..count].copy_from_slice(&bytes[..count]);
        dw_mode = if !available { b"NA" } else if read_only { b"RO" } else { b"RW" };
    }
    let dw_name_color = if dw_mode == b"EMPTY" { TEXT_MUTED } else if !dw_valid { STATUS_BAD } else { FILE_NAME_FG };
    draw_text(dw_row, COLUMN + 5, &dw_name, dw_name_color, PANEL_BG);
    let mut dw_mode_field = [b' '; 5];
    dw_mode_field[..dw_mode.len()].copy_from_slice(dw_mode);
    let dw_mode_color = match dw_mode {
        b"RO" => STATUS_RO,
        b"RW" => STATUS_RW,
        b"NA" => STATUS_BAD,
        _ => TEXT_MUTED,
    };
    draw_text(dw_row, COLUMN + 25, &dw_mode_field, dw_mode_color, PANEL_BG);


}

fn draw_system_panel() {
    const COLUMN: usize = 4;
    let top = TOP + 14;
    draw_block(2, top, 34, 12, ACCENT, PANEL_BG);
    draw_text(top, COLUMN - 1, b" SYSTEM ", ACCENT, SHELL_BG);

    draw_text(top + 3, COLUMN, b"BAUD:", TEXT_MUTED, PANEL_BG);
    let mut baud = [b' '; 5];
    let mut value = crate::dvk_qbus::terminal_baud_rate();
    for index in (0..5).rev() {
        baud[index] = b'0' + (value % 10) as u8;
        value /= 10;
    }
    draw_text(top + 3, COLUMN + 8, &baud, INFO_AMBER, PANEL_BG);

    draw_text(top + 5, COLUMN, b"CPU:", TEXT_MUTED, PANEL_BG);
    let mhz = crate::dvk_cpu::cpu_frequency_hz() / 1_000_000;
    let mut digits = [b' '; 3];
    let mut value = mhz;
    for index in (0..3).rev() {
        digits[index] = b'0' + (value % 10) as u8;
        value /= 10;
    }
    draw_text(top + 5, COLUMN + 8, &digits, INFO_AMBER, PANEL_BG);
    draw_text(top + 5, COLUMN + 12, b"MHz", TEXT_MUTED, PANEL_BG);
    draw_text(top + 7, COLUMN, b"LAYOUT:", TEXT_MUTED, PANEL_BG);
    draw_text(
        top + 9,
        COLUMN,
        win1251!("КМ1801ВМ2  56 KB RAM"),
        FILE_NAME_FG,
        PANEL_BG,
    );
    set_keyboard_layout(false);
}

fn draw_keyboard_panel() {
    let right_left = LEFT + COLS + 5;
    let right_width = text::TEXT_COLUMNS - 2 - right_left;
    draw_block(right_left, TOP, right_width, 26, ACCENT, PANEL_BG);

    let column = right_left + 3;
    let meaning_column = right_left + 17;
    draw_text(TOP, right_left + 2, b" KEYBOARD ", ACCENT, SHELL_BG);
    draw_text(TOP + 2, column, b"HOST", INFO_AMBER, PANEL_BG);
    const HOST_KEYS: [&[u8]; 2] = [b"F2", b"F5"];
    const HOST_FUNCTIONS: [&[u8]; 2] = [b"Settings", b"Restart"];
    draw_string_column(TOP + 4, column, &HOST_KEYS, 0xBDFFFF, PANEL_BG);
    draw_string_column(TOP + 4, meaning_column, &HOST_FUNCTIONS, 0x7BBEFF, PANEL_BG);

    for col in (right_left + 2)..(right_left + right_width - 1) {
        draw_text(TOP + 7, col, &[HORIZONTAL], ACCENT, PANEL_BG);
    }
    draw_text(TOP + 9, column, b"GUEST", INFO_AMBER, PANEL_BG);
    const KEYS: [&[u8]; 13] = [
        win1251!("РУС"),
        win1251!("ЛАТ"),
        win1251!("ПС"),
        win1251!("АР1"),
        win1251!("АР2"),
        win1251!("ВСТ"),
        win1251!("УДАЛ"),
        win1251!("СТОП"),
        win1251!("ГТ"),
        win1251!("С1"),
        win1251!("СУ"),
        win1251!("ПРЕД КАДР"),
        win1251!("СЛЕД КАДР"),
    ];
    const MEANINGS: [&[u8]; 13] = [
        b"Left Win",
        b"Menu",
        b"F10",
        b"F3",
        b"Alt",
        b"Insert",
        b"Delete",
        b"F12",
        b"Tab",
        b"F4",
        b"Ctrl",
        b"PgUp",
        b"PgDn",
    ];

    // Keep physical PS/2 key names and their guest functions visually distinct.
    draw_string_column(TOP + 11, meaning_column, &KEYS, 0x7BBEFF, PANEL_BG);
    draw_string_column(TOP + 11, column, &MEANINGS, 0xBDFFFF, PANEL_BG);
}

/// Draw a string slice as a vertical column, one entry per text row.
fn draw_string_column(
    top: usize,
    column: usize,
    strings: &[&[u8]],
    foreground: u32,
    background: u32,
) {
    for (row, string) in strings.iter().enumerate() {
        draw_text(top + row, column, string, foreground, background);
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
    // Half-block glyphs blend the blue frame into the shell background.
    for col in 0..text::TEXT_COLUMNS {
        text::set_cell(col, 0x09, OUTER_BG, SHELL_BG);
        text::set_cell(bottom * TEXT_COLUMNS + col, 0x0A, OUTER_BG, SHELL_BG);
    }
    for row in 1..bottom {
        text::set_cell(row * TEXT_COLUMNS, b' ', 0xFFFFFF, OUTER_BG);
        text::set_cell(row * TEXT_COLUMNS + right, b' ', 0xFFFFFF, OUTER_BG);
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
        b"Stripe total min/max: collecting samples",
        FILE_NAME_FG,
        PANEL_BG,
    );
}

fn draw_header() {
    draw_text(1, (text::TEXT_COLUMNS - windows1251_len("ДВК-3  /  PDP-11 WORKSTATION")) / 2, win1251!("ДВК-3  /  PDP-11 WORKSTATION"), TEXT_MUTED, SHELL_BG);
    draw_text(42, 119, b"DVK TERMINAL", TEXT_MUTED, SHELL_BG);
    for row in (TOP + 1)..=(TOP + ROWS) {
        text::set_cell(row * TEXT_COLUMNS + LEFT - 2, b'|', ACCENT, SHELL_BG);
        text::set_cell(row * TEXT_COLUMNS + LEFT + COLS + 3, b'|', ACCENT, SHELL_BG);
    }
}

/// Draw a filled rectangular block with a one-cell pseudo-graphic border.
/// The interior is filled with spaces using `background`; the border uses
/// the supplied foreground color and the shell background.
fn draw_block(left: usize, top: usize, width: usize, height: usize, border: u32, background: u32) {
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

#[unsafe(link_section = ".itcm")]
fn draw_text(row: usize, column: usize, bytes: &[u8], foreground: u32, background: u32) {
    for (offset, byte) in bytes.iter().copied().enumerate() {
        text::set_cell(row * TEXT_COLUMNS + column + offset, byte, foreground, background);
    }
}
