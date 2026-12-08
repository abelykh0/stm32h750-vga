//! Native 15IE-00-013 and VT52-compatible scope terminal protocol used by RT-11.
//!
//! The terminal occupies a centered 80x24 viewport in the existing 160x45
//! text grid, surrounded by a one-cell pseudo-graphic frame. It writes directly
//! through the shared text-cell API and allocates no heap memory.

use crate::text::{self, TEXT_COLUMNS};

const COLS: usize = 80;
const ROWS: usize = 24;
const LEFT: usize = (text::TEXT_COLUMNS - (COLS + 2)) / 2;
const TOP: usize = (text::TEXT_ROWS - (ROWS + 2)) / 2;
const FG: u16 = 0xFFFF;
const BG: u16 = 0x0000;
const BORDER_FG: u16 = 0x07FF;

// The font's private box-drawing slots: horizontal, vertical, and four corners.
const HORIZONTAL: u8 = 0x01;
const VERTICAL: u8 = 0x02;
const TOP_LEFT: u8 = 0x03;
const TOP_RIGHT: u8 = 0x04;
const BOTTOM_LEFT: u8 = 0x05;
const BOTTOM_RIGHT: u8 = 0x06;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TerminalMode {
    Native15Ie,
    Vt52,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParserState {
    Normal,
    Escape,
    AddressRow,
    AddressColumn { row: usize },
}

/// Parser and cursor state for one emulated DVK terminal.
pub struct Terminal {
    row: usize,
    col: usize,
    parser: ParserState,
    mode: TerminalMode,
    cursor_drawn: bool,
    cursor_visible: bool,
    cursor_saved: text::TextCell,
    output_trace: [u8; 128],
    output_trace_head: usize,
    output_trace_len: usize,
}

impl Terminal {
    /// Create a terminal with its display cleared and cursor at home.
    pub fn new() -> Self {
        let mut terminal = Self {
            row: 0,
            col: 0,
            parser: ParserState::Normal,
            // Preserve the previously working VT52 startup behavior.
            // Applications can switch to native 15IE with ESC E.
            mode: TerminalMode::Vt52,
            cursor_drawn: false,
            cursor_visible: true,
            cursor_saved: text::TextCell { character: b' ', foreground: FG, background: BG },
            output_trace: [0; 128],
            output_trace_head: 0,
            output_trace_len: 0,
        };
        terminal.draw_frame();
        terminal.clear_and_home();
        terminal.draw_cursor();
        terminal
    }

    /// Feed a byte from the emulated console output register.
    #[inline]
    pub fn write_byte(&mut self, byte: u8) {
        self.output_trace[self.output_trace_head] = byte;
        self.output_trace_head = (self.output_trace_head + 1) % self.output_trace.len();
        self.output_trace_len = (self.output_trace_len + 1).min(self.output_trace.len());
        self.erase_cursor();
        match self.parser {
            ParserState::AddressRow => {
                self.parser = ParserState::AddressColumn {
                    row: decode_coordinate(byte, ROWS),
                };
            }
            ParserState::AddressColumn { row } => {
                self.parser = ParserState::Normal;
                let col = decode_coordinate(byte, COLS);
                if row < ROWS && col < COLS {
                    self.row = row;
                    self.col = col;
                }
            }
            ParserState::Escape => {
                self.parser = ParserState::Normal;
                self.process_escape(byte);
            }
            ParserState::Normal => self.process_normal(byte),
        }
        self.draw_cursor();
    }

    /// Feed a sequence of bytes without resetting parser state between calls.
    #[inline]
    pub fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_byte(byte);
        }
    }

    /// Return the current zero-based cursor position.
    #[inline]
    pub fn cursor(&self) -> (usize, usize) {
        (self.row, self.col)
    }

    /// Number of bytes currently retained in the rolling output trace.
    #[inline]
    pub fn output_trace_len(&self) -> usize { self.output_trace_len }

    /// Return a captured byte by age, where zero is the newest byte.
    #[inline]
    pub fn output_trace_byte(&self, age: usize) -> u8 {
        if age >= self.output_trace_len { return 0; }
        let index = (self.output_trace_head + self.output_trace.len() - 1 - age) % self.output_trace.len();
        self.output_trace[index]
    }

    fn erase_cursor(&mut self) {
        if self.cursor_drawn {
            let index = (TOP + 1 + self.row) * TEXT_COLUMNS + LEFT + 1 + self.col;
            text::set_cell(index, self.cursor_saved.character, self.cursor_saved.foreground, self.cursor_saved.background);
            self.cursor_drawn = false;
        }
    }

    fn draw_cursor(&mut self) {
        if !self.cursor_visible || self.cursor_drawn { return; }
        let index = (TOP + 1 + self.row) * TEXT_COLUMNS + LEFT + 1 + self.col;
        self.cursor_saved = text::cell_at(index);
        text::set_cell(index, self.cursor_saved.character, self.cursor_saved.background, self.cursor_saved.foreground);
        self.cursor_drawn = true;
    }

    fn process_normal(&mut self, byte: u8) {
        match self.mode {
            TerminalMode::Native15Ie => self.process_native_15ie(byte),
            TerminalMode::Vt52 => self.process_vt52(byte),
        }
    }

    /// Process the native 15IE-00-013 command set.
    ///
    /// Control-code values are the byte values emitted on the serial link;
    /// the original terminal firmware documents them using octal literals.
    fn process_native_15ie(&mut self, byte: u8) {
        match byte {
            0x08 => {
                self.row = 0;
                self.col = 0;
            } // Home
            0x0B => self.erase_to_end_of_line(),
            0x0C => self.clear_and_home(),
            0x12 => self.scroll_up(),
            0x13 => self.insert_character(),
            0x14 => self.delete_character(),
            0x15 => {
                self.col = 0;
                if self.row + 1 < ROWS {
                    self.row += 1;
                }
            } // Beginning of next line
            0x16 => self.scroll_down(),
            0x17 => self.mode = TerminalMode::Vt52,
            0x19 => self.col = (self.col + 1).min(COLS - 1),
            0x1A => self.col = self.col.saturating_sub(1),
            0x1C => self.row = self.row.saturating_sub(1),
            0x1D => self.row = (self.row + 1).min(ROWS - 1),
            0x20..=0x7E => self.put_character(byte),
            _ => {} // Other native controls are not needed by XONIX yet.
        }
    }

    /// Process the subset of DEC VT52 commands used by RT-11 and applications.
    fn process_vt52(&mut self, byte: u8) {
        match byte {
            0x07 => {
                // BEL is recognized. Audio output is a separate target service
                // and is not connected in this display-only terminal module.
            }
            0x08 => self.col = self.col.saturating_sub(1), // BS
            0x09 => self.col = (((self.col / 8) + 1) * 8).min(COLS - 1), // HT
            0x0A => self.line_feed(), // LF
            0x0C => self.clear_and_home(), // FF
            0x0D => self.col = 0, // CR
            0x18 | 0x1F => {} // CAN / US
            0x1B => self.parser = ParserState::Escape,
            0x20..=0x7E => self.put_character(byte),
            _ => {}
        }
    }

    /// Process the command byte following ESC in VT52-compatible scope mode.
    fn process_escape(&mut self, byte: u8) {
        match byte {
            b'A' => self.row = self.row.saturating_sub(1),
            b'B' => self.row = (self.row + 1).min(ROWS - 1),
            b'C' => self.col = (self.col + 1).min(COLS - 1),
            b'D' => self.col = self.col.saturating_sub(1),
            b'E' => self.mode = TerminalMode::Native15Ie,
            b'H' => {
                self.row = 0;
                self.col = 0;
            }
            b'J' => self.erase_to_end_of_screen(),
            b'K' => self.erase_to_end_of_line(),
            b'Y' => self.parser = ParserState::AddressRow,
            b'e' => self.cursor_visible = true,  // VT52 cursor on
            b'f' => self.cursor_visible = false, // VT52 cursor off
            _ => {}
        }
    }

    fn put_character(&mut self, byte: u8) {
        self.set_cell(self.row, self.col, byte);
        if self.col + 1 < COLS {
            self.col += 1;
        } else {
            self.col = 0;
            self.line_feed();
        }
    }

    fn line_feed(&mut self) {
        if self.row + 1 < ROWS {
            self.row += 1;
            return;
        }
        self.scroll_up();
        self.row = ROWS - 1;
    }

    /// Scroll the 80x24 viewport upward by one row.
    fn scroll_up(&self) {
        for row in 1..ROWS {
            for col in 0..COLS {
                let source = text::cell_at((TOP + 1 + row) * TEXT_COLUMNS + LEFT + 1 + col);
                text::set_cell(
                    (TOP + row) * TEXT_COLUMNS + LEFT + 1 + col,
                    source.character,
                    source.foreground,
                    source.background,
                );
            }
        }
        self.clear_row(ROWS - 1);
    }

    /// Scroll the 80x24 viewport downward by one row.
    fn scroll_down(&self) {
        for row in (0..ROWS - 1).rev() {
            for col in 0..COLS {
                let source = text::cell_at((TOP + 1 + row) * TEXT_COLUMNS + LEFT + 1 + col);
                text::set_cell(
                    (TOP + 2 + row) * TEXT_COLUMNS + LEFT + 1 + col,
                    source.character,
                    source.foreground,
                    source.background,
                );
            }
        }
        self.clear_row(0);
    }

    /// Insert a blank at the cursor, shifting the remainder of the row right.
    fn insert_character(&self) {
        for col in (self.col..COLS - 1).rev() {
            let source = text::cell_at((TOP + 1 + self.row) * TEXT_COLUMNS + LEFT + 1 + col);
            text::set_cell(
                (TOP + 1 + self.row) * TEXT_COLUMNS + LEFT + 2 + col,
                source.character,
                source.foreground,
                source.background,
            );
        }
        self.set_cell(self.row, self.col, b' ');
    }

    /// Delete the character at the cursor, shifting the remainder left.
    fn delete_character(&self) {
        for col in self.col..COLS - 1 {
            let source = text::cell_at((TOP + 1 + self.row) * TEXT_COLUMNS + LEFT + 2 + col);
            text::set_cell(
                (TOP + 1 + self.row) * TEXT_COLUMNS + LEFT + 1 + col,
                source.character,
                source.foreground,
                source.background,
            );
        }
        self.set_cell(self.row, COLS - 1, b' ');
    }

    /// Draw a centered 80x24 terminal window with a one-cell pseudo-graphic border.
    fn draw_frame(&self) {
        let right = LEFT + COLS + 1;
        let bottom = TOP + ROWS + 1;
        self.set_frame_cell(TOP, LEFT, TOP_LEFT);
        self.set_frame_cell(TOP, right, TOP_RIGHT);
        self.set_frame_cell(bottom, LEFT, BOTTOM_LEFT);
        self.set_frame_cell(bottom, right, BOTTOM_RIGHT);

        for col in (LEFT + 1)..right {
            self.set_frame_cell(TOP, col, HORIZONTAL);
            self.set_frame_cell(bottom, col, HORIZONTAL);
        }
        for row in (TOP + 1)..bottom {
            self.set_frame_cell(row, LEFT, VERTICAL);
            self.set_frame_cell(row, right, VERTICAL);
        }
    }

    #[inline]
    fn set_frame_cell(&self, row: usize, col: usize, character: u8) {
        text::set_cell(
            row * TEXT_COLUMNS + col,
            character,
            BORDER_FG,
            BG,
        );
    }

    fn clear_and_home(&mut self) {
        for row in 0..ROWS {
            self.clear_row(row);
        }
        self.row = 0;
        self.col = 0;
    }

    fn erase_to_end_of_line(&self) {
        for col in self.col..COLS {
            self.set_cell(self.row, col, b' ');
        }
    }

    fn erase_to_end_of_screen(&self) {
        self.erase_to_end_of_line();
        for row in (self.row + 1)..ROWS {
            self.clear_row(row);
        }
    }

    #[inline]
    fn clear_row(&self, row: usize) {
        for col in 0..COLS {
            self.set_cell(row, col, b' ');
        }
    }

    #[inline]
    fn set_cell(&self, row: usize, col: usize, character: u8) {
        text::set_cell(
            (TOP + 1 + row) * TEXT_COLUMNS + LEFT + 1 + col,
            character,
            FG,
            BG,
        );
    }
}

impl Default for Terminal {
    fn default() -> Self {
        Self::new()
    }
}

#[inline]
fn decode_coordinate(byte: u8, limit: usize) -> usize {
    let coordinate = byte as usize;
    if coordinate < 32 {
        limit
    } else {
        coordinate - 32
    }
}
