//! Read-only FAT root-directory display for the on-board SDMMC1 microSD slot.

use embedded_sdmmc::{Controller, TimeSource, Timestamp, VolumeIdx};

struct CardTime;

impl TimeSource for CardTime {
    fn get_timestamp(&self) -> Timestamp {
        Timestamp {
            year_since_1970: 0,
            zero_indexed_month: 0,
            zero_indexed_day: 0,
            hours: 0,
            minutes: 0,
            seconds: 0,
        }
    }
}

const WHITE: u16 = 0xFFFF;
const CYAN: u16 = 0x07FF;
const GREEN: u16 = 0x07E0;
const RED: u16 = 0xF800;
const BLACK: u16 = 0x0000;

/// Mount the first FAT volume and display up to eight root entries.
/// All filesystem access completes before LTDC interrupts are enabled.
pub(crate) fn show_root<D>(block_device: D)
where
    D: embedded_sdmmc::BlockDevice,
{
    write(6, 4, b"TF CARD  /  ROOT DIRECTORY", CYAN);

    let mut controller = Controller::new(block_device, CardTime);
    let result: Result<usize, embedded_sdmmc::Error<D::Error>> = (|| {
        let volume = controller.get_volume(VolumeIdx(0))?;
        let root = controller.open_root_dir(&volume)?;
        let mut row = 8usize;
        let mut count = 0usize;

        controller.iterate_dir(&volume, &root, |entry| {
            if count >= 8 {
                return;
            }

            let is_dir = entry.attributes.is_directory();
            write(row, 8, if is_dir { b"[D] " } else { b"[F] " }, if is_dir { CYAN } else { GREEN });

            let mut name = [b' '; 13];
            let mut len = 0usize;
            for byte in entry.name.base_name().iter().copied() {
                if byte == b' ' || len == 8 {
                    break;
                }
                name[len] = byte;
                len += 1;
            }

            let mut ext_len = 0usize;
            for byte in entry.name.extension().iter().copied() {
                if byte == b' ' || ext_len == 3 {
                    break;
                }
                if ext_len == 0 {
                    name[len] = b'.';
                    len += 1;
                }
                name[len] = byte;
                len += 1;
                ext_len += 1;
            }
            write(row, 13, &name[..len], WHITE);

            if is_dir {
                write(row, 48, b"<DIR>", CYAN);
            } else {
                let mut digits = [b' '; 10];
                let mut value = entry.size;
                let mut cursor = digits.len();
                if value == 0 {
                    cursor -= 1;
                    digits[cursor] = b'0';
                } else {
                    while value != 0 && cursor != 0 {
                        cursor -= 1;
                        digits[cursor] = b'0' + (value % 10) as u8;
                        value /= 10;
                    }
                }
                write(row, 48, &digits[cursor..], WHITE);
                write(row, 60, b"bytes", WHITE);
            }

            row += 2;
            count += 1;
        })?;

        // The controller and its handles are dropped after this one-shot listing.
        Ok(count)
    })();

    match result {
        Ok(count) => {
            write(4, 4, b"FAT VOLUME MOUNTED", GREEN);
            if count == 0 {
                write(8, 8, b"(root directory is empty)", WHITE);
            }
            write(39, 4, b"READ-ONLY  |  ROOT ENTRIES", CYAN);
        }
        Err(_) => show_mount_error(),
    }
}

/// Display a clear status when card initialization or FAT mounting fails.
pub(crate) fn show_mount_error() {
    write(4, 4, b"TF CARD NOT MOUNTED", RED);
    write(8, 8, b"Check card and FAT16/FAT32 format", WHITE);
    write(39, 4, b"SDMMC1  |  4-BIT  |  READ-ONLY", CYAN);
}

fn write(row: usize, column: usize, bytes: &[u8], foreground: u16) {
    for (offset, byte) in bytes.iter().copied().enumerate() {
        if column + offset >= crate::text::TEXT_COLUMNS {
            break;
        }
        crate::text::set_cell(
            row * crate::text::TEXT_COLUMNS + column + offset,
            if byte.is_ascii_graphic() || byte == b' ' { byte } else { b'?' },
            foreground,
            BLACK,
        );
    }
}
