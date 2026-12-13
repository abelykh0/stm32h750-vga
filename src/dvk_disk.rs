//! FAT floppy-image access over the board's SDMMC1 microSD slot.
//!
//! The SDMMC stream and FatFs configuration are adapted from the `files` branch.
//! Sector writes are serialized in the foreground KMD service.

use stm32h7xx_hal::{
    pac,
    sdmmc::{SdCard, Sdmmc},
};
use fatfs::{
    IoBase, OemCpConverter, Read as FatRead, Seek as FatSeek, SeekFrom,
    Write as FatWrite,
};

const SECTOR_SIZE: usize = 512;
const IMAGE_SECTORS: u16 = 80 * 2 * 10;
const IMAGE_SIZE: u64 = IMAGE_SECTORS as u64 * SECTOR_SIZE as u64;

const CONFIG_IMAGE: &str = "dvk3.ini";
static BOOT_UNIT: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);
pub(crate) fn configured_boot_unit()->u8{BOOT_UNIT.load(core::sync::atomic::Ordering::Relaxed)}
const NAME_CAP:usize=64;
#[derive(Clone,Copy)]
pub(crate) struct EmulatorConfig{names:[[u8;NAME_CAP];5],lens:[u8;5],pub(crate) boot_unit:u8,pub(crate) baud:u32,pub(crate) cpu_hz:u32}
impl EmulatorConfig{
 fn defaults()->Self{let mut c=Self{names:[[0;NAME_CAP];5],lens:[0;5],boot_unit:0,baud:9600,cpu_hz:8_000_000};c.name(0,"MY80_System.DSK");c.name(1,"MIX_SC_KCGD_MY.DSK");c.name(2,"MY2.DSK");c.name(3,"MY3.DSK");c.name(4,"rt11-dw.dsk");c}
 fn name(&mut self,i:usize,s:&str){if i>=5||s.is_empty()||s.len()>=NAME_CAP||!s.is_ascii()||s.bytes().any(|b|b==47||b==92||b==58){return;}self.names[i]=[0;NAME_CAP];self.names[i][..s.len()].copy_from_slice(s.as_bytes());self.lens[i]=s.len()as u8;}
 pub(crate) fn image_name(&self,i:usize)->&str{core::str::from_utf8(&self.names[i][..self.lens[i]as usize]).unwrap_or("")}
 fn load(fs: &FatFileSystem) -> Self {
        let mut c = Self::defaults();
        let Ok(mut file) = fs.root_dir().open_file(CONFIG_IMAGE) else {
            return c;
        };
        let mut b = [0u8; 1024];
        let Ok(n) = file.read(&mut b) else {
            return c;
        };
        drop(file);
        let Ok(src) = core::str::from_utf8(&b[..n]) else {
            return c;
        };

        let mut sec = "";
        for raw in src.lines() {
            let l = raw.trim();
            if l.is_empty() || l.starts_with(';') || l.starts_with('#') {
                continue;
            }
            if l.starts_with('[') && l.ends_with(']') {
                sec = l[1..l.len() - 1].trim();
                continue;
            }
            let Some((k, v)) = l.split_once('=') else {
                continue;
            };
            let (k, v) = (k.trim(), v.trim());

            if sec.eq_ignore_ascii_case("storage") {
                if k.eq_ignore_ascii_case("MY0") {
                    c.name(0, v);
                } else if k.eq_ignore_ascii_case("MY1") {
                    c.name(1, v);
                } else if k.eq_ignore_ascii_case("MY2") {
                    c.name(2, v);
                } else if k.eq_ignore_ascii_case("MY3") {
                    c.name(3, v);
                } else if k.eq_ignore_ascii_case("DW") {
                    c.name(4, v);
                } else if k.eq_ignore_ascii_case("BOOT") {
                    if v.eq_ignore_ascii_case("MY0") {
                        c.boot_unit = 0;
                    } else if v.eq_ignore_ascii_case("MY1") {
                        c.boot_unit = 1;
                    } else if v.eq_ignore_ascii_case("MY2") {
                        c.boot_unit = 2;
                    } else if v.eq_ignore_ascii_case("MY3") {
                        c.boot_unit = 3;
                    }
                }
            } else if sec.eq_ignore_ascii_case("system") {
                if let Some(x) = decimal(v) {
                    if k.eq_ignore_ascii_case("BAUD") && (300..=115200).contains(&x) {
                        c.baud = x;
                    }
                    if k.eq_ignore_ascii_case("CPU") && (100000..=100000000).contains(&x) {
                        c.cpu_hz = x;
                    }
                }
            }
        }
        c
    }
}
fn decimal(s:&str)->Option<u32>{if s.is_empty(){return None;}let mut n=0u32;for b in s.bytes(){if !b.is_ascii_digit(){return None;}n=n.checked_mul(10)?.checked_add((b-b'0')as u32)?;}Some(n)}
const DW_HEADS: u8 = 4;
const DW_SECTORS: u8 = 16;
const DW_TRACK_BYTES: u64 = DW_HEADS as u64 * DW_SECTORS as u64 * SECTOR_SIZE as u64;

/// ASCII-compatible OEM conversion is sufficient for the fixed image filename.
#[derive(Clone, Copy, Debug)]
struct ImageNameConverter;

impl OemCpConverter for ImageNameConverter {
    fn decode(&self, byte: u8) -> char {
        char::from(byte)
    }

    fn encode(&self, character: char) -> Option<u8> {
        let value = character as u32;
        (value <= u8::MAX as u32).then_some(value as u8)
    }
}

/// Byte-stream adapter over the HAL's polling SDMMC block API.
struct SdCardStream {
    sdmmc: Sdmmc<pac::SDMMC1, SdCard>,
    partition_start: u32,
    length: u64,
    position: u64,
    // Fixed scratch sector lives with the stream, not on the call stack.
    // Cache its LBA so repeated small FAT directory reads do not reread the
    // same physical 512-byte SD sector for every 32-byte directory entry.
    sector_buffer: [u8; SECTOR_SIZE],
    cached_sector: Option<u32>,
}

impl SdCardStream {
    /// Resolve the current byte position to its absolute SD-card sector and
    /// offset within that sector. Shared by the read and write adapters.
    fn current_sector_position(&self) -> Result<(u32, usize), ()> {
        let relative_sector = u32::try_from(self.position / SECTOR_SIZE as u64)
            .map_err(|_| ())?;
        let sector = self.partition_start.checked_add(relative_sector).ok_or(())?;
        let offset = (self.position % SECTOR_SIZE as u64) as usize;
        Ok((sector, offset))
    }

    fn new(sdmmc: Sdmmc<pac::SDMMC1, SdCard>) -> Self {
        let card_length = sdmmc.card().map(|card| card.size()).unwrap_or(0);
        let mut stream = Self {
            sdmmc,
            partition_start: 0,
            length: card_length,
            position: 0,
            sector_buffer: [0; SECTOR_SIZE],
            cached_sector: None,
        };

        // Read the partition table into the stream's fixed scratch sector.
        if stream.sdmmc.read_block(0, &mut stream.sector_buffer).is_ok()
            && stream.sector_buffer[510] == 0x55
            && stream.sector_buffer[511] == 0xAA
        {
            let sector0 = &stream.sector_buffer;
            let bytes_per_sector = u16::from_le_bytes([sector0[11], sector0[12]]);
            let sectors_per_cluster = sector0[13];
            let looks_like_bpb = bytes_per_sector == SECTOR_SIZE as u16
                && sectors_per_cluster.is_power_of_two()
                && sectors_per_cluster != 0
                && u16::from_le_bytes([sector0[14], sector0[15]]) != 0
                && sector0[16] != 0;

            if !looks_like_bpb {
                // MBR: select the first conventional FAT partition.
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
                            stream.partition_start = start;
                            stream.length = (u64::from(sectors) * SECTOR_SIZE as u64)
                                .min(card_length - start_bytes);
                            break;
                        }
                    }
                }
            }
        }

        stream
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
            let (sector, offset) = self.current_sector_position()?;
            let remaining = available - completed;

            if offset == 0 && remaining >= SECTOR_SIZE {
                let blocks = remaining / SECTOR_SIZE;
                let bytes = blocks * SECTOR_SIZE;
                self.sdmmc.read_blocks(
                    sector,
                    &mut buffer[completed..completed + bytes],
                ).map_err(|_| ())?;
                self.cached_sector = None;
                self.position += bytes as u64;
                completed += bytes;
            } else {
                if self.cached_sector != Some(sector) {
                    self.sdmmc.read_block(sector, &mut self.sector_buffer).map_err(|_| ())?;
                    self.cached_sector = Some(sector);
                }
                let count = (SECTOR_SIZE - offset).min(remaining);
                buffer[completed..completed + count]
                    .copy_from_slice(&self.sector_buffer[offset..offset + count]);
                self.position += count as u64;
                completed += count;
            }
        }

        Ok(completed)
    }
}

impl FatWrite for SdCardStream {
    fn write(&mut self, buffer: &[u8]) -> Result<usize, Self::Error> {
        if buffer.is_empty() || self.position >= self.length {
            return Ok(0);
        }

        let available = (self.length - self.position).min(buffer.len() as u64) as usize;
        let mut completed = 0usize;
        while completed < available {
            let (sector, offset) = self.current_sector_position()?;
            let count = (SECTOR_SIZE - offset).min(available - completed);

            if offset != 0 || count != SECTOR_SIZE {
                if self.cached_sector != Some(sector) {
                    self.sdmmc.read_block(sector, &mut self.sector_buffer).map_err(|_| ())?;
                }
                self.sector_buffer[offset..offset + count]
                    .copy_from_slice(&buffer[completed..completed + count]);
                self.sdmmc.write_block(sector, &self.sector_buffer).map_err(|_| ())?;
            } else {
                let block: &[u8; SECTOR_SIZE] = buffer[completed..completed + SECTOR_SIZE]
                    .try_into().map_err(|_| ())?;
                self.sdmmc.write_block(sector, block).map_err(|_| ())?;
            }

            self.cached_sector = None;
            self.position += count as u64;
            completed += count;
        }
        Ok(completed)
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        // The polling SDMMC block-write API completes synchronously.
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

/// Read the FAT READ_ONLY attribute from a root-directory entry.
/// Match either its long filename or its 8.3 short filename: images such as
/// MY2.DSK and MY3.DSK may have no LFN entry at all.
fn image_is_read_only(
    filesystem: &FatFileSystem,
    target_name: &str,
) -> Result<bool, ()> {
    let target = target_name.as_bytes();
    for result in filesystem.root_dir().iter() {
        let entry = result.map_err(|_| ())?;

        let long_name_matches = entry.long_file_name_as_ucs2_units().is_some_and(|name| {
            name.len() == target.len()
                && name.iter().zip(target.iter()).all(|(unit, byte)| {
                    *unit <= 0x7f && (*unit as u8).eq_ignore_ascii_case(byte)
                })
        });
        let short_name = entry.short_file_name_as_bytes();
        let short_name_matches = short_name.len() == target.len()
            && short_name
                .iter()
                .zip(target.iter())
                .all(|(byte, expected)| byte.eq_ignore_ascii_case(expected));

        if long_name_matches || short_name_matches {
            return Ok(entry.attributes().bits() & 0x01 != 0);
        }
    }
    Err(())
}

type FatFileSystem =
    fatfs::FileSystem<SdCardStream, fatfs::DefaultTimeProvider, ImageNameConverter>;
type KmdFile = fatfs::File<'static, SdCardStream, fatfs::DefaultTimeProvider, ImageNameConverter>;

// Keep the FAT volume at a stable address for the lifetime of the firmware.
// The open KMD File below borrows this filesystem and is retained for the
// entire emulator session. Mount is intentionally a one-time operation.
static mut FILESYSTEM: core::mem::MaybeUninit<FatFileSystem> =
    core::mem::MaybeUninit::uninit();
static mut FILESYSTEM_MOUNTED: bool = false;

/// Read the editable INI file from the mounted FAT volume.
pub(crate) fn read_settings_text(buffer: &mut [u8]) -> Result<usize, ()> {
    unsafe {
        if !*core::ptr::addr_of!(FILESYSTEM_MOUNTED) { return Err(()); }
        let fs = &*core::ptr::addr_of!(FILESYSTEM).cast::<FatFileSystem>();
        let mut file = fs.root_dir().open_file(CONFIG_IMAGE).map_err(|_| ())?;
        let count = file.read(buffer).map_err(|_| ())?;
        if count == buffer.len() {
            let mut extra = [0u8; 1];
            if file.read(&mut extra).map_err(|_| ())? != 0 {
                drop(file);
                return Err(());
            }
        }
        drop(file);
        Ok(count)
    }
}

/// Replace the INI file contents. The caller must have dropped all image handles.
pub(crate) fn write_settings_text(bytes: &[u8]) -> Result<(), ()> {
    unsafe {
        if !*core::ptr::addr_of!(FILESYSTEM_MOUNTED) { return Err(()); }
        let fs = &*core::ptr::addr_of!(FILESYSTEM).cast::<FatFileSystem>();
        let mut file = fs.root_dir().create_file(CONFIG_IMAGE).map_err(|_| ())?;
        let mut offset = 0usize;
        while offset < bytes.len() {
            let count = file.write(&bytes[offset..]).map_err(|_| ())?;
            if count == 0 { return Err(()); }
            offset += count;
        }
        file.flush().map_err(|_| ())?;
        drop(file);
        Ok(())
    }
}

/// Result of loading the MC1201.02 monitor ROM from the FAT root directory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum MonitorRomStatus {
    Missing,
    InvalidSize,
    ReadError,
    StorageUnavailable,
}

/// Raw 8 KiB КР1801РЕ2-055 image expected as 055.ROM.
const MONITOR_ROM_IMAGE: &str = "055.ROM";
const MONITOR_ROM_SIZE: usize = 8 * 1024;

/// Mounted FAT volume and four persistent KMD image handles.
pub(crate) struct DiskImages {
    file0: core::cell::RefCell<KmdFile>,
    file1: core::cell::RefCell<KmdFile>,
    file2: core::cell::RefCell<KmdFile>,
    file3: core::cell::RefCell<KmdFile>,
    read_only0: bool,
    read_only1: bool,
    read_only2: bool,
    read_only3: bool,
    dw_file: Option<core::cell::RefCell<KmdFile>>,
    dw_cylinders: u16,
    dw_read_only: bool,
    config: EmulatorConfig,
}

impl DiskImages {
    /// Mount the FAT volume. The SD card must already have been initialized.
    pub(crate) fn mount(
        sdmmc: Sdmmc<pac::SDMMC1, SdCard>,
    ) -> Result<Self, ()> {
        // SAFETY: the firmware mounts this volume exactly once, before the
        // emulator starts. Keeping it in static storage gives the retained
        // File handle a stable 'static borrow; it is never moved or unmounted.
        unsafe {
            if *core::ptr::addr_of!(FILESYSTEM_MOUNTED) {
                return Err(());
            }
            let stream = SdCardStream::new(sdmmc);
            let filesystem = fatfs::FileSystem::new(
                stream,
                fatfs::FsOptions::new().oem_cp_converter(ImageNameConverter),
            ).map_err(|_| ())?;
            let fs_ptr = core::ptr::addr_of_mut!(FILESYSTEM).cast::<FatFileSystem>();
            fs_ptr.write(filesystem);
            // Mark storage initialized before creating the borrowed file handle;
            // even a later open/validation failure must not reinitialize it.
            *core::ptr::addr_of_mut!(FILESYSTEM_MOUNTED) = true;
            let fs: &'static FatFileSystem = &*fs_ptr;
            let config = EmulatorConfig::load(fs);
            BOOT_UNIT.store(config.boot_unit, core::sync::atomic::Ordering::Relaxed);
            let read_only0 = image_is_read_only(fs, config.image_name(0))?;
            let read_only1 = image_is_read_only(fs, config.image_name(1))?;
            let read_only2 = image_is_read_only(fs, config.image_name(2))?;
            let read_only3 = image_is_read_only(fs, config.image_name(3))?;
            let file0 = fs.root_dir().open_file(config.image_name(0)).map_err(|_| ())?;
            let file1 = fs.root_dir().open_file(config.image_name(1)).map_err(|_| ())?;
            let file2 = fs.root_dir().open_file(config.image_name(2)).map_err(|_| ())?;
            let file3 = fs.root_dir().open_file(config.image_name(3)).map_err(|_| ())?;

            // Optional DW hard disk: default 4 heads, 16 sectors, 512 bytes.
            let dw_read_only = image_is_read_only(fs, config.image_name(4)).unwrap_or(false);
            let dw_open = fs.root_dir().open_file(config.image_name(4)).ok().and_then(|mut file| {
                let bytes = file.seek(SeekFrom::End(0)).ok()?;
                let cylinders = bytes / DW_TRACK_BYTES;
                if cylinders == 0 || cylinders > 1024 { return None; }
                Some((core::cell::RefCell::new(file), cylinders as u16))
            });
            let (dw_file, dw_cylinders) = match dw_open {
                Some((file, cylinders)) => (Some(file), cylinders),
                None => (None, 0),
            };
            let result = Self {
                file0: core::cell::RefCell::new(file0),
                file1: core::cell::RefCell::new(file1),
                file2: core::cell::RefCell::new(file2),
                file3: core::cell::RefCell::new(file3),
                read_only0,
                read_only1,
                read_only2,
                read_only3,
                dw_file,
                dw_cylinders,
                dw_read_only,
                config,
            };
            for unit in 0..=3 {
                let image_length = result.file_mut(unit)?.seek(SeekFrom::End(0)).map_err(|_| ())?;
                if image_length != IMAGE_SIZE {
                    return Err(());
                }
            }
            Ok(result)
        }
    }

    /// Reopen emulator image handles against the already-mounted FAT volume.
    /// This is used after leaving the settings editor; SDMMC and FAT are not remounted.
    pub(crate) fn reopen_from_mounted() -> Result<Self, ()> {
        unsafe {
            if !*core::ptr::addr_of!(FILESYSTEM_MOUNTED) {
                return Err(());
            }
            let fs_ptr = core::ptr::addr_of!(FILESYSTEM).cast::<FatFileSystem>();
            let fs: &'static FatFileSystem = &*fs_ptr;
            let config = EmulatorConfig::load(fs);
            BOOT_UNIT.store(config.boot_unit, core::sync::atomic::Ordering::Relaxed);
            let read_only0 = image_is_read_only(fs, config.image_name(0))?;
            let read_only1 = image_is_read_only(fs, config.image_name(1))?;
            let read_only2 = image_is_read_only(fs, config.image_name(2))?;
            let read_only3 = image_is_read_only(fs, config.image_name(3))?;
            let file0 = fs.root_dir().open_file(config.image_name(0)).map_err(|_| ())?;
            let file1 = fs.root_dir().open_file(config.image_name(1)).map_err(|_| ())?;
            let file2 = fs.root_dir().open_file(config.image_name(2)).map_err(|_| ())?;
            let file3 = fs.root_dir().open_file(config.image_name(3)).map_err(|_| ())?;
            let dw_read_only = image_is_read_only(fs, config.image_name(4)).unwrap_or(false);
            let dw_open = fs.root_dir().open_file(config.image_name(4)).ok().and_then(|mut file| {
                let bytes = file.seek(SeekFrom::End(0)).ok()?;
                let cylinders = bytes / DW_TRACK_BYTES;
                if cylinders == 0 || cylinders > 1024 { return None; }
                Some((core::cell::RefCell::new(file), cylinders as u16))
            });
            let (dw_file, dw_cylinders) = match dw_open {
                Some((file, cylinders)) => (Some(file), cylinders),
                None => (None, 0),
            };
            let result = Self {
                file0: core::cell::RefCell::new(file0),
                file1: core::cell::RefCell::new(file1),
                file2: core::cell::RefCell::new(file2),
                file3: core::cell::RefCell::new(file3),
                read_only0, read_only1, read_only2, read_only3,
                dw_file, dw_cylinders, dw_read_only, config,
            };
            for unit in 0..=3 {
                let image_length = result.file_mut(unit)?.seek(SeekFrom::End(0)).map_err(|_| ())?;
                if image_length != IMAGE_SIZE { return Err(()); }
            }
            Ok(result)
        }
    }

    /// Access the retained file handle. All disk service is serialized in the
    /// foreground emulator loop; no ISR or concurrent caller may access it.
    fn file_mut(&self, unit: u8) -> Result<core::cell::RefMut<'_, KmdFile>, ()> {
        // KMD storage is foreground-only. RefCell also detects accidental
        // reentrant access instead of permitting aliased mutable file handles.
        match unit {
            0 => self.file0.try_borrow_mut().map_err(|_| ()),
            1 => self.file1.try_borrow_mut().map_err(|_| ()),
            2 => self.file2.try_borrow_mut().map_err(|_| ()),
            3 => self.file3.try_borrow_mut().map_err(|_| ()),
            _ => Err(()),
        }
    }

    /// Load the raw 8 KiB monitor image once. The local file handle is
    /// dropped before returning; CPU execution never accesses FAT/SDMMC.
    pub(crate) fn load_monitor_rom(
        &self,
        buffer: &mut [u8; MONITOR_ROM_SIZE],
    ) -> Result<(), MonitorRomStatus> {
        let mut file = unsafe {
            let fs_ptr = core::ptr::addr_of!(FILESYSTEM).cast::<FatFileSystem>();
            if !*core::ptr::addr_of!(FILESYSTEM_MOUNTED) {
                return Err(MonitorRomStatus::StorageUnavailable);
            }
            (&*fs_ptr).root_dir().open_file(MONITOR_ROM_IMAGE)
                .map_err(|_| MonitorRomStatus::Missing)?
        };

        let mut offset = 0usize;
        while offset < buffer.len() {
            let count = file.read(&mut buffer[offset..])
                .map_err(|_| MonitorRomStatus::ReadError)?;
            if count == 0 {
                return Err(MonitorRomStatus::InvalidSize);
            }
            offset += count;
        }

        // Reject oversized files too; only an exact raw 8192-byte image is valid.
        let mut extra = [0u8; 1];
        if file.read(&mut extra).map_err(|_| MonitorRomStatus::ReadError)? != 0 {
            return Err(MonitorRomStatus::InvalidSize);
        }
        drop(file);
        Ok(())
    }

    /// Return the configured image name and its FAT read-only state.
    pub(crate) fn config(&self)->EmulatorConfig{self.config}

    pub(crate) fn image_status(&self, unit: u8) -> Option<(&str, bool)> {
        match unit {
            0 => Some((self.config.image_name(0), self.read_only0)),
            1 => Some((self.config.image_name(1), self.read_only1)),
            2 => Some((self.config.image_name(2), self.read_only2)),
            3 => Some((self.config.image_name(3), self.read_only3)),
            _ => None,
        }
    }

    /// Optional DW image status: file name, write protection, cylinder count.
    pub(crate) fn dw_image_status(&self) -> Option<(&str, bool, u16)> {
        self.dw_file.as_ref().map(|_| (self.config.image_name(4), self.dw_read_only, self.dw_cylinders))
    }

    fn dw_file_mut(&self) -> Result<core::cell::RefMut<'_, KmdFile>, ()> {
        self.dw_file.as_ref().ok_or(())?.try_borrow_mut().map_err(|_| ())
    }

    pub(crate) fn read_dw_sector(&self, lba: u32, buffer: &mut [u8; SECTOR_SIZE]) -> Result<(), ()> {
        if lba >= u32::from(self.dw_cylinders) * u32::from(DW_HEADS) * u32::from(DW_SECTORS) { return Err(()); }
        let mut file = self.dw_file_mut()?;
        file.seek(SeekFrom::Start(u64::from(lba) * SECTOR_SIZE as u64)).map_err(|_| ())?;
        if file.read(buffer).map_err(|_| ())? != SECTOR_SIZE { return Err(()); }
        Ok(())
    }

    pub(crate) fn write_dw_sector(&self, lba: u32, buffer: &[u8; SECTOR_SIZE]) -> Result<(), ()> {
        if self.dw_read_only || lba >= u32::from(self.dw_cylinders) * u32::from(DW_HEADS) * u32::from(DW_SECTORS) { return Err(()); }
        let mut file = self.dw_file_mut()?;
        file.seek(SeekFrom::Start(u64::from(lba) * SECTOR_SIZE as u64)).map_err(|_| ())?;
        let mut written = 0usize;
        while written < SECTOR_SIZE {
            let count = file.write(&buffer[written..]).map_err(|_| ())?;
            if count == 0 { return Err(()); }
            written += count;
        }
        file.flush().map_err(|_| ())?;
        Ok(())
    }

    /// Read one 512-byte sector from KMD unit 0 or unit 1.
    pub(crate) fn read_sector(
        &self,
        unit: u8,
        sector: u16,
        buffer: &mut [u8; SECTOR_SIZE],
    ) -> Result<(), ()> {
        if unit > 3 || sector >= IMAGE_SECTORS {
            return Err(());
        }

        let mut file = self.file_mut(unit)?;
        file.seek(SeekFrom::Start(u64::from(sector) * SECTOR_SIZE as u64))
            .map_err(|_| ())?;
        let count = file.read(buffer).map_err(|_| ())?;
        if count != SECTOR_SIZE {
            return Err(());
        }
        Ok(())
    }

    /// Write one complete sector without changing the fixed image length.
    pub(crate) fn write_sector(
        &self,
        unit: u8,
        sector: u16,
        buffer: &[u8; SECTOR_SIZE],
    ) -> Result<(), ()> {
        if unit > 3 || sector >= IMAGE_SECTORS || (match unit {
            0 => self.read_only0,
            1 => self.read_only1,
            2 => self.read_only2,
            3 => self.read_only3,
            _ => true,
        }) {
            return Err(());
        }

        let mut file = self.file_mut(unit)?;
        file.seek(SeekFrom::Start(u64::from(sector) * SECTOR_SIZE as u64))
            .map_err(|_| ())?;
        let mut written = 0usize;
        while written < SECTOR_SIZE {
            let count = file.write(&buffer[written..]).map_err(|_| ())?;
            if count == 0 {
                return Err(());
            }
            written += count;
        }
        file.flush().map_err(|_| ())?;
        Ok(())
    }
}

impl crate::dvk_kmd::KmdDisk for DiskImages {
    fn is_read_only(&self, unit: u8) -> bool {
        match unit {
            0 => self.read_only0,
            1 => self.read_only1,
            2 => self.read_only2,
            3 => self.read_only3,
            _ => true,
        }
    }

    fn read_sector(
        &self,
        unit: u8,
        sector: u16,
        buffer: &mut [u8; 512],
    ) -> Result<(), ()> {
        DiskImages::read_sector(self, unit, sector, buffer)
    }

    fn write_sector(
        &self,
        unit: u8,
        sector: u16,
        buffer: &[u8; 512],
    ) -> Result<(), ()> {
        DiskImages::write_sector(self, unit, sector, buffer)
    }
}


impl crate::dvk_dw::DwDisk for DiskImages {
    fn dw_geometry(&self) -> Option<(u16, u8, u8)> {
        (self.dw_cylinders != 0).then_some((self.dw_cylinders, DW_HEADS, DW_SECTORS))
    }
    fn dw_read_sector(&self, lba: u32, buffer: &mut [u8; 512]) -> Result<(), ()> {
        DiskImages::read_dw_sector(self, lba, buffer)
    }
    fn dw_write_sector(&self, lba: u32, buffer: &[u8; 512]) -> Result<(), ()> {
        DiskImages::write_dw_sector(self, lba, buffer)
    }
}
