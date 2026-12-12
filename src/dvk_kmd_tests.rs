//! Unit tests for the KMD implementation.

#[cfg(test)]
mod tests {
    use super::*;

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
        // Parameter block: unit 0, DMA address 01000, CHS 0/0/1, one word.
        memory.bytes[2..4].copy_from_slice(&0o1000u16.to_le_bytes());
        memory.bytes[4..6].copy_from_slice(&1u16.to_le_bytes());
        memory.bytes[6..8].copy_from_slice(&1u16.to_le_bytes());
        memory.bytes[0o1000 as usize..0o1002 as usize].copy_from_slice(&[0x34, 0x12]);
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
