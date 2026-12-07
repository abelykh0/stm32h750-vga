//! Read-only FAT file browser for the on-board SDMMC1 microSD slot.
//!
//! fatfs handles FAT12/16/32 and VFAT long names. The storage adapter exposes
//! the selected FAT partition as a byte stream without allocating a sector cache.

use stm32h7xx_hal::{pac, sdmmc::{SdCard, Sdmmc}};
use fatfs::{IoBase, OemCpConverter, Read as FatRead, Seek as FatSeek, SeekFrom, Write as FatWrite};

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
const MAX_PATH_UNITS: usize = 255;
const SECTOR_SIZE: usize = 512;

const CP1251_HIGH: [u16; 128] = [
    0x0402, 0x0403, 0x201A, 0x0453, 0x201E, 0x2026, 0x2020, 0x2021,
    0x20AC, 0x2030, 0x0409, 0x2039, 0x040A, 0x040C, 0x040B, 0x040F,
    0x0452, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014,
    0xFFFD, 0x2122, 0x0459, 0x203A, 0x045A, 0x045C, 0x045B, 0x045F,
    0x00A0, 0x040E, 0x045E, 0x0408, 0x00A4, 0x0490, 0x00A6, 0x00A7,
    0x0401, 0x00A9, 0x0404, 0x00AB, 0x00AC, 0x00AD, 0x00AE, 0x0407,
    0x00B0, 0x00B1, 0x0406, 0x0456, 0x0491, 0x00B5, 0x00B6, 0x00B7,
    0x0451, 0x2116, 0x0454, 0x00BB, 0x0458, 0x0405, 0x0455, 0x0457,
    0x0410, 0x0411, 0x0412, 0x0413, 0x0414, 0x0415, 0x0416, 0x0417,
    0x0418, 0x0419, 0x041A, 0x041B, 0x041C, 0x041D, 0x041E, 0x041F,
    0x0420, 0x0421, 0x0422, 0x0423, 0x0424, 0x0425, 0x0426, 0x0427,
    0x0428, 0x0429, 0x042A, 0x042B, 0x042C, 0x042D, 0x042E, 0x042F,
    0x0430, 0x0431, 0x0432, 0x0433, 0x0434, 0x0435, 0x0436, 0x0437,
    0x0438, 0x0439, 0x043A, 0x043B, 0x043C, 0x043D, 0x043E, 0x043F,
    0x0440, 0x0441, 0x0442, 0x0443, 0x0444, 0x0445, 0x0446, 0x0447,
    0x0448, 0x0449, 0x044A, 0x044B, 0x044C, 0x044D, 0x044E, 0x044F,
];

#[derive(Clone, Copy, Debug)]
struct Cp1251Converter;

impl OemCpConverter for Cp1251Converter {
    fn decode(&self, byte: u8) -> char {
        if byte < 0x80 {
            char::from(byte)
        } else {
            char::from_u32(CP1251_HIGH[(byte - 0x80) as usize] as u32).unwrap_or('\u{FFFD}')
        }
    }

    fn encode(&self, character: char) -> Option<u8> {
        let value = character as u32;
        if value < 0x80 {
            return Some(value as u8);
        }
        if value > 0xFFFF {
            return None;
        }
        CP1251_HIGH.iter().position(|&code| code != 0xFFFD && code as u32 == value)
            .map(|index| index as u8 + 0x80)
    }
}

/// Byte-stream adapter over the HAL's polling SDMMC block API.
/// Writes are deliberately rejected: this browser is read-only.
struct SdCardStream {
    sdmmc: Sdmmc<pac::SDMMC1, SdCard>,
    partition_start: u32,
    length: u64,
    position: u64,
}

impl SdCardStream {
    fn new(mut sdmmc: Sdmmc<pac::SDMMC1, SdCard>) -> Self {
        let card_length = sdmmc.card().map(|card| card.size()).unwrap_or(0);
        let mut sector0 = [0u8; SECTOR_SIZE];
        let mut partition_start = 0u32;
        let mut length = card_length;

        if sdmmc.read_block(0, &mut sector0).is_ok()
            && sector0[510] == 0x55
            && sector0[511] == 0xAA
        {
            let bytes_per_sector = u16::from_le_bytes([sector0[11], sector0[12]]);
            let sectors_per_cluster = sector0[13];
            let looks_like_bpb = bytes_per_sector == SECTOR_SIZE as u16
                && sectors_per_cluster.is_power_of_two()
                && sectors_per_cluster != 0
                && u16::from_le_bytes([sector0[14], sector0[15]]) != 0
                && sector0[16] != 0;

            if !looks_like_bpb {
                // Standard MBR partition table. Prefer the first FAT partition.
                for index in 0..4 {
                    let offset = 446 + index * 16;
                    let kind = sector0[offset + 4];
                    if matches!(kind, 0x01 | 0x04 | 0x06 | 0x0B | 0x0C | 0x0E) {
                        let start = u32::from_le_bytes([
                            sector0[offset + 8], sector0[offset + 9],
                            sector0[offset + 10], sector0[offset + 11],
                        ]);
                        let sectors = u32::from_le_bytes([
                            sector0[offset + 12], sector0[offset + 13],
                            sector0[offset + 14], sector0[offset + 15],
                        ]);
                        let start_bytes = u64::from(start) * SECTOR_SIZE as u64;
                        if sectors != 0 && start_bytes < card_length {
                            partition_start = start;
                            length = (u64::from(sectors) * SECTOR_SIZE as u64)
                                .min(card_length - start_bytes);
                            break;
                        }
                    }
                }
            }
        }

        Self { sdmmc, partition_start, length, position: 0 }
    }
}

impl IoBase for SdCardStream {
    type Error = ();
}

impl FatRead for SdCardStream {
    fn read(&mut self, buffer: &mut [u8]) -> Result<usize, Self::Error> {
        if buffer.is_empty() || self.position >= self.length {
            return Ok(0);
        }

        let available = (self.length - self.position).min(buffer.len() as u64) as usize;
        let mut completed = 0usize;

        while completed < available {
            let sector = self.partition_start
                .checked_add((self.position / SECTOR_SIZE as u64) as u32)
                .ok_or(())?;
            let offset = (self.position % SECTOR_SIZE as u64) as usize;
            let remaining = available - completed;

            if offset == 0 && remaining >= SECTOR_SIZE {
                let blocks = remaining / SECTOR_SIZE;
                let bytes = blocks * SECTOR_SIZE;
                self.sdmmc.read_blocks(
                    sector,
                    &mut buffer[completed..completed + bytes],
                ).map_err(|_| ())?;
                self.position += bytes as u64;
                completed += bytes;
            } else {
                let mut sector_buffer = [0u8; SECTOR_SIZE];
                self.sdmmc.read_block(sector, &mut sector_buffer).map_err(|_| ())?;
                let count = (SECTOR_SIZE - offset).min(remaining);
                buffer[completed..completed + count]
                    .copy_from_slice(&sector_buffer[offset..offset + count]);
                self.position += count as u64;
                completed += count;
            }
        }

        Ok(completed)
    }
}

impl FatWrite for SdCardStream {
    fn write(&mut self, _buffer: &[u8]) -> Result<usize, Self::Error> {
        Err(())
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }
}

impl FatSeek for SdCardStream {
    fn seek(&mut self, position: SeekFrom) -> Result<u64, Self::Error> {
        let target = match position {
            SeekFrom::Start(offset) => offset,
            SeekFrom::Current(offset) => self.position.checked_add_signed(offset).ok_or(())?,
            SeekFrom::End(offset) => self.length.checked_add_signed(offset).ok_or(())?,
        };
        if target > self.length {
            return Err(());
        }
        self.position = target;
        Ok(target)
    }
}

type FatFileSystem =
    fatfs::FileSystem<SdCardStream, fatfs::DefaultTimeProvider, Cp1251Converter>;

#[derive(Clone, Copy, Default)]
struct PathComponent {
    start: u16,
    len: u16,
}

pub(crate) struct Browser {
    filesystem: Option<FatFileSystem>,
    path: [u16; MAX_PATH_UNITS],
    components: [PathComponent; MAX_DEPTH],
    path_len: usize,
    depth: usize,
    selected: usize,
    scroll: usize,
    entry_count: usize,
}

impl Browser {
    pub(crate) fn new(sdmmc: Sdmmc<pac::SDMMC1, SdCard>) -> Self {
        let stream = SdCardStream::new(sdmmc);
        let filesystem = fatfs::FileSystem::new(
            stream,
            fatfs::FsOptions::new().oem_cp_converter(Cp1251Converter),
        ).ok();

        Self {
            filesystem,
            path: [0; MAX_PATH_UNITS],
            components: [PathComponent::default(); MAX_DEPTH],
            path_len: 0,
            depth: 0,
            selected: 0,
            scroll: 0,
            entry_count: 0,
        }
    }

    fn component_as_utf8<'a>(
        &self,
        index: usize,
        buffer: &'a mut [u8; MAX_PATH_UNITS * 3],
    ) -> Option<&'a str> {
        let component = *self.components.get(index)?;
        let start = component.start as usize;
        let end = start.checked_add(component.len as usize)?;
        let units = self.path.get(start..end)?;
        let mut length = 0usize;

        for decoded in char::decode_utf16(units.iter().copied()) {
            let character = decoded.ok()?;
            let mut encoded = [0u8; 4];
            let bytes = character.encode_utf8(&mut encoded).as_bytes();
            if length + bytes.len() > buffer.len() {
                return None;
            }
            buffer[length..length + bytes.len()].copy_from_slice(bytes);
            length += bytes.len();
        }

        core::str::from_utf8(&buffer[..length]).ok()
    }

    fn selected_directory_name(&self) -> Option<([u16; MAX_PATH_UNITS], usize)> {
        let filesystem = self.filesystem.as_ref()?;
        let mut directory = filesystem.root_dir();
        let mut name_buffer = [0u8; MAX_PATH_UNITS * 3];

        for index in 0..self.depth {
            let name = self.component_as_utf8(index, &mut name_buffer)?;
            directory = directory.open_dir(name).ok()?;
        }

        let mut visible_index = 0usize;
        for item in directory.iter() {
            let entry = item.ok()?;
            let short = entry.short_file_name_as_bytes();
            if short == b"." || short == b".." {
                continue;
            }
            if visible_index == self.selected {
                if !entry.is_dir() {
                    return None;
                }
                let mut units = [0u16; MAX_PATH_UNITS];
                let length = if let Some(long_name) = entry.long_file_name_as_ucs2_units() {
                    if long_name.len() > units.len() {
                        return None;
                    }
                    units[..long_name.len()].copy_from_slice(long_name);
                    long_name.len()
                } else {
                    let short_name = entry.short_file_name_as_bytes();
                    if short_name.len() > units.len() {
                        return None;
                    }
                    for (dst, byte) in units.iter_mut().zip(short_name.iter().copied()) {
                        *dst = cp1251_decode(byte) as u16;
                    }
                    short_name.len()
                };
                return Some((units, length));
            }
            visible_index += 1;
        }
        None
    }

    fn push_path_component(&mut self, units: &[u16]) {
        if self.depth >= MAX_DEPTH || units.is_empty()
            || self.path_len + units.len() > MAX_PATH_UNITS
        {
            return;
        }
        let component = PathComponent {
            start: self.path_len as u16,
            len: units.len() as u16,
        };
        self.path[self.path_len..self.path_len + units.len()].copy_from_slice(units);
        self.path_len += units.len();
        self.components[self.depth] = component;
        self.depth += 1;
        self.selected = 0;
        self.scroll = 0;
    }

    pub(crate) fn draw(&mut self) {
        draw_frame();
        write(5, 18, b"MICROSD  /  FILE BROWSER", CYAN, HEADER);
        write(8, 18, b"PATH:", MUTED, HEADER);
        let mut column = 24;
        write(8, column, b"/", WHITE, HEADER);
        column += 1;
        for index in 0..self.depth {
            let component = self.components[index];
            let start = component.start as usize;
            let end = start + component.len as usize;
            column += write_ucs2(8, column, &self.path[start..end], WHITE, HEADER);
            if index + 1 < self.depth && column < 140 {
                write(8, column, b"/", MUTED, HEADER);
                column += 1;
            }
            if column >= 140 { break; }
        }
        write(10, 18, b"NAME", MUTED, PANEL_ALT);
        write(10, 132, b"SIZE", MUTED, PANEL_ALT);

        let result: Result<(usize, usize), fatfs::Error<()>> = (|| {
            let filesystem = self.filesystem.as_ref().ok_or(fatfs::Error::CorruptedFileSystem)?;
            let mut directory = filesystem.root_dir();
            let mut name_buffer = [0u8; MAX_PATH_UNITS * 3];

            for index in 0..self.depth {
                let name = self.component_as_utf8(index, &mut name_buffer)
                    .ok_or(fatfs::Error::InvalidInput)?;
                directory = directory.open_dir(name)?;
            }

            let mut count = 0usize;
            let mut files = 0usize;
            let mut directories = 0usize;
            for item in directory.iter() {
                let entry = item?;
                let short = entry.short_file_name_as_bytes();
                if short == b"." || short == b".." { continue; }

                let index = count;
                count += 1;
                if entry.is_dir() { directories += 1; } else { files += 1; }
                if index < self.scroll || index >= self.scroll + VISIBLE_ENTRIES { continue; }

                let row = FIRST_ENTRY_ROW + index - self.scroll;
                let active = index == self.selected;
                let background = if active { SELECTED_BG }
                    else if row & 1 == 0 { PANEL } else { PANEL_ALT };
                fill_row(row, LEFT + 2, RIGHT - LEFT - 4, background);
                write(row, 18, if entry.is_dir() { b">" } else { b" " },
                    if entry.is_dir() { CYAN } else { MUTED }, background);
                write_entry_name(
                    row, 21,
                    entry.long_file_name_as_ucs2_units(),
                    entry.short_file_name_as_bytes(),
                    WHITE, background,
                );

                if !entry.is_dir() {
                    write_u64(row, 137, entry.len(), WHITE, background);
                } else {
                    write(row, 136, b"<DIR>", CYAN, background);
                }
            }
            Ok((count, files + directories))
        })();

        match result {
            Ok((count, total)) => {
                self.entry_count = count;
                if count == 0 { self.selected = 0; self.scroll = 0; }
                else if self.selected >= count { self.selected = count - 1; }
                if total == 0 { write(20, 48, b"DIRECTORY IS EMPTY", MUTED, PANEL); }
                write(38, 18, b"ITEMS", MUTED, HEADER);
                write_decimal(38, 24, count, CYAN, HEADER);
                write(40, 18, b"UP/DOWN SELECT   ENTER OPEN FOLDER   ESC BACK", WHITE, HEADER);
                write(41, 18, b"FILES ARE NOT OPENED  /  READ ONLY", AMBER, HEADER);
            }
            Err(_) => {
                self.entry_count = 0;
                self.selected = 0;
                self.scroll = 0;
                write(18, 34, b"UNABLE TO READ FAT DIRECTORY", RED, PANEL);
                write(40, 18, b"SDMMC1  /  READ ONLY", MUTED, HEADER);
            }
        }
    }

    fn recolor_entry_row(index: usize, selected: bool) {
        let row = FIRST_ENTRY_ROW + index - self::Browser::row_scroll_placeholder();
    }

    pub(crate) fn handle_key(&mut self, key: u16) {
        let old_selected = self.selected;
        let old_scroll = self.scroll;
        let vertical = match key {
            crate::ps2_keyboard::KEY_UP => {
                if self.selected > 0 { self.selected -= 1; }
                true
            }
            crate::ps2_keyboard::KEY_DOWN => {
                if self.selected + 1 < self.entry_count { self.selected += 1; }
                true
            }
            crate::ps2_keyboard::KEY_ESCAPE | crate::ps2_keyboard::KEY_LEFT => {
                if self.depth > 0 {
                    self.depth -= 1;
                    let component = self.components[self.depth];
                    self.path_len = component.start as usize;
                    self.selected = 0;
                    self.scroll = 0;
                }
                false
            }
            crate::ps2_keyboard::KEY_ENTER | crate::ps2_keyboard::KEY_RIGHT => {
                if let Some((units, length)) = self.selected_directory_name() {
                    self.push_path_component(&units[..length]);
                }
                false
            }
            _ => return,
        };

        if self.selected < self.scroll { self.scroll = self.selected; }
        if self.selected >= self.scroll + VISIBLE_ENTRIES {
            self.scroll = self.selected + 1 - VISIBLE_ENTRIES;
        }

        if vertical && self.scroll == old_scroll {
            if old_selected != self.selected {
                let old_row = FIRST_ENTRY_ROW + old_selected - self.scroll;
                let new_row = FIRST_ENTRY_ROW + self.selected - self.scroll;
                let old_background = if old_row & 1 == 0 { PANEL } else { PANEL_ALT };
                crate::text::set_row_colors(old_row, LEFT + 2, RIGHT - LEFT - 4, WHITE, old_background);
                crate::text::set_row_colors(new_row, LEFT + 2, RIGHT - LEFT - 4, WHITE, SELECTED_BG);
            }
        } else {
            self.draw();
        }
    }
}

fn cp1251_decode(byte: u8) -> char {
    if byte < 0x80 { char::from(byte) }
    else { char::from_u32(CP1251_HIGH[(byte - 0x80) as usize] as u32).unwrap_or('\u{FFFD}') }
}

fn cp1251_encode(character: char) -> Option<u8> {
    let value = character as u32;
    if value < 0x80 { return Some(value as u8); }
    if value > 0xFFFF { return None; }
    CP1251_HIGH.iter().position(|&code| code != 0xFFFD && code as u32 == value)
        .map(|index| index as u8 + 0x80)
}

fn write_ucs2(row: usize, column: usize, units: &[u16], foreground: u16, background: u16) -> usize {
    let mut col = column;
    for decoded in char::decode_utf16(units.iter().copied()) {
        match decoded.ok().and_then(cp1251_encode) {
            Some(byte) => col += write_cp1251(row, col, byte, foreground, background),
            None => {
                write(row, col, b"??", foreground, background);
                col += 2;
            }
        }
    }
    col - column
}

fn write_entry_name(
    row: usize,
    column: usize,
    long_name: Option<&[u16]>,
    short_name: &[u8],
    foreground: u16,
    background: u16,
) -> usize {
    if let Some(long_name) = long_name {
        write_ucs2(row, column, long_name, foreground, background)
    } else {
        let mut col = column;
        for byte in short_name.iter().copied() {
            col += write_cp1251(row, col, byte, foreground, background);
        }
        col - column
    }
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

fn write_u64(row: usize, column: usize, mut value: u64, foreground: u16, background: u16) {
    let mut digits = [b' '; 20];
    let mut cursor = digits.len();
    if value == 0 { cursor -= 1; digits[cursor] = b'0'; }
    else {
        while value != 0 && cursor != 0 {
            cursor -= 1;
            digits[cursor] = b'0' + (value % 10) as u8;
            value /= 10;
        }
    }
    let length = digits.len() - cursor;
    write(row, column.saturating_sub(length), &digits[cursor..], foreground, background);
}

fn draw_frame() {
    for row in 3..42 { fill_row(row, LEFT, RIGHT - LEFT, PANEL); }
    for row in 3..10 { fill_row(row, LEFT, RIGHT - LEFT, HEADER); }
    fill_row(10, LEFT + 2, RIGHT - LEFT - 4, PANEL_ALT);
    for row in 36..41 { fill_row(row, LEFT, RIGHT - LEFT, HEADER); }
    fill_row(2, LEFT, RIGHT - LEFT, CYAN);
    fill_row(42, LEFT, RIGHT - LEFT, CYAN);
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
