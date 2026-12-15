//! DVK-3 DW hard-disk controller (КЗД 3.057.316).
//! Sector data is transferred through the 16-bit DATA register; SD-card
//! operations are deferred to the foreground service routine.

use crate::dvk_qbus::IOPAGE_BASE;

pub(crate) const REGISTER_BASE: u32 = IOPAGE_BASE + 0o014000;
pub(crate) const REGISTER_WINDOW_BYTES: u32 = 0o40;
pub(crate) const INTERRUPT_PRIORITY_LEVEL: u8 = 5;
pub(crate) const INTERRUPT_VECTOR: u16 = 0o300;

const ID: u32 = 0o000;
const ERR: u32 = 0o004;
const SECTOR: u32 = 0o006;
const DATA: u32 = 0o010;
const CYL: u32 = 0o012;
const HEAD: u32 = 0o014;
const CSR: u32 = 0o016;
const SI: u32 = 0o020;

const ERR_FAULT: u16 = 0o002000;
const ERR_ADDRESS: u16 = 0o010000;
const ERR_READ_MASK: u16 = 0o177400;
const ERR_WRITE_MASK: u16 = 0o000377;
const SECTOR_MASK: u16 = 0o177437;
const CYL_MASK: u16 = 0o001777;
const HEAD_MASK: u16 = 0o000007;

const CMD_TRK0: u16 = 0o000020;
const CMD_READ: u16 = 0o000040;
const CMD_WRITE: u16 = 0o000060;
const CMD_FORMAT: u16 = 0o000120;

const CSR_ERR: u16 = 0o000400;
const CSR_DRQ2: u16 = 0o004000;
const CSR_DONE: u16 = 0o010000;
const CSR_DRDY: u16 = 0o040000;
const CSR_READ_MASK: u16 = 0o177400;

const SI_DONE: u16 = 0o000001;
const SI_INIT: u16 = 0o000010;
const SI_IE: u16 = 0o000100;
const SI_DRQ1: u16 = 0o000200;
const SI_SMALL: u16 = 0o000400;
const SI_BUSY: u16 = 0o100000;
const SI_READ_MASK: u16 = 0o100711;
const SI_WRITE_MASK: u16 = 0o000510;

const SECTOR_BYTES: usize = 512;
const WORDS_PER_SECTOR: usize = 256;
const DWT_HZ: u32 = 480_000_000;
const SEEK_US: u32 = 2_000;
const STEP_US: u32 = 200;
const WORD_US: u32 = 2;
const INIT_US: u32 = 200_000;

pub(crate) trait DwDisk {
    fn dw_geometry(&self) -> Option<(u16, u8, u8)>;
    fn dw_read_sector(&self, lba: u32, buffer: &mut [u8; SECTOR_BYTES]) -> Result<(), ()>;
    fn dw_write_sector(&self, lba: u32, buffer: &[u8; SECTOR_BYTES]) -> Result<(), ()>;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation { None, Read, Write }
#[derive(Clone, Copy, PartialEq, Eq)]
enum Event { None, SeekZero, ReadSector, WriteSector }

pub(crate) struct Dw {
    err: u16,
    sector: u16,
    cylinder: u16,
    head: u16,
    csr: u16,
    si: u16,
    buffer: [u16; WORDS_PER_SECTOR],
    read_count: usize,
    write_count: usize,
    operation: Operation,
    format_track: bool,
    current_track: u16,
    event: Event,
    event_deadline: u32,
    word_pending: bool,
    word_deadline: u32,
    drqa: bool,
    drqb: bool,
}

impl Dw {
    pub(crate) const fn new() -> Self {
        Self {
            err: 0, sector: 0, cylinder: 0, head: 0, csr: 0, si: 0,
            buffer: [0; WORDS_PER_SECTOR],
            read_count: 0, write_count: 0, operation: Operation::None,
            format_track: false, current_track: 0, event: Event::None,
            event_deadline: 0, word_pending: false, word_deadline: 0,
            drqa: false, drqb: false,
        }
    }

    pub(crate) fn reset(&mut self, now: u32) { self.initialize(now); }

    fn initialize(&mut self, now: u32) {
        self.err = 0o040;
        self.sector = 0;
        self.cylinder = 0;
        self.head = 0;
        self.csr = CSR_DONE | CSR_DRDY;
        self.si = SI_BUSY;
        self.read_count = 0;
        self.write_count = 0;
        self.operation = Operation::None;
        self.format_track = false;
        self.word_pending = false;
        self.drqa = false;
        self.drqb = false;
        self.schedule(Event::SeekZero, now, INIT_US);
    }

    fn schedule(&mut self, event: Event, now: u32, delay_us: u32) {
        self.event = event;
        self.event_deadline = now.wrapping_add(delay_us.saturating_mul(DWT_HZ / 1_000_000));
    }

    fn schedule_word(&mut self, now: u32) {
        self.word_pending = true;
        self.word_deadline = now.wrapping_add(WORD_US * (DWT_HZ / 1_000_000));
    }

    #[inline]
    fn due(now: u32, deadline: u32) -> bool {
        now.wrapping_sub(deadline) as i32 >= 0
    }

    fn raise_done(&mut self) {
        self.si |= SI_DONE;
        if self.si & SI_IE != 0 { self.drqa = true; }
    }

    fn clear_done(&mut self) {
        self.si &= !SI_DONE;
        self.drqa = false;
    }

    fn raise_word_ready(&mut self) {
        self.si |= SI_DRQ1;
        if self.si & SI_IE != 0 { self.drqb = true; }
    }

    fn clear_word_ready(&mut self) {
        self.si &= !SI_DRQ1;
        self.drqb = false;
    }

    fn fail(&mut self) {
        self.si &= !SI_BUSY;
        self.csr &= !CSR_DRQ2;
        self.err |= ERR_ADDRESS;
        self.csr |= CSR_ERR;
        self.operation = Operation::None;
        self.format_track = false;
        self.word_pending = false;
        self.raise_done();
    }

    fn lba(&self, geometry: (u16, u8, u8)) -> Option<u32> {
        let (cylinders, heads, sectors) = geometry;
        let raw = (self.sector & 0o37) as u8;
        let sector = if raw == 0 { sectors } else { raw };
        if self.cylinder >= cylinders || self.head >= u16::from(heads)
            || sector == 0 || sector > sectors { return None; }
        Some((u32::from(self.cylinder) * u32::from(heads) + u32::from(self.head))
            * u32::from(sectors) + u32::from(sector - 1))
    }

    /// Advance timer-driven controller state; this method performs no storage I/O.
    pub(crate) fn advance(&mut self, now: u32) {
        if self.word_pending && Self::due(now, self.word_deadline) {
            self.word_pending = false;
            self.raise_word_ready();
        }
        if self.event == Event::SeekZero && Self::due(now, self.event_deadline) {
            self.event = Event::None;
            self.current_track = 0;
            self.si &= !SI_BUSY;
            self.raise_done();
        }
    }

    /// Complete due disk operations from foreground context.
    pub(crate) fn service<D: DwDisk>(&mut self, disks: &D, now: u32) {
        self.advance(now);
        if let Some((cylinders, _, _)) = disks.dw_geometry() {
            if cylinders <= 153 { self.si |= SI_SMALL; } else { self.si &= !SI_SMALL; }
        } else {
            self.si &= !SI_SMALL;
        }
        if !matches!(self.event, Event::ReadSector | Event::WriteSector)
            || !Self::due(now, self.event_deadline) { return; }
        let event = self.event;
        self.event = Event::None;
        let Some(geometry) = disks.dw_geometry() else { self.si &= !SI_SMALL; self.fail(); return; };
        if geometry.0 <= 153 { self.si |= SI_SMALL; } else { self.si &= !SI_SMALL; }
        let lba = if event == Event::WriteSector && self.format_track {
            0
        } else if let Some(lba) = self.lba(geometry) {
            lba
        } else {
            self.fail();
            return;
        };

        match event {
            Event::ReadSector => {
                let mut bytes = [0u8; SECTOR_BYTES];
                if disks.dw_read_sector(lba, &mut bytes).is_err() { self.fail(); return; }
                for (word, pair) in self.buffer.iter_mut().zip(bytes.chunks_exact(2)) {
                    *word = u16::from_le_bytes([pair[0], pair[1]]);
                }
                self.current_track = self.cylinder;
                self.read_count = 0;
                self.si &= !SI_BUSY;
                self.csr |= CSR_DRQ2;
                self.raise_word_ready();
            }
            Event::WriteSector => {
                self.write_count = 0;
                let mut ok = true;
                if self.format_track {
                    let zero = [0u8; SECTOR_BYTES];
                    for s in 1..=geometry.2 {
                        let lba = (u32::from(self.cylinder) * u32::from(geometry.1)
                            + u32::from(self.head)) * u32::from(geometry.2) + u32::from(s - 1);
                        if disks.dw_write_sector(lba, &zero).is_err() { ok = false; break; }
                    }
                } else {
                    let mut bytes = [0u8; SECTOR_BYTES];
                    for (pair, word) in bytes.chunks_exact_mut(2).zip(self.buffer.iter()) {
                        pair.copy_from_slice(&word.to_le_bytes());
                    }
                    ok = disks.dw_write_sector(lba, &bytes).is_ok();
                }
                self.format_track = false;
                if !ok { self.fail(); return; }
                self.current_track = self.cylinder;
                self.operation = Operation::None;
                self.si &= !SI_BUSY;
                self.csr &= !CSR_DRQ2;
                self.raise_done();
            }
            _ => {}
        }
    }

    pub(crate) fn read(&mut self, address: u32, now: u32) -> Option<u16> {
        if !(REGISTER_BASE..REGISTER_BASE + REGISTER_WINDOW_BYTES).contains(&address) {
            return None;
        }
        self.advance(now);
        let offset = (address - REGISTER_BASE) & !1;
        Some(match offset {
            ID => { self.clear_word_ready(); 0o401 }
            ERR => self.err & ERR_READ_MASK,
            SECTOR => { self.clear_done(); self.sector & SECTOR_MASK }
            DATA => {
                let value = self.buffer[self.read_count & 255];
                self.read_count += 1;
                self.clear_word_ready();
                if self.operation == Operation::Read && self.read_count >= WORDS_PER_SECTOR {
                    self.read_count = 0;
                    self.operation = Operation::None;
                    self.csr &= !CSR_DRQ2;
                    self.word_pending = false;
                    self.raise_done();
                } else {
                    if self.read_count >= WORDS_PER_SECTOR { self.read_count = 0; }
                    self.schedule_word(now);
                }
                value
            }
            CYL => self.cylinder & CYL_MASK,
            HEAD => self.head & HEAD_MASK,
            CSR => self.csr & CSR_READ_MASK,
            SI => self.si & SI_READ_MASK,
            _ => 0,
        })
    }

    pub(crate) fn write(&mut self, address: u32, value: u16, access: i32, now: u32) -> bool {
        if !(REGISTER_BASE..REGISTER_BASE + REGISTER_WINDOW_BYTES).contains(&address) { return false; }
        self.advance(now);
        if access != crate::dvk_qbus::ACCESS_WRITE
            && access != crate::dvk_qbus::ACCESS_WRITE_BYTE { return false; }
        let offset = (address - REGISTER_BASE) & !1;
        if access == crate::dvk_qbus::ACCESS_WRITE_BYTE && address & 1 != 0 && offset == CSR {
            return true;
        }
        let value = if access == crate::dvk_qbus::ACCESS_WRITE_BYTE {
            let old = self.peek(offset);
            if address & 1 != 0 { (old & 0xff) | ((value & 0xff) << 8) }
            else { (old & 0xff00) | (value & 0xff) }
        } else { value };

        match offset {
            ID => self.clear_word_ready(),
            ERR => self.err = (self.err & !ERR_WRITE_MASK) | (value & ERR_WRITE_MASK),
            SECTOR => {
                self.sector = (self.sector & !SECTOR_MASK) | (value & SECTOR_MASK);
                self.clear_done();
            }
            DATA => {
                self.buffer[self.write_count & 255] = value;
                self.write_count += 1;
                self.clear_word_ready();
                if self.operation == Operation::Write && self.write_count >= WORDS_PER_SECTOR {
                    self.si |= SI_BUSY;
                    self.word_pending = false;
                    let delay = SEEK_US.saturating_add(u32::from(self.current_track.abs_diff(self.cylinder)) * STEP_US);
                    self.schedule(Event::WriteSector, now, delay);
                } else {
                    if self.write_count >= WORDS_PER_SECTOR { self.write_count = 0; }
                    self.schedule_word(now);
                }
            }
            CYL => self.cylinder = value & CYL_MASK,
            HEAD => self.head = value & HEAD_MASK,
            CSR => {
                self.csr = (self.csr & !0o377) | (value & 0o377);
                self.clear_done();
                self.command(value & 0o377, now);
            }
            SI => {
                if value & SI_IE == 0 { self.drqa = false; self.drqb = false; }
                self.si = (self.si & !SI_WRITE_MASK) | (value & SI_WRITE_MASK);
                if value & SI_INIT != 0 { self.initialize(now); }
            }
            _ => {}
        }
        true
    }

    fn peek(&self, offset: u32) -> u16 {
        match offset {
            ID => 0o401, ERR => self.err, SECTOR => self.sector,
            DATA => self.buffer[self.read_count & 255], CYL => self.cylinder,
            HEAD => self.head, CSR => self.csr, SI => self.si, _ => 0,
        }
    }

    fn command(&mut self, command: u16, now: u32) {
        self.err &= !ERR_WRITE_MASK;
        self.csr &= !CSR_ERR;
        self.operation = Operation::None;
        self.word_pending = false;
        match command {
            CMD_TRK0 => {
                self.si |= SI_BUSY;
                let delay = SEEK_US.saturating_add(u32::from(self.current_track) * STEP_US);
                self.schedule(Event::SeekZero, now, delay);
            }
            CMD_READ => {
                self.operation = Operation::Read;
                self.si |= SI_BUSY;
                self.read_count = 0;
                let delay = SEEK_US.saturating_add(u32::from(self.current_track.abs_diff(self.cylinder)) * STEP_US);
                self.schedule(Event::ReadSector, now, delay);
            }
            CMD_WRITE | CMD_FORMAT => {
                self.format_track = command == CMD_FORMAT;
                self.operation = Operation::Write;
                self.csr |= CSR_DRQ2;
                self.write_count = 0;
                self.raise_word_ready();
            }
            _ => {
                self.err |= ERR_FAULT;
                self.csr |= CSR_ERR;
            }
        }
    }

    pub(crate) const fn interrupt_requested(&self) -> bool { self.drqa || self.drqb }

    pub(crate) fn acknowledge_interrupt(&mut self, vector: u16) {
        if vector == INTERRUPT_VECTOR {
            if self.drqa { self.drqa = false; } else { self.drqb = false; }
        }
    }
}
