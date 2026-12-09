//! KMD floppy-controller register model.
//!
//! Register writes only queue work. Call `service` from the foreground after
//! the CPU instruction batch; it performs FatFs/SDMMC reads and DMA then.
//! No SD-card access occurs in an interrupt handler or register accessor.


const CR_GO: u16 = 0o000001;
const CR_CMD_MASK: u16 = 0o000036;
const CR_CMD_READ: u16 = 0o000000;
const CR_CMD_WRITE: u16 = 0o000002;
const CR_CMD_WRITE_MARK: u16 = 0o000006;
const CR_CMD_FORMAT: u16 = 0o000014;
const CR_CMD_FORMAT_WRITE: u16 = 0o000032;
const CR_CMD_FORMAT_IBM: u16 = 0o000034;
const CR_CMD_READ_STATUS: u16 = 0o000022;

// ROM 092 internal error/status word: bit 0 means write-protected media.
const STATUS_WRITE_PROTECTED: u16 = 0o000001;
const CR_DONE: u16 = 0o000040;
const CR_IE: u16 = 0o000100;
const CR_TR: u16 = 0o000200;
const CR_ADDR_MASK: u16 = 0o037400;
const CR_INIT: u16 = 0o040000;
const CR_ERR: u16 = 0o100000;

// DVK-specific SIMH map: KMD is IPL 5 with fixed vector 0170.
pub(crate) const INTERRUPT_PRIORITY_LEVEL: u8 = 5;
pub(crate) const INTERRUPT_VECTOR: u16 = 0o170;
pub(crate) const REGISTER_WINDOW_BYTES: u32 = 4;

const PARAMETER_BYTES: u32 = 8;
const SECTOR_BYTES: usize = 512;
const SECTORS_PER_TRACK: u32 = 10;
const HEADS: u32 = 2;
const CYLINDERS: u32 = 80;
const IMAGE_SECTORS: u32 = CYLINDERS * HEADS * SECTORS_PER_TRACK;

/// Read-only sector source used by the KMD controller.
pub(crate) trait KmdDisk {
    fn read_sector(&self, unit: u8, sector: u16, buffer: &mut [u8; 512]) -> Result<(), ()>;
    fn write_sector(&self, unit: u8, sector: u16, buffer: &[u8; 512]) -> Result<(), ()>;
    fn is_read_only(&self, unit: u8) -> bool;
}

/// Guest physical memory operations needed by the KMD controller.
/// Implementations must reject out-of-range and unaligned word accesses.
pub(crate) trait KmdMemory {
    fn read_word(&self, address: u32) -> Option<u16>;
    fn read_bytes(&self, address: u32, bytes: &mut [u8]) -> bool;
    fn write_bytes(&mut self, address: u32, bytes: &[u8]) -> bool;
    fn byte_len(&self) -> u32;
}

#[derive(Clone, Copy)]
struct PendingCommand {
    control: u16,
    parameter_address: u32,
}

/// Firmware-side model of the two-register KMD controller.
pub(crate) struct Kmd {
    control: u16,
    data: u16,
    pending: Option<PendingCommand>,
    status: u16,
}

impl Kmd {
    pub(crate) const fn new() -> Self {
        Self {
            control: CR_DONE,
            data: 0,
            pending: None,
            status: 0,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.control = CR_DONE;
        self.data = 0;
        self.pending = None;
        self.status = 0;
    }

    /// Read a register in the controller's four-byte Qbus I/O window.
    /// The caller dispatches the KMD window before calling this method.
    pub(crate) fn read_register(&self, address: u32) -> u16 {
        if address & 2 != 0 { self.data } else { self.control }
    }

    /// Write a register. A DR write after GO queues a transaction for service.
    pub(crate) fn write_register(&mut self, address: u32, value: u16) {
        if address & 2 != 0 {
            self.data = value;
            if self.control & CR_TR != 0 {
                self.control &= !CR_TR;
                let parameter_address = u32::from(self.data)
                    | (u32::from(self.control & CR_ADDR_MASK) << 8);
                self.pending = Some(PendingCommand {
                    control: self.control,
                    parameter_address,
                });
            }
            return;
        }

        self.control = (self.control & (CR_DONE | CR_TR | CR_ERR))
            | (value & !(CR_GO | CR_DONE | CR_TR | CR_INIT | CR_ERR));

        if value & CR_INIT != 0 {
            self.reset();
        } else if value & CR_GO != 0 {
            self.pending = None;
            self.control &= !(CR_DONE | CR_ERR);
            if self.control & CR_CMD_MASK == CR_CMD_READ_STATUS {
                // ROM 092 handles READ ERROR STATUS before requesting the
                // parameter address, so this command has no TR handshake.
                self.pending = Some(PendingCommand {
                    control: self.control,
                    parameter_address: 0,
                });
            } else {
                self.control |= CR_TR;
            }
        }
    }

    /// KMD interrupt request level. The CPU interrupt controller can sample it
    /// after register writes and after service completion.
    pub(crate) const fn interrupt_requested(&self) -> bool {
        self.control & (CR_IE | CR_DONE) == (CR_IE | CR_DONE)
    }

    /// Execute one queued command from foreground context.
    /// READ (0), WRITE (1), and READ ERROR STATUS (9) are supported.
    pub(crate) fn service<M: KmdMemory, D: KmdDisk>(
        &mut self,
        memory: &mut M,
        disks: &D,
    ) {
        let Some(command) = self.pending.take() else {
            return;
        };

        let command_code = command.control & CR_CMD_MASK;
        let success = match command_code {
            CR_CMD_READ => {
                self.status = 0;
                self.service_read(memory, disks, command)
            }
            CR_CMD_READ_STATUS => {
                // ROM 092 command 11 (host KMD command 9) returns its
                // internal error/status word in the data register.
                self.data = self.status;
                true
            }
            CR_CMD_WRITE => {
                self.status = 0;
                self.service_write(memory, disks, command)
            }
            CR_CMD_WRITE_MARK | CR_CMD_FORMAT | CR_CMD_FORMAT_WRITE | CR_CMD_FORMAT_IBM => {
                self.status = 0;
                self.service_write_rejected(memory, disks, command)
            }
            _ => {
                self.status = 0;
                false
            }
        };

        self.control |= CR_DONE;
        if success {
            self.control &= !CR_ERR;
        } else {
            self.control |= CR_ERR;
        }
    }

    fn service_write<M: KmdMemory, D: KmdDisk>(
        &mut self,
        memory: &M,
        disks: &D,
        command: PendingCommand,
    ) -> bool {
        let pa = command.parameter_address;
        if pa & 1 != 0
            || pa.checked_add(PARAMETER_BYTES).is_none()
            || pa + PARAMETER_BYTES > memory.byte_len()
        {
            return false;
        }

        let Some(param0) = memory.read_word(pa) else { return false };
        let Some(param1) = memory.read_word(pa + 2) else { return false };
        let Some(param2) = memory.read_word(pa + 4) else { return false };
        let Some(param3) = memory.read_word(pa + 6) else { return false };

        let unit = (param0 & 0x0003) as u8;
        let head = u32::from((param0 >> 2) & 1);
        let dma_address = (u32::from(param0 & 0xff00) << 8) | u32::from(param1);
        let sector = u32::from(param2 & 0x00ff);
        let cylinder = u32::from(param2 >> 8);
        let byte_count = u32::from(param3) * 2;

        if disks.is_read_only(unit) {
            self.status |= STATUS_WRITE_PROTECTED;
            return false;
        }
        if dma_address & 1 != 0 || byte_count == 0 {
            return false;
        }

        let sector_count = (byte_count + SECTOR_BYTES as u32 - 1)
            / SECTOR_BYTES as u32;
        let Some(first_lba) = chs_to_lba(cylinder, head, sector) else {
            return false;
        };
        let Some(last_lba) = first_lba.checked_add(sector_count) else {
            return false;
        };
        let Some(dma_end) = dma_address.checked_add(byte_count) else {
            return false;
        };
        if last_lba > IMAGE_SECTORS || dma_end > memory.byte_len() {
            return false;
        }

        let mut sector_buffer = [0u8; SECTOR_BYTES];
        let mut remaining = byte_count;
        for index in 0..sector_count {
            let Ok(lba) = u16::try_from(first_lba + index) else {
                return false;
            };
            let count = remaining.min(SECTOR_BYTES as u32) as usize;
            if count != SECTOR_BYTES
                && disks.read_sector(unit, lba, &mut sector_buffer).is_err()
            {
                return false;
            }
            let source = dma_address + index * SECTOR_BYTES as u32;
            if !memory.read_bytes(source, &mut sector_buffer[..count])
                || disks.write_sector(unit, lba, &sector_buffer).is_err()
            {
                return false;
            }
            remaining -= count as u32;
        }
        true
    }

    fn service_write_rejected<M: KmdMemory, D: KmdDisk>(
        &mut self,
        memory: &M,
        disks: &D,
        command: PendingCommand,
    ) -> bool {
        // The command parameter block starts with the drive selector in the
        // low two bits. Only report WPR when the selected image's FAT entry
        // actually carries the READ_ONLY attribute.
        let pa = command.parameter_address;
        if pa & 1 != 0 || pa.checked_add(2).is_none() || pa + 2 > memory.byte_len() {
            return false;
        }
        let Some(param0) = memory.read_word(pa) else {
            return false;
        };
        let unit = (param0 & 0x0003) as u8;
        if disks.is_read_only(unit) {
            self.status |= STATUS_WRITE_PROTECTED;
        }
        false
    }

    fn service_read<M: KmdMemory, D: KmdDisk>(
        &self,
        memory: &mut M,
        disks: &D,
        command: PendingCommand,
    ) -> bool {
        let pa = command.parameter_address;
        if pa & 1 != 0
            || pa.checked_add(PARAMETER_BYTES).is_none()
            || pa + PARAMETER_BYTES > memory.byte_len()
        {
            return false;
        }

        let Some(param0) = memory.read_word(pa) else { return false };
        let Some(param1) = memory.read_word(pa + 2) else { return false };
        let Some(param2) = memory.read_word(pa + 4) else { return false };
        let Some(param3) = memory.read_word(pa + 6) else { return false };

        let unit = (param0 & 0x0003) as u8;
        let head = u32::from((param0 >> 2) & 1);
        let dma_address = (u32::from(param0 & 0xff00) << 8) | u32::from(param1);
        let sector = u32::from(param2 & 0x00ff);
        let cylinder = u32::from(param2 >> 8);
        let byte_count = u32::from(param3) * 2;

        // KMD sector numbers are one-based. The word count can describe a
        // partial final sector, so round the storage read up to full sectors.
        if dma_address & 1 != 0 || byte_count == 0 {
            return false;
        }

        let sector_count = (byte_count + SECTOR_BYTES as u32 - 1)
            / SECTOR_BYTES as u32;
        let Some(first_lba) = chs_to_lba(cylinder, head, sector) else {
            return false;
        };
        let Some(last_lba) = first_lba.checked_add(sector_count) else {
            return false;
        };
        let Some(dma_end) = dma_address.checked_add(byte_count) else {
            return false;
        };
        if last_lba > IMAGE_SECTORS || dma_end > memory.byte_len() {
            return false;
        }

        let mut sector_buffer = [0u8; SECTOR_BYTES];
        let mut remaining = byte_count;
        for index in 0..sector_count {
            let Ok(lba) = u16::try_from(first_lba + index) else {
                return false;
            };
            if disks.read_sector(unit, lba, &mut sector_buffer).is_err() {
                return false;
            }
            let count = remaining.min(SECTOR_BYTES as u32) as usize;
            let destination = dma_address + index * SECTOR_BYTES as u32;
            if !memory.write_bytes(destination, &sector_buffer[..count]) {
                return false;
            }
            remaining -= count as u32;
        }

        true
    }
}


/// Convert the KMD's one-based CHS address into a zero-based image LBA.
fn chs_to_lba(cylinder: u32, head: u32, sector: u32) -> Option<u32> {
    if cylinder >= CYLINDERS || head >= HEADS || !(1..=SECTORS_PER_TRACK).contains(&sector) {
        return None;
    }
    Some((cylinder * HEADS + head) * SECTORS_PER_TRACK + sector - 1)
}

#[cfg(test)]
mod tests {
    use super::chs_to_lba;

    #[test]
    fn chs_maps_first_and_last_sectors() {
        assert_eq!(chs_to_lba(0, 0, 1), Some(0));
        assert_eq!(chs_to_lba(0, 0, 10), Some(9));
        assert_eq!(chs_to_lba(0, 1, 1), Some(10));
        assert_eq!(chs_to_lba(79, 1, 10), Some(9599));
    }

    #[test]
    fn chs_rejects_out_of_range_fields() {
        assert_eq!(chs_to_lba(80, 0, 1), None);
        assert_eq!(chs_to_lba(0, 2, 1), None);
        assert_eq!(chs_to_lba(0, 0, 0), None);
        assert_eq!(chs_to_lba(0, 0, 11), None);
    }

    struct TestMemory {
        bytes: [u8; 1024],
    }

    impl KmdMemory for TestMemory {
        fn read_word(&self, address: u32) -> Option<u16> {
            let offset = address as usize;
            let pair = self.bytes.get(offset..offset.checked_add(2)?)?;
            Some(u16::from_le_bytes([pair[0], pair[1]]))
        }

        fn read_bytes(&self, address: u32, bytes: &mut [u8]) -> bool {
            let start = address as usize;
            let Some(end) = start.checked_add(bytes.len()) else { return false };
            let Some(source) = self.bytes.get(start..end) else { return false };
            bytes.copy_from_slice(source);
            true
        }

        fn write_bytes(&mut self, address: u32, bytes: &[u8]) -> bool {
            let start = address as usize;
            let Some(end) = start.checked_add(bytes.len()) else { return false };
            let Some(destination) = self.bytes.get_mut(start..end) else { return false };
            destination.copy_from_slice(bytes);
            true
        }

        fn byte_len(&self) -> u32 {
            self.bytes.len() as u32
        }
    }

    struct TestDisk {
        sector: core::cell::RefCell<[u8; 512]>,
        read_only: bool,
    }

    impl KmdDisk for TestDisk {
        fn read_sector(&self, unit: u8, sector: u16, buffer: &mut [u8; 512]) -> Result<(), ()> {
            if unit != 0 || sector != 0 { return Err(()); }
            buffer.copy_from_slice(&self.sector.borrow()[..]);
            Ok(())
        }

        fn write_sector(&self, unit: u8, sector: u16, buffer: &[u8; 512]) -> Result<(), ()> {
            if unit != 0 || sector != 0 || self.read_only { return Err(()); }
            self.sector.borrow_mut().copy_from_slice(buffer);
            Ok(())
        }

        fn is_read_only(&self, unit: u8) -> bool {
            unit == 0 && self.read_only
        }
    }

    fn write_test_command() -> (TestMemory, PendingCommand) {
        let mut memory = TestMemory { bytes: [0; 1024] };
        // Parameter block: unit 0, DMA address 02000, CHS 0/0/1, one word.
        memory.bytes[2..4].copy_from_slice(&0o2000u16.to_le_bytes());
        memory.bytes[4..6].copy_from_slice(&1u16.to_le_bytes());
        memory.bytes[6..8].copy_from_slice(&1u16.to_le_bytes());
        memory.bytes[0o2000 as usize..0o2002 as usize].copy_from_slice(&[0x34, 0x12]);
        let command = PendingCommand {
            control: CR_CMD_WRITE,
            parameter_address: 0,
        };
        (memory, command)
    }

    #[test]
    fn writes_guest_words_and_preserves_partial_sector_tail() {
        let (memory, command) = write_test_command();
        let disk = TestDisk {
            sector: core::cell::RefCell::new([0xA5; 512]),
            read_only: false,
        };
        let mut controller = Kmd::new();
        assert!(controller.service_write(&memory, &disk, command));
        let written = disk.sector.borrow();
        assert_eq!(&written[..2], &[0x34, 0x12]);
        assert!(written[2..].iter().all(|byte| *byte == 0xA5));
    }

    #[test]
    fn rejects_write_to_read_only_image_and_sets_status() {
        let (memory, command) = write_test_command();
        let disk = TestDisk {
            sector: core::cell::RefCell::new([0xA5; 512]),
            read_only: true,
        };
        let mut controller = Kmd::new();
        assert!(!controller.service_write(&memory, &disk, command));
        assert_eq!(controller.status & STATUS_WRITE_PROTECTED, STATUS_WRITE_PROTECTED);
        assert!(disk.sector.borrow().iter().all(|byte| *byte == 0xA5));
    }
}
