//! Read-only KMD floppy-controller register model.
//!
//! Register writes only queue work. Call `service` from the foreground after
//! the CPU instruction batch; it performs FatFs/SDMMC reads and DMA then.
//! No SD-card access occurs in an interrupt handler or register accessor.

use crate::dvk_disk::DiskImages;

const CR_GO: u16 = 0o000001;
const CR_CMD_MASK: u16 = 0o000036;
const CR_CMD_READ: u16 = 0o000000;
const CR_DONE: u16 = 0o000040;
const CR_IE: u16 = 0o000100;
const CR_TR: u16 = 0o000200;
const CR_ADDR_MASK: u16 = 0o037400;
const CR_INIT: u16 = 0o040000;
const CR_ERR: u16 = 0o100000;

// Upstream SIMH defines the KMD interrupt class as IPL 5, source slot 28.
// The Qbus autoconfigurator assigns the actual register base and vector.
pub(crate) const INTERRUPT_PRIORITY_LEVEL: u8 = 5;
pub(crate) const INTERRUPT_SOURCE_SLOT: u8 = 28;
pub(crate) const INTERRUPT_VECTOR_CLASS: u16 =
    (INTERRUPT_PRIORITY_LEVEL as u16) * 32 + INTERRUPT_SOURCE_SLOT as u16;
pub(crate) const REGISTER_WINDOW_BYTES: u32 = 4;

const PARAMETER_BYTES: u32 = 8;
const SECTOR_BYTES: usize = 512;
const SECTORS_PER_TRACK: u32 = 10;
const HEADS: u32 = 2;
const CYLINDERS: u32 = 80;
const IMAGE_SECTORS: u32 = CYLINDERS * HEADS * SECTORS_PER_TRACK;

/// Guest physical memory operations needed by the KMD controller.
/// Implementations must reject out-of-range and unaligned word accesses.
pub(crate) trait KmdMemory {
    fn read_word(&self, address: u32) -> Option<u16>;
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
}

impl Kmd {
    pub(crate) const fn new() -> Self {
        Self {
            control: CR_DONE,
            data: 0,
            pending: None,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.control = CR_DONE;
        self.data = 0;
        self.pending = None;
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
            self.control |= CR_TR;
        }
    }

    /// KMD interrupt request level. The CPU interrupt controller can sample it
    /// after register writes and after service completion.
    pub(crate) const fn interrupt_requested(&self) -> bool {
        self.control & (CR_IE | CR_DONE) == (CR_IE | CR_DONE)
    }

    /// Execute one queued command from foreground context.
    /// Only READ (command 0) is supported; all other commands complete with ERR.
    pub(crate) fn service<M: KmdMemory>(
        &mut self,
        memory: &mut M,
        disks: &DiskImages,
    ) {
        let Some(command) = self.pending.take() else {
            return;
        };

        let success = if command.control & CR_CMD_MASK == CR_CMD_READ {
            self.service_read(memory, disks, command)
        } else {
            false
        };

        self.control |= CR_DONE;
        if success {
            self.control &= !CR_ERR;
        } else {
            self.control |= CR_ERR;
        }
    }

    fn service_read<M: KmdMemory>(
        &self,
        memory: &mut M,
        disks: &DiskImages,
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

        // KMD sector numbers are one-based. This initial implementation accepts
        // whole-sector transfers only, avoiding partial-sector buffering logic.
        if dma_address & 1 != 0
            || cylinder >= CYLINDERS
            || head >= HEADS
            || !(1..=SECTORS_PER_TRACK).contains(&sector)
            || byte_count == 0
            || byte_count % SECTOR_BYTES as u32 != 0
        {
            return false;
        }

        let sector_count = byte_count / SECTOR_BYTES as u32;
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
        for index in 0..sector_count {
            let Ok(lba) = u16::try_from(first_lba + index) else {
                return false;
            };
            if disks.read_sector(unit, lba, &mut sector_buffer).is_err() {
                return false;
            }
            let destination = dma_address + index * SECTOR_BYTES as u32;
            if !memory.write_bytes(destination, &sector_buffer) {
                return false;
            }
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
}
