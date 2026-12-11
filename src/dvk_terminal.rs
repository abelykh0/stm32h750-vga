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
const DEFAULT_FG: u16 = 0x06C0; // Bright phosphor green (~RGB 0,219,0)
const GREEN_DIM: u16 = 0x03C0; // ~RGB 0,121,0
const GREEN_NORMAL: u16 = 0x0560; // ~RGB 0,174,0
const GREEN_BRIGHT: u16 = 0x06C0; // ~RGB 0,219,0
const BG: u16 = 0x0000;
const BORDER_FG: u16 = GREEN_NORMAL;
const CURSOR_HOLDOFF_FRAMES: u32 = 10; // 10 frames at 60 Hz ~= 167 ms
const CURSOR_PHASE_FRAMES: u32 = 10; // 10 visible + 10 hidden frames ~= 333 ms per cycle
// Read-only emulated terminal line-speed setting, displayed in the right margin.

// The font's private box-drawing slots: horizontal, vertical, and four corners.
const HORIZONTAL: u8 = 0x01;
const VERTICAL: u8 = 0x02;
const TOP_LEFT: u8 = 0x03;
const TOP_RIGHT: u8 = 0x04;
const BOTTOM_LEFT: u8 = 0x05;
const BOTTOM_RIGHT: u8 = 0x06;
// Private text-cell token; renderer expands it to a ROM-style solid block.
// It is not a Windows-1251 code point and never changes font encoding.
const SOLID_BLOCK_CELL: u8 = 0x07;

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
    NativeEscape,
    Csi { private: bool, parameters: [u16; 4], count: u8 },
    StringIgnore,
    StringEscape,
}

/// Parser and cursor state for one emulated DVK terminal.
pub struct Terminal {
    row: usize,
    col: usize,
    parser: ParserState,
    mode: TerminalMode,
    cursor_visible: bool,
    cursor_phase_visible: bool,
    cursor_activity_frame: u32,
    // KOI-7 SO/SI selects the Russian N1 or Latin N0 output set.
    koi7_russian: bool,
    foreground: u16,
    unknown_escape: [u8; 4],
    unknown_escape_len: usize,
    first_row_bytes: [u8; 80],
    first_row_len: usize,
    first_row_complete: bool,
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
            cursor_visible: true,
            cursor_phase_visible: true,
            cursor_activity_frame: crate::renderer::display_frame_count()
                .wrapping_sub(CURSOR_HOLDOFF_FRAMES),
            koi7_russian: false,
            foreground: DEFAULT_FG,
            unknown_escape: [0; 4],
            unknown_escape_len: 0,
            first_row_bytes: [0; 80],
            first_row_len: 0,
            first_row_complete: false,
        };
        terminal.draw_frame();
        terminal.clear_and_home();
        terminal.draw_keyboard_legend();
        terminal.update_cursor_overlay();
        terminal
    }

    /// Draw the configured KMD images in the left margin, outside the guest viewport.
    pub(crate) fn draw_disk_status(
        &self,
        images: Option<&crate::dvk_disk::DiskImages>,
    ) {
        let column = 2;
        let heading_row = TOP + 2;
        for (offset, byte) in b"KMD DISKS".iter().copied().enumerate() {
            text::set_cell(
                heading_row * TEXT_COLUMNS + column + offset,
                byte,
                GREEN_BRIGHT,
                BG,
            );
        }

        for unit in 0..2u8 {
            let row = TOP + 3 + unit as usize;
            let mut offset = 0usize;
            let mut write = |bytes: &[u8], color: u16| {
                for byte in bytes.iter().copied() {
                    text::set_cell(
                        row * TEXT_COLUMNS + column + offset,
                        byte,
                        color,
                        BG,
                    );
                    offset += 1;
                }
            };

            write(if unit == 0 { b"MY0: " } else { b"MY1: " }, GREEN_NORMAL);
            if let Some((name, read_only)) = images.and_then(|disk| disk.image_status(unit)) {
                write(name.as_bytes(), GREEN_DIM);
                write(if read_only { b" RO" } else { b" RW" }, GREEN_BRIGHT);
            } else {
                write(b"--", GREEN_DIM);
            }
        }
    }

    /// Feed a byte from the emulated console output register.
    #[inline]
    pub fn write_byte(&mut self, byte: u8) {
        self.capture_first_row_byte(byte);
        // Any received byte restarts the approximate terminal cursor holdoff.
        self.cursor_activity_frame = crate::renderer::display_frame_count();
        self.cursor_phase_visible = false;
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
            ParserState::NativeEscape => {
                self.parser = ParserState::Normal;
                match byte {
                    b'0' => self.cursor_visible = false, // 15IE: hide cursor
                    b'1' => self.cursor_visible = true,  // 15IE: show cursor
                    b'e' => self.cursor_visible = true,  // Legacy compatibility
                    b'f' => self.cursor_visible = false, // Legacy compatibility
                    b'[' => self.parser = ParserState::Csi { private: false, parameters: [0; 4], count: 0 },
                    b'^' => self.parser = ParserState::StringIgnore, // PM: ignore string through ST
                    _ => self.capture_unknown_escape(byte),
                }
            }
            ParserState::StringIgnore => {
                match byte {
                    0x1B => self.parser = ParserState::StringEscape,
                    0x9C => self.parser = ParserState::Normal,
                    _ => {}
                }
            }
            ParserState::StringEscape => {
                self.parser = if byte == b'\\' { ParserState::Normal } else { ParserState::StringIgnore };
            }
            ParserState::Csi { private, mut parameters, mut count } => {
                match byte {
                    b'?' if !private && count == 0 && parameters[0] == 0 => {
                        self.parser = ParserState::Csi { private: true, parameters, count };
                    }
                    b'0'..=b'9' => {
                        let index = (count as usize).min(parameters.len() - 1);
                        parameters[index] = parameters[index]
                            .saturating_mul(10)
                            .saturating_add((byte - b'0') as u16);
                        self.parser = ParserState::Csi { private, parameters, count };
                    }
                    b';' if !private => {
                        count = (count + 1).min((parameters.len() - 1) as u8);
                        self.parser = ParserState::Csi { private, parameters, count };
                    }
                    b'l' | b'h' => {
                        self.parser = ParserState::Normal;
                        if private && parameters[0] == 25 {
                            self.cursor_visible = byte == b'h';
                        }
                    }
                    b'm' if !private => {
                        self.parser = ParserState::Normal;
                        self.process_sgr(&parameters[..=count as usize]);
                    }
                    0x40..=0x7E => self.parser = ParserState::Normal,
                    _ => self.parser = ParserState::Normal,
                }
            }
            ParserState::Normal => {
                self.process_normal(byte)
            },
        }
        self.update_cursor_overlay();
    }

    /// Advance the input-reset cursor blink phase from the display frame count.
    /// Ten 60 Hz frames approximate the original 160 ms interval.
    #[inline]
    pub fn poll(&mut self) {
        let frames = crate::renderer::display_frame_count()
            .wrapping_sub(self.cursor_activity_frame);
        let phase_visible = frames >= CURSOR_HOLDOFF_FRAMES
            && (((frames - CURSOR_HOLDOFF_FRAMES) / CURSOR_PHASE_FRAMES) & 1) == 0;
        if phase_visible != self.cursor_phase_visible {
            self.cursor_phase_visible = phase_visible;
            self.update_cursor_overlay();
        }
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

    /// Report whether guest output has selected native 15IE compatibility.
    #[inline]
    pub fn is_native_15ie(&self) -> bool {
        self.mode == TerminalMode::Native15Ie
    }

    /// Report the active KOI-7 alphabet selected by received SO/SI bytes.
    /// The 15IE keyboard uses this same echoed terminal state for input.
    #[inline]
    pub fn is_koi7_russian(&self) -> bool {
        self.koi7_russian
    }

    pub fn diagnostic_unknown_escape_byte(&self, index: usize) -> u8 {
        if index < self.unknown_escape_len { self.unknown_escape[index] } else { 0 }
    }
    pub fn diagnostic_unknown_escape_len(&self) -> usize { self.unknown_escape_len }

    /// Return a byte from the first guest-output line, captured before parsing.
    pub fn diagnostic_first_row_byte(&self, index: usize) -> u8 {
        if index < self.first_row_len { self.first_row_bytes[index] } else { 0 }
    }

    pub fn diagnostic_first_row_len(&self) -> usize { self.first_row_len }

    /// Apply ANSI Select Graphic Rendition attributes using three
    /// phosphor-green intensity levels.
    fn process_sgr(&mut self, parameters: &[u16]) {
        let mut level = self.foreground;
        let mut intensity_explicit = false;
        for &parameter in parameters {
            match parameter {
                0 | 39 => {
                    level = DEFAULT_FG;
                    intensity_explicit = true;
                }
                1 => {
                    level = GREEN_BRIGHT;
                    intensity_explicit = true;
                }
                2 => {
                    level = GREEN_DIM;
                    intensity_explicit = true;
                }
                22 => {
                    level = GREEN_NORMAL;
                    intensity_explicit = true;
                }
                32 if !intensity_explicit => level = GREEN_NORMAL,
                90 if !intensity_explicit => level = GREEN_DIM,
                92 if !intensity_explicit => level = GREEN_BRIGHT,
                _ => {}
            }
        }
        self.foreground = level;
    }

    fn capture_first_row_byte(&mut self, byte: u8) {
        if self.first_row_complete { return; }

        // Ignore only the boot banner's leading CR/LF. After the first
        // non-newline byte, retain the next 80 raw bytes, including any
        // embedded control codes such as SO/SI.
        if self.first_row_len == 0 && (byte == 0x0D || byte == 0x0A) {
            return;
        }

        if self.first_row_len < self.first_row_bytes.len() {
            self.first_row_bytes[self.first_row_len] = byte;
            self.first_row_len += 1;
        }
        if self.first_row_len == self.first_row_bytes.len() {
            self.first_row_complete = true;
        }
    }

    fn capture_unknown_escape(&mut self, command: u8) {
        self.unknown_escape = [0; 4];
        self.unknown_escape[0] = 0x1B;
        self.unknown_escape[1] = command;
        self.unknown_escape_len = 2;
    }

    fn update_cursor_overlay(&self) {
        crate::renderer::set_cursor_overlay(
            (TOP + 1 + self.row) as u16,
            (LEFT + 1 + self.col) as u16,
            self.cursor_visible && self.cursor_phase_visible,
        );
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
            0x09 => self.col = (((self.col / 8) + 1) * 8).min(COLS - 1), // HT / TAB
            0x0B => self.erase_to_end_of_line(),
            0x0C => self.clear_and_home(),
            0x0E => self.koi7_russian = true,  // SO: select KOI-7 N1
            0x0F => self.koi7_russian = false, // SI: select KOI-7 N0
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
            0x1B => self.parser = ParserState::NativeEscape,
            0x19 => self.col = (self.col + 1).min(COLS - 1),
            0x1A => self.col = self.col.saturating_sub(1),
            0x1C => self.row = self.row.saturating_sub(1),
            0x1D => self.row = (self.row + 1).min(ROWS - 1),
            0x20..=0x7F => self.put_character(byte),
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
            0x0E => self.koi7_russian = true,  // SO: select KOI-7 N1
            0x0F => self.koi7_russian = false, // SI: select KOI-7 N0
            0x18 | 0x1F => {} // CAN / US
            0x1B => self.parser = ParserState::Escape,
            0x20..=0x7F => self.put_character(byte),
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
            b'?' | b'.' => self.cursor_visible = false, // KGD native: hide cursor
            b'@' | b',' => self.cursor_visible = true,  // KGD native: show cursor
            b'[' => self.parser = ParserState::Csi { private: false, parameters: [0; 4], count: 0 },
            b'^' => self.parser = ParserState::StringIgnore, // PM: ignore string through ST
            b'e' => self.cursor_visible = true,  // VT52 compatibility
            b'f' => self.cursor_visible = false, // VT52 compatibility
            _ => self.capture_unknown_escape(byte),
        }
    }

    fn put_character(&mut self, byte: u8) {
        // The renderer's glyph table is indexed by Windows-1251, while the
        // guest terminal stream is KOI-7. Translate only at the display edge.
        let character = if byte == 0x7F {
            SOLID_BLOCK_CELL
        } else {
            koi7_to_font_byte(byte, self.koi7_russian)
        };
        self.set_cell(self.row, self.col, character);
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
    /// Keep a compact physical-key mapping outside the guest's 80x24 viewport.
    /// The right margin is reserved for host controls and is never touched by
    /// terminal scrolling or guest erase commands.
    fn draw_keyboard_legend(&self) {
        // CP1251 labels keep the host-key hints in the terminal's Cyrillic font.
        // A dash means that the corresponding physical terminal key is not emulated.
        const LINES: [&[u8]; 12] = [
            b"\xCA\xCB\xC0\xC2\xC8\xD8\xC8",
            b"",
            b"\xD0\xD3\xD1  Left Win",
            b"\xCB\xC0\xD2  Menu",
            b"\xCF\xD1   F10",
            b"\xC0\xD0\x31  F3",
            b"\xC0\xD0\x32  Alt",
            b"ESC     Esc",
            b"\xD1\xD2\xCE\xCF  F12",
            b"\xC3\xD2   Tab",
            b"\xD1\x31  F4",
            b"\xD1\xD3  Ctrl",
        ];
        let column = LEFT + COLS + 8;
        let first_row = TOP + 3;
        for (line, bytes) in LINES.iter().enumerate() {
            for (offset, byte) in bytes.iter().copied().enumerate() {
                text::set_cell(
                    (first_row + line) * TEXT_COLUMNS + column + offset,
                    byte,
                    if line == 0 { GREEN_BRIGHT } else { GREEN_DIM },
                    BG,
                );
            }
        }

        // Keep the line-speed setting below the keyboard legend for now.
        let baud_label = b"BAUD:";
        for (offset, byte) in baud_label.iter().copied().enumerate() {
            text::set_cell(
                (first_row + LINES.len() + 1) * TEXT_COLUMNS + column + offset,
                byte,
                GREEN_NORMAL,
                BG,
            );
        }
        let mut divisor = 1000;
        let mut value = crate::dvk_qbus::TERMINAL_BAUD_RATE;
        let mut offset = baud_label.len() + 1;
        while divisor != 0 {
            let digit = ((value / divisor) % 10) as u8;
            text::set_cell(
                (first_row + LINES.len() + 1) * TEXT_COLUMNS + column + offset,
                b'0' + digit,
                GREEN_BRIGHT,
                BG,
            );
            value %= divisor;
            divisor /= 10;
            offset += 1;
        }
    }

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
            self.foreground,
            BG,
        );
    }
}

/// Convert a printable KOI-7 byte into the Windows-1251 glyph index used by
/// `font_data::GLYPHS_A4`. N0 is ASCII-compatible except for currency/overline;
/// N1 replaces 0x40..0x7E with the phonetic Russian alphabet.
#[inline]
fn koi7_to_font_byte(byte: u8, russian: bool) -> u8 {
    if !russian {
        return match byte {
            0x24 => 0xA4, // KOI-7 N0 currency sign
            0x7E => 0xAF, // KOI-7 N0 overline
            _ => byte,
        };
    }

    const LOWER: [u8; 32] = [
        0xFE, 0xE0, 0xE1, 0xF6, 0xE4, 0xE5, 0xF4, 0xE3,
        0xF5, 0xE8, 0xE9, 0xEA, 0xEB, 0xEC, 0xED, 0xEE,
        0xEF, 0xFF, 0xF0, 0xF1, 0xF2, 0xF3, 0xE6, 0xE2,
        0xFC, 0xFB, 0xE7, 0xF8, 0xFD, 0xF9, 0xF7, 0xFA,
    ];
    const UPPER: [u8; 31] = [
        0xDE, 0xC0, 0xC1, 0xD6, 0xC4, 0xC5, 0xD4, 0xC3,
        0xD5, 0xC8, 0xC9, 0xCA, 0xCB, 0xCC, 0xCD, 0xCE,
        0xCF, 0xDF, 0xD0, 0xD1, 0xD2, 0xD3, 0xC6, 0xC2,
        0xDC, 0xDB, 0xC7, 0xD8, 0xDD, 0xD9, 0xD7,
    ];

    match byte {
        0x40..=0x5F => LOWER[(byte - 0x40) as usize],
        0x60..=0x7E => UPPER[(byte - 0x60) as usize],
        _ => byte,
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
