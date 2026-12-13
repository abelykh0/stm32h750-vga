//! Minimal fixed-buffer editor for the root dvk3.ini file.

use crate::{dvk_disk, ps2_keyboard, text};

const CAPACITY: usize = 1024;
const FG: u32 = 0xFFFFFF;
const BG: u32 = 0x0000BD;
const INFO_BG: u32 = 0x000000;
const VIEW_COLUMNS: usize = 80;
const VIEW_ROWS: usize = 24;
const VIEW_LEFT: usize = (text::TEXT_COLUMNS - VIEW_COLUMNS) / 2;
const VIEW_TOP: usize = (text::TEXT_ROWS - (VIEW_ROWS + 2)) / 2 + 1;

/// Edit dvk3.ini. Returns true only when F10 saved successfully.
/// Escape exits without writing; both paths return to the caller for a guest restart.
pub(crate) fn run() -> bool {
    let mut buffer = [0u8; CAPACITY];
    let mut length = match dvk_disk::read_settings_text(&mut buffer) {
        Ok(n) => n,
        Err(_) => {
            let default = b"[storage]\r\nMY0=MY80_System.DSK\r\nMY1=MIX_SC_KCGD_MY.DSK\r\nMY2=MY2.DSK\r\nMY3=MY3.DSK\r\nDW=rt11-dw.dsk\r\nBOOT=MY0\r\n\r\n[system]\r\nBAUD=9600\r\nCPU=8000000\r\n";
            buffer[..default.len()].copy_from_slice(default);
            default.len()
        }
    };
    let mut cursor = length;
    let mut saved = false;
    draw(&buffer[..length], cursor, saved);
    loop {
        let Some(key) = ps2_keyboard::take_key_event() else {
            core::hint::spin_loop();
            continue;
        };
        match key {
            ps2_keyboard::KEY_ESCAPE => {
                clear_header();
                return false;
            }
            ps2_keyboard::KEY_SAVE => {
                if dvk_disk::write_settings_text(&buffer[..length]).is_ok() {
                    saved = true;
                    draw(&buffer[..length], cursor, saved);
                    clear_instructions();
                    return true;
                }
                saved = false;
            }
            ps2_keyboard::KEY_LEFT => cursor = cursor.saturating_sub(1),
            ps2_keyboard::KEY_RIGHT => cursor = (cursor + 1).min(length),
            ps2_keyboard::KEY_FIND => cursor = line_start(&buffer, cursor),
            ps2_keyboard::KEY_SELECT => cursor = line_end(&buffer, length, cursor),
            ps2_keyboard::KEY_UP => cursor = move_vertical(&buffer, length, cursor, false),
            ps2_keyboard::KEY_DOWN => cursor = move_vertical(&buffer, length, cursor, true),
            ps2_keyboard::KEY_ENTER => insert(&mut buffer, &mut length, &mut cursor, b'\n'),
            0x08 | 0x7F => {
                if cursor > 0 {
                    cursor -= 1;
                    remove(&mut buffer, &mut length, cursor);
                }
            }
            ps2_keyboard::KEY_REMOVE => remove(&mut buffer, &mut length, cursor),
            byte if byte <= 0x7E && byte >= 0x20 => insert(&mut buffer, &mut length, &mut cursor, byte as u8),
            _ => {}
        }
        draw(&buffer[..length], cursor, saved);
    }
}

fn line_start(buffer: &[u8; CAPACITY], cursor: usize) -> usize {
    let mut pos = cursor.min(CAPACITY);
    while pos > 0 && buffer[pos - 1] != b'\n' { pos -= 1; }
    pos
}

fn line_end(buffer: &[u8; CAPACITY], length: usize, cursor: usize) -> usize {
    let mut pos = cursor.min(length);
    while pos < length && buffer[pos] != b'\n' { pos += 1; }
    pos
}

fn move_vertical(buffer: &[u8; CAPACITY], length: usize, cursor: usize, down: bool) -> usize {
    let start = line_start(buffer, cursor);
    let column = cursor - start;
    if down {
        let end = line_end(buffer, length, cursor);
        if end == length { return cursor; }
        let next_start = end + 1;
        let next_end = line_end(buffer, length, next_start);
        next_start + column.min(next_end - next_start)
    } else {
        if start == 0 { return cursor; }
        let previous_end = start - 1;
        let mut previous_start = previous_end;
        while previous_start > 0 && buffer[previous_start - 1] != b'\n' { previous_start -= 1; }
        previous_start + column.min(previous_end - previous_start)
    }
}

fn insert(buffer: &mut [u8; CAPACITY], length: &mut usize, cursor: &mut usize, byte: u8) {
    if *length >= CAPACITY { return; }
    buffer.copy_within(*cursor..*length, *cursor + 1);
    buffer[*cursor] = byte;
    *cursor += 1;
    *length += 1;
}

fn remove(buffer: &mut [u8; CAPACITY], length: &mut usize, cursor: usize) {
    if cursor >= *length { return; }
    buffer.copy_within(cursor + 1..*length, cursor);
    *length -= 1;
}

const FILE_NAME_ROW: usize = 4; // Screen row 5.
const INSTRUCTION_TOP: usize = 5; // Screen rows 6-8.

fn draw_header() {
    let file_name = b"dvk3.ini";
    for col in 0..VIEW_COLUMNS {
        let byte = file_name.get(col).copied().unwrap_or(b' ');
        text::set_cell(FILE_NAME_ROW * text::TEXT_COLUMNS + VIEW_LEFT + col, byte, FG, INFO_BG);
    }

    let lines: [&[u8]; 3] = [
        b"Arrows: move cursor    Home/End: line start/end    Enter: insert newline",
        b"Backspace/Delete: erase    F10: save settings and restart guest",
        b"Esc: discard changes and return",
    ];
    for (row, line) in lines.iter().enumerate() {
        for col in 0..VIEW_COLUMNS {
            let byte = line.get(col).copied().unwrap_or(b' ');
            text::set_cell((INSTRUCTION_TOP + row) * text::TEXT_COLUMNS + VIEW_LEFT + col, byte, FG, INFO_BG);
        }
    }
}

fn clear_header() {
    for row in FILE_NAME_ROW..INSTRUCTION_TOP + 3 {
        for col in 0..VIEW_COLUMNS {
            text::set_cell(row * text::TEXT_COLUMNS + VIEW_LEFT + col, b' ', FG, INFO_BG);
        }
    }
}

fn draw(bytes: &[u8], cursor: usize, _saved: bool) {
    draw_header();

    // The complete 80x24 monitor interior is available to the file editor.
    for row in 0..VIEW_ROWS {
        for col in 0..VIEW_COLUMNS {
            text::set_cell((VIEW_TOP + row) * text::TEXT_COLUMNS + VIEW_LEFT + col, b' ', FG, BG);
        }
    }

    let mut row = 0usize;
    let mut col = 0usize;
    let mut cursor_drawn = false;
    for (index, byte) in bytes.iter().copied().enumerate() {
        if index == cursor && (byte == b'\n' || byte == b'\r') {
            if row < VIEW_ROWS && col < VIEW_COLUMNS {
                text::set_cell((VIEW_TOP + row) * text::TEXT_COLUMNS + VIEW_LEFT + col, b' ', BG, FG);
                cursor_drawn = true;
            }
        }
        if byte == b'\n' {
            row += 1;
            col = 0;
        } else if byte != b'\r' {
            let (fg, bg) = if index == cursor {
                cursor_drawn = true;
                (BG, FG)
            } else {
                (FG, BG)
            };
            if row < VIEW_ROWS && col < VIEW_COLUMNS {
                text::set_cell((VIEW_TOP + row) * text::TEXT_COLUMNS + VIEW_LEFT + col, byte, fg, bg);
            }
            col += 1;
            if col >= VIEW_COLUMNS {
                row += 1;
                col = 0;
            }
        }
    }
    if !cursor_drawn && cursor == bytes.len() && row < VIEW_ROWS && col < VIEW_COLUMNS {
        text::set_cell((VIEW_TOP + row) * text::TEXT_COLUMNS + VIEW_LEFT + col, b' ', BG, FG);
    }
}
