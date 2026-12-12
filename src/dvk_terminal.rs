//! Native 15IE-00-013 and VT52-compatible scope terminal protocol used by RT-11.
//!
//! The terminal occupies a centered 80x24 viewport in the existing 160x45
//! text grid, surrounded by a one-cell pseudo-graphic frame. It writes directly
//! through the shared text-cell API and allocates no heap memory.

use crate::text::{self, TEXT_COLUMNS};

/// Count Unicode scalar values in a UTF-8 string literal.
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
        0x0401 => 0xA8, // Ё
        0x0451 => 0xB8, // ё
        0x0410..=0x042F => (codepoint - 0x0410 + 0xC0) as u8, // А..Я
        0x0430..=0x044F => (codepoint - 0x0430 + 0xE0) as u8, // а..я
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
const TOP_LEFT: u8 = 0x1E;
const TOP_RIGHT: u8 = 0x1F;
const BOTTOM_LEFT: u8 = 0x07;
const BOTTOM_RIGHT: u8 = 0x08;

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
    // One shared alphabet state for keyboard input and display encoding.
    koi7_russian: bool,
    foreground: u16,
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
    pub fn write_byte(&mut self, byte: u8) {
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
                    b'0' => self.cursor_visible = false, // ESC 0: hide cursor (15IE)
                    b'1' => self.cursor_visible = true,  // ESC 1: show cursor (15IE)
                    b'A' => self.move_up(),    // ESC A: cursor up (15IE/VT52 movement semantics)
                    b'B' => self.move_down(),  // ESC B: cursor down
                    b'C' => self.move_right(), // ESC C: cursor right
                    b'D' => self.move_left(),  // ESC D: cursor left
                    b'E' => self.mode = TerminalMode::Native15Ie, // ESC E: enter native 15IE mode
                    b'H' => { // ESC H: cursor home
                        self.row = 0;
                        self.col = 0;
                    }
                    b'I' => self.move_up(), // ESC I: cursor up; scroll down at top margin
                    b'J' => self.erase_to_end_of_screen(), // ESC J: erase cursor to end of screen
                    b'K' => self.erase_to_end_of_line(), // ESC K: erase cursor to end of line
                    b'Y' => self.parser = ParserState::AddressRow, // ESC Y: consume row and column address bytes
                    b'e' => self.cursor_visible = true,  // ESC e: show cursor (compatibility)
                    b'f' => self.cursor_visible = false, // ESC f: hide cursor (compatibility)
                    b'[' => self.parser = ParserState::Csi { private: false, parameters: [0; 4], count: 0 }, // ESC [: begin CSI sequence
                    b'^' => self.parser = ParserState::StringIgnore, // ESC ^: ignore PM string through ST
                    b'?' | b'.' => self.cursor_visible = false, // ESC ? / ESC .: hide cursor (KGD)
                    b'@' | b',' => self.cursor_visible = true, // ESC @ / ESC ,: show cursor (KGD)
                    _ => {}, // Unimplemented or unknown ESC command: ignore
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

    /// Report whether guest output has selected native 15IE compatibility.
    #[inline]
    pub fn is_native_15ie(&self) -> bool {
        self.mode == TerminalMode::Native15Ie
    }

    /// Report the shared keyboard and display alphabet.
    #[inline]
    pub fn is_keyboard_russian(&self) -> bool {
        self.koi7_russian
    }

    /// Select the active alphabet for both keyboard input and display output.
    pub(crate) fn set_keyboard_layout(&mut self, russian: bool) {
        self.koi7_russian = russian;
        self.draw_keyboard_layout_indicator();
    }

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

    /// Handle control codes whose behavior is identical in both terminal modes.
    /// Return true when the byte was consumed.
    fn process_common_control(&mut self, byte: u8) -> bool {
        match byte {
            0x09 => self.col = (((self.col / 8) + 1) * 8).min(COLS - 1), // HT / TAB
            0x0A => self.move_down(), // LF
            0x0C => self.clear_and_home(), // FF
            0x0D => self.col = 0, // CR
            0x0E => self.set_keyboard_layout(true),  // SO: select KOI-7 N1
            0x0F => self.set_keyboard_layout(false), // SI: select KOI-7 N0
            _ => return false,
        }
        true
    }

    /// Process the native 15IE-00-013 command set.
    ///
    /// Control-code values are the byte values emitted on the serial link;
    /// the original terminal firmware documents them using octal literals.
    fn process_native_15ie(&mut self, byte: u8) {
        if self.process_common_control(byte) {
            return;
        }
        match byte {
            0x08 => {
                self.row = 0;
                self.col = 0;
            } // Ctrl-H: Home in native 15IE mode
            0x0B => self.erase_to_end_of_line(), // Ctrl-K: erase to end of line
            0x12 => self.scroll_up(), // Ctrl-R: scroll up
            0x13 => self.insert_character(), // Ctrl-S: insert character
            0x14 => self.delete_character(), // Ctrl-T: delete character
            0x15 => {
                self.col = 0;
                self.move_down();
            } // Ctrl-U: CRLF
            0x16 => self.scroll_down(), // Ctrl-V: scroll down
            0x17 => self.mode = TerminalMode::Vt52, // Ctrl-W: switch to VT52
            0x1B => self.parser = ParserState::NativeEscape,
            0x19 => self.move_right(), // Ctrl-Y: right, with wrap
            0x1A => self.move_left(), // Ctrl-Z: VT52-style left
            0x1C => self.move_up(), // Ctrl-\\: up
            0x1D => self.move_down(), // Ctrl-]: down
            0x1F => self.erase_to_end_of_line(), // Ctrl-_: erase to end of line
            0x20..=0x7F => self.put_character(byte),
            _ => {} // Other native controls are not needed by XONIX yet.
        }
    }

    /// Process the subset of DEC VT52 commands used by RT-11 and applications.
    fn process_vt52(&mut self, byte: u8) {
        if self.process_common_control(byte) {
            return;
        }
        match byte {
            0x07 => {
                // BEL is recognized. Audio output is a separate target service
                // and is not connected in this display-only terminal module.
            }
            0x08 => self.move_left(), // BS: left with line wrap
            0x18 | 0x1F => {} // CAN / US
            0x1B => self.parser = ParserState::Escape,
            0x20..=0x7F => self.put_character(byte),
            _ => {}
        }
    }

    /// Process the command byte following ESC in VT52-compatible scope mode.
    fn process_escape(&mut self, byte: u8) {
        match byte {
            b'A' => self.move_up(),    // ESC A: cursor up
            b'B' => self.move_down(),  // ESC B: cursor down
            b'C' => self.move_right(), // ESC C: cursor right
            b'D' => self.move_left(),  // ESC D: cursor left
            b'E' => self.mode = TerminalMode::Native15Ie, // ESC E: enter native 15IE mode
            b'H' => { // ESC H: cursor home
                self.row = 0;
                self.col = 0;
            }
            b'I' => { // ESC I: reverse line feed; scroll down at top margin
                if self.row == 0 {
                    self.scroll_down();
                } else {
                    self.row -= 1;
                }
            }
            b'J' => self.erase_to_end_of_screen(), // ESC J: erase cursor to end of screen
            b'K' => self.erase_to_end_of_line(), // ESC K: erase cursor to end of line
            b'Y' => self.parser = ParserState::AddressRow, // ESC Y: consume row and column address bytes
            b'?' | b'.' => self.cursor_visible = false, // ESC ? / ESC .: hide cursor (KGD)
            b'@' | b',' => self.cursor_visible = true, // ESC @ / ESC ,: show cursor (KGD)
            b'[' => self.parser = ParserState::Csi { private: false, parameters: [0; 4], count: 0 }, // ESC [: begin CSI sequence
            b'^' => self.parser = ParserState::StringIgnore, // ESC ^: ignore PM string through ST
            b'e' => self.cursor_visible = true,  // ESC e: show cursor (compatibility)
            b'f' => self.cursor_visible = false, // ESC f: hide cursor (compatibility)
            _ => {}, // Unimplemented or unknown ESC command: ignore
        }
    }

    fn put_character(&mut self, byte: u8) {
        // The renderer's glyph table is indexed by Windows-1251, while the
        // guest terminal stream is KOI-7. Translate only at the display edge.
        let character = if byte == 0x7F {
            0x7F // DEL is the private solid-block glyph in this terminal.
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
        self.move_down();
    }

    // 15IE movement controls wrap at the viewport edges. The original
    // terminal's roll-enabled behavior scrolls when movement crosses a
    // screen boundary; the embedded terminal models roll as enabled.
    fn move_right(&mut self) {
        if self.col + 1 < COLS {
            self.col += 1;
        } else if self.row + 1 < ROWS {
            self.col = 0;
            self.row += 1;
        } else {
            self.scroll_up();
            self.col = 0;
            self.row = ROWS - 1;
        }
    }

    fn move_left(&mut self) {
        if self.col > 0 {
            self.col -= 1;
        } else if self.row > 0 {
            self.row -= 1;
            self.col = COLS - 1;
        } else {
            self.scroll_down();
            self.row = 0;
            self.col = COLS - 1;
        }
    }

    fn move_up(&mut self) {
        if self.row > 0 {
            self.row -= 1;
        } else {
            self.scroll_down();
            self.row = 0;
        }
    }

    fn move_down(&mut self) {
        if self.row + 1 < ROWS {
            self.row += 1;
        } else {
            self.scroll_up();
            self.row = ROWS - 1;
        }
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
        // UTF-8 source strings are converted to Windows-1251 at compile time.
        const LINES: [&[u8]; 12] = [
            win1251!("КЛАВИШИ"),
            b"",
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

        // Display the same configured guest clock that drives CPU pacing.
        let cpu_row = first_row + LINES.len() + 2;
        let cpu_label = b"CPU:";
        for (offset, byte) in cpu_label.iter().copied().enumerate() {
            text::set_cell(
                cpu_row * TEXT_COLUMNS + column + offset,
                byte,
                GREEN_NORMAL,
                BG,
            );
        }
        let mut mhz = crate::dvk_cpu::CPU_FREQUENCY_HZ / 1_000_000;
        let mut divisor = 100;
        let mut offset = cpu_label.len() + 1;
        let mut started = false;
        while divisor != 0 {
            let digit = (mhz / divisor) % 10;
            if digit != 0 || started || divisor == 1 {
                text::set_cell(
                    cpu_row * TEXT_COLUMNS + column + offset,
                    b'0' + digit as u8,
                    GREEN_BRIGHT,
                    BG,
                );
                offset += 1;
                started = true;
            }
            mhz %= divisor;
            divisor /= 10;
        }
        for (suffix_offset, byte) in b" MHz".iter().copied().enumerate() {
            text::set_cell(
                cpu_row * TEXT_COLUMNS + column + offset + suffix_offset,
                byte,
                GREEN_NORMAL,
                BG,
            );
        }
        self.draw_keyboard_layout_indicator();
    }

    /// Show the active keyboard/display alphabet beside the configured CPU clock.
    fn draw_keyboard_layout_indicator(&self) {
        let column = LEFT + COLS + 8;
        let row = TOP + 3 + 12 + 2;
        let offset = b"CPU: 8 MHz  ".len();
        for (i, byte) in win1251!("КЛАВ: ").iter().copied().enumerate() {
            text::set_cell(
                row * TEXT_COLUMNS + column + offset + i,
                byte,
                GREEN_NORMAL,
                BG,
            );
        }
        let layout = if self.koi7_russian { win1251!("РУС") } else { win1251!("ЛАТ") };
        for (i, byte) in layout.iter().copied().enumerate() {
            text::set_cell(
                row * TEXT_COLUMNS + column + offset + 5 + i,
                byte,
                GREEN_BRIGHT,
                BG,
            );
        }
    }

    /// Show one-second CPU pacing diagnostics in the right margin.
    pub(crate) fn draw_cpu_diagnostics(
        &self,
        rate_tenths_mhz: u32,
        run_percent: u32,
        foreground_percent: u32,
        wait_percent: u32,
    ) {
        let mut line = [b' '; 36];
        line[0..4].copy_from_slice(b"ACT ");
        let rate = rate_tenths_mhz.min(999);
        line[4] = b'0' + ((rate / 100) % 10) as u8;
        line[5] = b'0' + ((rate / 10) % 10) as u8;
        line[6] = b'.';
        line[7] = b'0' + (rate % 10) as u8;
        line[9..13].copy_from_slice(b"RUN ");
        line[18..21].copy_from_slice(b"FG ");
        line[26..29].copy_from_slice(b"WT ");
        {
            let mut put_percent = |offset: usize, value: u32| {
                let value = value.min(100);
                line[offset] = b'0' + (value / 100) as u8;
                line[offset + 1] = b'0' + ((value / 10) % 10) as u8;
                line[offset + 2] = b'0' + (value % 10) as u8;
                line[offset + 3] = b'%';
            };
            put_percent(13, run_percent);
            put_percent(21, foreground_percent);
            put_percent(29, wait_percent);
        }

        let column = LEFT + COLS + 8;
        let row = TOP + 3 + 12 + 3;
        for (offset, byte) in line.into_iter().enumerate() {
            text::set_cell(
                row * TEXT_COLUMNS + column + offset,
                byte,
                GREEN_BRIGHT,
                BG,
            );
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
