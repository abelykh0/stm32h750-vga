//! Read-only FAT file browser for the on-board SDMMC1 microSD slot.

use embedded_sdmmc::{Controller, TimeSource, Timestamp, VolumeIdx, ShortFileName};

struct CardTime;
impl TimeSource for CardTime {
    fn get_timestamp(&self) -> Timestamp {
        Timestamp { year_since_1970: 0, zero_indexed_month: 0, zero_indexed_day: 0, hours: 0, minutes: 0, seconds: 0 }
    }
}

const BLACK: u16 = 0x0000;
const PANEL: u16 = 0x1082;
const PANEL_ALT: u16 = 0x18E3;
const HEADER: u16 = 0x2104;
const CYAN: u16 = 0x07FF;
const WHITE: u16 = 0xFFFF;
const MUTED: u16 = 0x9CF3;
const GREEN: u16 = 0x07E0;
const AMBER: u16 = 0xFD20;
const RED: u16 = 0xF800;
const SELECTED_BG: u16 = 0x001F;
const LEFT: usize = 12;
const RIGHT: usize = 148;
const FIRST_ENTRY_ROW: usize = 12;
const VISIBLE_ENTRIES: usize = 23;
const MAX_DEPTH: usize = 8;

pub(crate) struct Browser<D: embedded_sdmmc::BlockDevice> {
    controller: Controller<D, CardTime>,
    path: [ShortFileName; MAX_DEPTH],
    depth: usize,
    selected: usize,
    scroll: usize,
    entry_count: usize,
}

impl<D: embedded_sdmmc::BlockDevice> Browser<D> {
    pub(crate) fn new(block_device: D) -> Self {
        Self {
            controller: Controller::new(block_device, CardTime),
            path: core::array::from_fn(|_| ShortFileName::this_dir()),
            depth: 0,
            selected: 0,
            scroll: 0,
            entry_count: 0,
        }
    }

    pub(crate) fn draw(&mut self) {
        draw_frame();
        write(5, 18, b"MICROSD  /  FILE BROWSER", CYAN, HEADER);
        write(8, 18, b"PATH:", MUTED, HEADER);
        let mut column = 24;
        write(8, column, b"/", WHITE, HEADER);
        column += 1;
        for i in 0..self.depth {
            if column >= 140 { break; }
            let name = self.path[i].clone();
            column += write_short_name(8, column, &name, WHITE, HEADER);
            if i + 1 < self.depth && column < 140 {
                write(8, column, b"/", MUTED, HEADER);
                column += 1;
            }
        }
        write(10, 18, b"NAME", MUTED, PANEL_ALT);
        write(10, 132, b"SIZE", MUTED, PANEL_ALT);

        let result: Result<(usize, usize), embedded_sdmmc::Error<D::Error>> = (|| {
            let volume = self.controller.get_volume(VolumeIdx(0))?;
            let mut directory = self.controller.open_root_dir(&volume)?;
            for i in 0..self.depth {
                let mut name_buffer = [0u8; 26];
                let name = short_name_latin1(&self.path[i], &mut name_buffer)
                    .ok_or(embedded_sdmmc::Error::FileNotFound)?;
                let child = self.controller.open_dir(&volume, &directory, name)?;
                self.controller.close_dir(&volume, directory);
                directory = child;
            }

            let mut count = 0usize;
            let mut files = 0usize;
            let mut directories = 0usize;
            let scroll = self.scroll;
            let selected = self.selected;
            self.controller.iterate_dir(&volume, &directory, |entry| {
                if is_dot_entry(entry) { return; }
                let index = count;
                count += 1;
                let is_dir = entry.attributes.is_directory();
                if is_dir { directories += 1; } else { files += 1; }
                if index < scroll || index >= scroll + VISIBLE_ENTRIES { return; }

                let row = FIRST_ENTRY_ROW + index - scroll;
                let active = index == selected;
                let background = if active { SELECTED_BG } else if row & 1 == 0 { PANEL } else { PANEL_ALT };
                fill_row(row, LEFT + 2, RIGHT - LEFT - 4, background);
                write(row, 18, if is_dir { b">" } else { b" " }, if is_dir { CYAN } else { MUTED }, background);
                write_short_name(row, 21, &entry.name, WHITE, background);

                if !is_dir {
                    let mut digits = [b' '; 10];
                    let mut value = entry.size;
                    let mut cursor = digits.len();
                    if value == 0 { cursor -= 1; digits[cursor] = b'0'; }
                    else {
                        while value != 0 && cursor != 0 {
                            cursor -= 1;
                            digits[cursor] = b'0' + (value % 10) as u8;
                            value /= 10;
                        }
                    }
                    let len = digits.len() - cursor;
                    write(row, 137 - len, &digits[cursor..], WHITE, background);
                } else {
                    write(row, 136, b"<DIR>", CYAN, background);
                }
            })?;
            self.controller.close_dir(&volume, directory);
            Ok((count, files + directories))
        })();

        match result {
            Ok((count, total)) => {
                self.entry_count = count;
                if self.entry_count == 0 { self.selected = 0; self.scroll = 0; }
                else if self.selected >= self.entry_count { self.selected = self.entry_count - 1; }
                if total == 0 { write(20, 48, b"DIRECTORY IS EMPTY", MUTED, PANEL); }
                write(38, 18, b"ITEMS", MUTED, HEADER);
                write_decimal(38, 24, count, CYAN, HEADER);
                write(40, 18, b"UP/DOWN SELECT   ENTER OPEN FOLDER   ESC BACK", WHITE, HEADER);
                write(41, 18, b"FILES ARE NOT OPENED", AMBER, HEADER);
            }
            Err(_) => {
                self.entry_count = 0;
                self.selected = 0;
                self.scroll = 0;
                write(18, 34, b"UNABLE TO READ DIRECTORY", RED, PANEL);
                write(40, 18, b"SDMMC1  /  READ ONLY", MUTED, HEADER);
            }
        }
    }

    pub(crate) fn handle_key(&mut self, key: u16) {
        match key {
            crate::ps2_keyboard::KEY_UP => {
                if self.selected > 0 { self.selected -= 1; }
            }
            crate::ps2_keyboard::KEY_DOWN => {
                if self.selected + 1 < self.entry_count { self.selected += 1; }
            }
            crate::ps2_keyboard::KEY_ESCAPE | crate::ps2_keyboard::KEY_LEFT => {
                if self.depth > 0 {
                    self.depth -= 1;
                    self.selected = 0;
                    self.scroll = 0;
                }
            }
            crate::ps2_keyboard::KEY_ENTER | crate::ps2_keyboard::KEY_RIGHT => {
                if self.depth < MAX_DEPTH {
                    if let Some(name) = self.selected_directory() {
                        self.path[self.depth] = name;
                        self.depth += 1;
                        self.selected = 0;
                        self.scroll = 0;
                    }
                }
            }
            _ => return,
        }
        if self.selected < self.scroll { self.scroll = self.selected; }
        if self.selected >= self.scroll + VISIBLE_ENTRIES {
            self.scroll = self.selected + 1 - VISIBLE_ENTRIES;
        }
        self.draw();
    }

    fn selected_directory(&mut self) -> Option<ShortFileName> {
        let volume = self.controller.get_volume(VolumeIdx(0)).ok()?;
        let mut directory = self.controller.open_root_dir(&volume).ok()?;
        for i in 0..self.depth {
            let mut name_buffer = [0u8; 26];
            let name = short_name_latin1(&self.path[i], &mut name_buffer)?;
            let child = self.controller.open_dir(&volume, &directory, name).ok()?;
            self.controller.close_dir(&volume, directory);
            directory = child;
        }
        let mut index = 0usize;
        let mut selected = None;
        let _ = self.controller.iterate_dir(&volume, &directory, |entry| {
            if !is_dot_entry(entry) {
                if index == self.selected && entry.attributes.is_directory() {
                    selected = Some(entry.name.clone());
                }
                index += 1;
            }
        });
        self.controller.close_dir(&volume, directory);
        selected
    }
}

fn draw_frame() {
    for row in 3..42 { fill_row(row, LEFT, RIGHT - LEFT, PANEL); }
    for row in 3..10 { fill_row(row, LEFT, RIGHT - LEFT, HEADER); }
    fill_row(10, LEFT + 2, RIGHT - LEFT - 4, PANEL_ALT);
    for row in 36..41 { fill_row(row, LEFT, RIGHT - LEFT, HEADER); }
    fill_row(2, LEFT, RIGHT - LEFT, CYAN);
    fill_row(42, LEFT, RIGHT - LEFT, CYAN);
}

fn is_dot_entry(entry: &embedded_sdmmc::DirEntry) -> bool {
    let base = entry.name.base_name();
    base == b"." || base == b".."
}

fn short_name_latin1<'a>(name: &ShortFileName, buffer: &'a mut [u8; 26]) -> Option<&'a str> {
    let mut len = 0usize;
    for byte in name.base_name().iter().copied() {
        if byte == b' ' { break; }
        let mut encoded = [0u8; 4];
        let text = char::from(byte).encode_utf8(&mut encoded);
        buffer[len..len + text.len()].copy_from_slice(text.as_bytes());
        len += text.len();
    }
    if name.extension().iter().any(|b| *b != b' ') {
        buffer[len] = b'.';
        len += 1;
        for byte in name.extension().iter().copied() {
            if byte == b' ' { break; }
            let mut encoded = [0u8; 4];
            let text = char::from(byte).encode_utf8(&mut encoded);
            buffer[len..len + text.len()].copy_from_slice(text.as_bytes());
            len += text.len();
        }
    }
    core::str::from_utf8(&buffer[..len]).ok()
}

fn write_short_name(row: usize, column: usize, name: &ShortFileName, foreground: u16, background: u16) -> usize {
    let mut col = column;
    for byte in name.base_name().iter().copied() {
        if byte == b' ' { break; }
        col += write_cp1251(row, col, byte, foreground, background);
    }
    let extension = name.extension();
    if !extension.is_empty() && extension.iter().any(|b| *b != b' ') {
        write(row, col, b".", foreground, background);
        col += 1;
        for byte in extension.iter().copied() {
            if byte == b' ' { break; }
            col += write_cp1251(row, col, byte, foreground, background);
        }
    }
    col - column
}

fn write_cp1251(row: usize, column: usize, byte: u8, foreground: u16, background: u16) -> usize {
    if byte == 0x98 {
        write(row, column, b"??", foreground, background);
        2
    } else {
        write(row, column, &[byte], foreground, background);
        1
    }
}

fn write_decimal(row: usize, column: usize, mut value: usize, foreground: u16, background: u16) {
    let mut digits = [b' '; 10];
    let mut cursor = digits.len();
    if value == 0 { cursor -= 1; digits[cursor] = b'0'; }
    else {
        while value != 0 && cursor != 0 {
            cursor -= 1;
            digits[cursor] = b'0' + (value % 10) as u8;
            value /= 10;
        }
    }
    write(row, column, &digits[cursor..], foreground, background);
}

fn fill_row(row: usize, column: usize, width: usize, background: u16) {
    let end = (column + width).min(crate::text::TEXT_COLUMNS);
    for col in column..end {
        crate::text::set_cell(row * crate::text::TEXT_COLUMNS + col, b' ', WHITE, background);
    }
}

fn write(row: usize, column: usize, bytes: &[u8], foreground: u16, background: u16) {
    if row >= crate::text::TEXT_ROWS { return; }
    for (offset, byte) in bytes.iter().copied().enumerate() {
        if column + offset >= crate::text::TEXT_COLUMNS { break; }
        let character = if byte == 0x98 { b'?' } else { byte };
        crate::text::set_cell(row * crate::text::TEXT_COLUMNS + column + offset, character, foreground, background);
    }
}

/// Show the last USB host initialization stage; useful when bring-up fails.
pub(crate) fn show_usb_host_stage(stage: u8) {
    fill_row(9, 18, 110, HEADER);
    write(9, 18, b"USB:", MUTED, HEADER);
    match stage {
        0 => write(9, 23, b"ENABLING 3V3 SUPPLY", AMBER, HEADER),
        1 => write(9, 23, b"SUPPLY READY", CYAN, HEADER),
        2 => write(9, 23, b"OTG CLOCK + RESET OK", CYAN, HEADER),
        3 => write(9, 23, b"HOST READY - SCANNING", GREEN, HEADER),
        4 => write(9, 23, b"USB SUPPLY TIMEOUT", RED, HEADER),
        5 => write(9, 23, b"TINYUSB INIT FAILED", RED, HEADER),
        6 => write(9, 23, b"ENTERING TINYUSB CONFIG", AMBER, HEADER),
        7 => write(9, 23, b"TINYUSB CONFIG OK", CYAN, HEADER),
        8 => write(9, 23, b"ENTERING ROOT PORT INIT", AMBER, HEADER),
        9 => write(9, 23, b"ROOT PORT INIT OK", GREEN, HEADER),
        10 => write(9, 23, b"HCD INIT ENTERED", AMBER, HEADER),
        11 => write(9, 23, b"DWC2 CORE INIT", AMBER, HEADER),
        12 => write(9, 23, b"DWC2 CORE READY", CYAN, HEADER),
        13 => write(9, 23, b"WAITING FOR HOST MODE", AMBER, HEADER),
        14 => write(9, 23, b"HOST MODE READY", CYAN, HEADER),
        15 => write(9, 23, b"HCD INIT COMPLETE", GREEN, HEADER),
        _ => write(9, 23, b"UNKNOWN STATE", RED, HEADER),
    }
}

/// Display the ST HAL HCD initialization result and attach-detection evidence.
pub(crate) fn show_usb_hal_host_status(
    init_status: u8,
    connect_callbacks: u32,
    port_connected: bool,
    hprt: u32,
    gintsts: u32,
    regs: [u32; 9],
) {
    fill_row(9, 18, 110, HEADER);
    write(9, 18, b"USB HAL:", MUTED, HEADER);
    match init_status {
        0 => write(9, 27, b"INIT FAILED", RED, HEADER),
        1 => write(9, 27, b"INIT OK / START FAILED", AMBER, HEADER),
        2 => write(9, 27, b"HOST STARTED", GREEN, HEADER),
        3 => write(9, 27, b"USB SUPPLY TIMEOUT", RED, HEADER),
        4 => write(9, 27, b"INITIALIZING", AMBER, HEADER),
        _ => write(9, 27, b"UNKNOWN", RED, HEADER),
    }

    fill_row(10, 18, 110, HEADER);
    write(10, 18, b"PCSTS:", MUTED, HEADER);
    write(10, 25, if port_connected { b"1" } else { b"0" }, if port_connected { GREEN } else { AMBER }, HEADER);
    write(10, 31, b"CONNECT CB:", MUTED, HEADER);
    write_hex(10, 43, connect_callbacks, WHITE, HEADER);

    fill_row(11, 18, 110, HEADER);
    write(11, 18, b"HPRT:", MUTED, HEADER);
    write_hex(11, 24, hprt, WHITE, HEADER);
    write(11, 42, b"GINTSTS:", MUTED, HEADER);
    write_hex(11, 51, gintsts, WHITE, HEADER);

    fill_row(12, 18, 110, HEADER);
    write(12, 18, b"GINTMSK:", MUTED, HEADER);
    write_hex(12, 27, regs[0], WHITE, HEADER);
    write(12, 45, b"GCCFG:", MUTED, HEADER);
    write_hex(12, 52, regs[1], WHITE, HEADER);

    fill_row(13, 18, 110, HEADER);
    write(13, 18, b"GUSBCFG:", MUTED, HEADER);
    write_hex(13, 27, regs[2], WHITE, HEADER);
    write(13, 45, b"PCGCCTL:", MUTED, HEADER);
    write_hex(13, 54, regs[3], WHITE, HEADER);

    fill_row(14, 18, 110, HEADER);
    write(14, 18, b"HCFG:", MUTED, HEADER);
    write_hex(14, 24, regs[4], WHITE, HEADER);
    write(14, 45, b"HFIR:", MUTED, HEADER);
    write_hex(14, 51, regs[5], WHITE, HEADER);

    fill_row(15, 18, 110, HEADER);
    write(15, 18, b"GPIOA IDR:", MUTED, HEADER);
    write_hex(15, 29, regs[6], WHITE, HEADER);
    write(15, 48, b"AFRH:", MUTED, HEADER);
    write_hex(15, 54, regs[7], WHITE, HEADER);

    fill_row(16, 18, 110, HEADER);
    write(16, 18, b"USBSEL:", MUTED, HEADER);
    write_hex(16, 26, regs[8], WHITE, HEADER);
}

/// Show live USB port and enumeration state in the header.
pub(crate) fn show_usb_runtime_status(state: u8) {
    fill_row(9, 18, 110, HEADER);
    write(9, 18, b"USB:", MUTED, HEADER);
    match state {
        0 => write(9, 23, b"NO DEVICE - CHECK DATA", AMBER, HEADER),
        1 => write(9, 23, b"USB DEVICE DETECTED", CYAN, HEADER),
        2 => write(9, 23, b"ENUMERATION IN PROGRESS", AMBER, HEADER),
        3 => write(9, 23, b"HID KEYBOARD READY", GREEN, HEADER),
        _ => write(9, 23, b"USB STATE UNKNOWN", RED, HEADER),
    }
}
/// Show the raw DWC2 host-port and OTG-session registers when they change.
pub(crate) fn show_usb_host_registers(
    hprt: u32, gintsts: u32, gintmsk: u32, pad_levels: u32, gotgctl: u32, gccfg: u32, gusbcfg: u32, hcfg: u32, pcgcctl: u32, cid: u32, gsnpsid: u32, ghwcfg2: u32,
) {
    fill_row(11, 18, 110, HEADER);
    write(11, 18, b"HPRT", MUTED, HEADER);
    write_hex(11, 23, hprt, WHITE, HEADER);
    write(11, 34, b"PLS", MUTED, HEADER);
    // HPRT.PLS occupies bits [10:8], not [11:10].
    let pls = ((hprt >> 8) & 0x07) as u8;
    match pls {
        0 => write(11, 38, b"SE0", AMBER, HEADER),
        1 => write(11, 38, b"J", CYAN, HEADER),
        2 => write(11, 38, b"K", CYAN, HEADER),
        3 => write(11, 38, b"SE1", RED, HEADER),
        _ => write(11, 38, b"RES", MUTED, HEADER),
    }
    write(11, 44, b"GOTGCTL", MUTED, HEADER);
    write_hex(11, 52, gotgctl, WHITE, HEADER);
    write(11, 70, b"GINTSTS", MUTED, HEADER);
    write_hex(11, 78, gintsts, WHITE, HEADER);

    fill_row(12, 18, 110, HEADER);
    write(12, 18, b"GCCFG", MUTED, HEADER);
    write_hex(12, 24, gccfg, WHITE, HEADER);
    write(12, 36, b"GUSBCFG", MUTED, HEADER);
    write_hex(12, 44, gusbcfg, WHITE, HEADER);

    fill_row(13, 18, 110, HEADER);
    write(13, 18, b"HCFG", MUTED, HEADER);
    write_hex(13, 23, hcfg, WHITE, HEADER);
    write(13, 35, b"CID", MUTED, HEADER);
    write_hex(13, 39, cid, WHITE, HEADER);
    write(13, 50, b"GSNPSID", MUTED, HEADER);
    write_hex(13, 58, gsnpsid, WHITE, HEADER);
    write(13, 75, b"HWCFG2", MUTED, HEADER);
    write_hex(13, 82, ghwcfg2, WHITE, HEADER);
    write(13, 94, b"PCGCCTL", MUTED, HEADER);
    write_hex(13, 103, pcgcctl, WHITE, HEADER);

    fill_row(14, 18, 110, HEADER);
    write(14, 18, b"GINTMSK", MUTED, HEADER);
    write_hex(14, 26, gintmsk, WHITE, HEADER);

    fill_row(15, 18, 110, HEADER);
    write(15, 18, b"DP/DM", MUTED, HEADER);
    write_hex(15, 26, pad_levels, WHITE, HEADER);
}

/// Show USB host initialization or keyboard connection state in the spare header row.
pub(crate) fn show_usb_host_status(initialized: bool, connected: bool) {
    write(9, 18, b"USB HOST:", MUTED, HEADER);
    if !initialized {
        write(9, 28, b"INIT FAILED", RED, HEADER);
    } else if connected {
        write(9, 28, b"KEYBOARD CONNECTED", GREEN, HEADER);
    } else {
        write(9, 28, b"WAITING FOR KEYBOARD", MUTED, HEADER);
    }
}

/// Update the keyboard state after a mount or unmount callback.
pub(crate) fn show_keyboard_status(connected: bool) {
    write(9, 18, b"USB HOST:", MUTED, HEADER);
    if connected {
        write(9, 28, b"KEYBOARD CONNECTED", GREEN, HEADER);
    } else {
        write(9, 28, b"WAITING FOR KEYBOARD", MUTED, HEADER);
    }
}

/// Show that the PS/2 receiver is active and waiting for a key.
pub(crate) fn show_ps2_keyboard_status() {
    fill_row(9, 18, 48, HEADER);
    write(9, 18, b"PS/2:", MUTED, HEADER);
    write(9, 24, b"READY - WAITING FOR KEY", GREEN, HEADER);
}

/// Append a typed PS/2 character to the keyboard test line.
pub(crate) fn show_ps2_keyboard_char(ch: u8) {
    static COLUMN: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(18);
    const ROW: usize = 11;
    const FIRST_COLUMN: u8 = 18;
    const LAST_COLUMN: u8 = 158;

    let mut column = COLUMN.load(core::sync::atomic::Ordering::Relaxed);
    match ch {
        0x08 => {
            if column > FIRST_COLUMN {
                column -= 1;
                crate::text::set_cell(
                    ROW * crate::text::TEXT_COLUMNS + column as usize,
                    b' ',
                    WHITE,
                    HEADER,
                );
            }
        }
        b'\n' => {
            fill_row(ROW, FIRST_COLUMN as usize, (LAST_COLUMN - FIRST_COLUMN + 1) as usize, HEADER);
            column = FIRST_COLUMN;
        }
        byte if byte.is_ascii_graphic() || byte == b' ' => {
            if column > LAST_COLUMN {
                fill_row(ROW, FIRST_COLUMN as usize, (LAST_COLUMN - FIRST_COLUMN + 1) as usize, HEADER);
                column = FIRST_COLUMN;
            }
            crate::text::set_cell(
                ROW * crate::text::TEXT_COLUMNS + column as usize,
                byte,
                WHITE,
                HEADER,
            );
            column += 1;
        }
        _ => {}
    }
    COLUMN.store(column, core::sync::atomic::Ordering::Relaxed);
}

/// Display the last navigation key received from the keyboard interface.
pub(crate) fn show_keyboard_key(key: u8) {
    fill_row(9, 92, 18, HEADER);
    write(9, 92, b"KEY:", MUTED, HEADER);
    match key {
        0x52 => write(9, 97, b"UP", CYAN, HEADER),
        0x51 => write(9, 97, b"DOWN", CYAN, HEADER),
        0x28 => write(9, 97, b"ENTER", CYAN, HEADER),
        0x2A => write(9, 97, b"BACKSPACE", CYAN, HEADER),
        0x29 => write(9, 97, b"ESC", CYAN, HEADER),
        _ => write(9, 97, b"UNKNOWN", AMBER, HEADER),
    }
}

/// Show temporary USB-device bring-up counters in the spare status row.
/// Packed fields: IRQ, bus reset, SETUP, transfer-complete, and mounted flag.
pub(crate) fn show_usb_device_diag(status: u32) {
    fill_row(11, 18, 110, HEADER);
    write(11, 18, b"USB DEV", CYAN, HEADER);
    write(11, 27, b"IRQ", MUTED, HEADER);
    write_decimal(11, 31, (status & 0xff) as usize, WHITE, HEADER);
    write(11, 36, b"RST", MUTED, HEADER);
    write_decimal(11, 40, ((status >> 8) & 0xff) as usize, WHITE, HEADER);
    write(11, 45, b"SETUP", MUTED, HEADER);
    write_decimal(11, 51, ((status >> 16) & 0xff) as usize, WHITE, HEADER);
    write(11, 56, b"XFER", MUTED, HEADER);
    write_decimal(11, 61, ((status >> 24) & 0x7f) as usize, WHITE, HEADER);
    if status & 0x8000_0000 != 0 {
        write(11, 70, b"MOUNTED", GREEN, HEADER);
    } else {
        write(11, 70, b"NOT MOUNTED", AMBER, HEADER);
    }
}

/// Display DWC2 RX-FIFO activity and the last GRXSTSP status word.
pub(crate) fn show_usb_device_rx_diag(count: u32, raw: u32, peek: u32) {
    let packet_status = (raw >> 17) & 0x0f;
    let endpoint = raw & 0x0f;
    let byte_count = (raw >> 4) & 0x07ff;
    fill_row(12, 18, 110, HEADER);
    write(12, 18, b"RX FIFO", CYAN, HEADER);
    write(12, 27, b"COUNT", MUTED, HEADER);
    write_decimal(12, 33, count as usize, WHITE, HEADER);
    write(12, 39, b"PKT", MUTED, HEADER);
    write_decimal(12, 43, packet_status as usize, WHITE, HEADER);
    write(12, 47, b"EP", MUTED, HEADER);
    write_decimal(12, 50, endpoint as usize, WHITE, HEADER);
    write(12, 54, b"BYTES", MUTED, HEADER);
    write_decimal(12, 60, byte_count as usize, WHITE, HEADER);
    write(12, 67, b"PEEK", MUTED, HEADER);
    write_hex(12, 72, peek, WHITE, HEADER);
}

fn write_hex(row: usize, column: usize, value: u32, foreground: u16, background: u16) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut bytes = [b'0'; 8];
    for (index, byte) in bytes.iter_mut().enumerate() {
        let shift = (7 - index) * 4;
        *byte = HEX[((value >> shift) & 0x0f) as usize];
    }
    write(row, column, &bytes, foreground, background);
}

/// Show the instantaneous DWC2 interrupt status and per-source IRQ counts.
pub(crate) fn show_usb_device_irq_diag(values: [u32; 8]) {
    fill_row(16, 18, 110, HEADER);
    write(16, 18, b"IRQ RAW", MUTED, HEADER);
    write_hex(16, 26, values[0], WHITE, HEADER);
    write(16, 37, b"PEND", MUTED, HEADER);
    write_hex(16, 42, values[1], WHITE, HEADER);

    fill_row(17, 18, 110, HEADER);
    write(17, 18, b"DCD", MUTED, HEADER);
    write_decimal(17, 22, values[2] as usize, WHITE, HEADER);
    write(17, 27, b"RX", MUTED, HEADER);
    write_decimal(17, 30, values[3] as usize, WHITE, HEADER);
    write(17, 34, b"RST", MUTED, HEADER);
    write_decimal(17, 38, values[4] as usize, WHITE, HEADER);
    write(17, 42, b"ENUM", MUTED, HEADER);
    write_decimal(17, 47, values[5] as usize, WHITE, HEADER);
    write(17, 51, b"IN", MUTED, HEADER);
    write_decimal(17, 54, values[6] as usize, WHITE, HEADER);
    write(17, 58, b"OUT", MUTED, HEADER);
    write_decimal(17, 62, values[7] as usize, WHITE, HEADER);
}

/// Show raw DWC2 global interrupt and PHY/controller configuration registers.
pub(crate) fn show_usb_device_core_diag(
    raw_status: u32, mask: u32, dsts: u32, rxfsiz: u32, gusbcfg: u32,
    gotgctl: u32, dctl: u32, gahbcfg: u32,
    doepctl0: u32, doeptsiz0: u32, diepctl0: u32, gccfg: u32,
) {
    fill_row(13, 18, 110, HEADER);
    write(13, 18, b"GINT", MUTED, HEADER);
    write_hex(13, 23, raw_status, WHITE, HEADER);
    write(13, 33, b"MASK", MUTED, HEADER);
    write_hex(13, 38, mask, WHITE, HEADER);
    write(13, 48, b"DSTS", MUTED, HEADER);
    write_hex(13, 53, dsts, WHITE, HEADER);

    fill_row(14, 18, 110, HEADER);
    write(14, 18, b"RXFSIZ", MUTED, HEADER);
    write_hex(14, 25, rxfsiz, WHITE, HEADER);
    write(14, 36, b"GUSBCFG", MUTED, HEADER);
    write_hex(14, 44, gusbcfg, WHITE, HEADER);

    fill_row(15, 18, 110, HEADER);
    write(15, 18, b"GOTGCTL", MUTED, HEADER);
    write_hex(15, 26, gotgctl, WHITE, HEADER);
    write(15, 37, b"DCTL", MUTED, HEADER);
    write_hex(15, 42, dctl, WHITE, HEADER);
    write(15, 53, b"GAHBCFG", MUTED, HEADER);
    write_hex(15, 61, gahbcfg, WHITE, HEADER);

    fill_row(18, 18, 110, HEADER);
    write(18, 18, b"DOEPCTL0", MUTED, HEADER);
    write_hex(18, 27, doepctl0, WHITE, HEADER);
    write(18, 40, b"DOEPTSIZ0", MUTED, HEADER);
    write_hex(18, 50, doeptsiz0, WHITE, HEADER);

    fill_row(19, 18, 110, HEADER);
    write(19, 18, b"DIEPCTL0", MUTED, HEADER);
    write_hex(19, 27, diepctl0, WHITE, HEADER);
    write(19, 40, b"GCCFG", MUTED, HEADER);
    write_hex(19, 46, gccfg, WHITE, HEADER);
}
