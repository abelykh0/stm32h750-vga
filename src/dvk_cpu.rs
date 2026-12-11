//! Initialization and execution boundary for the embedded PDP-11 CPU core.
//!
//! Initialization binds the fixed guest RAM and resets CPU state. Execution is
//! deliberately opt-in: the foreground scheduler must call `run_slice` only
//! after guest PC/PSW and device-service ordering have been established.

static LAST_KEY_EVENT: core::sync::atomic::AtomicU16 = core::sync::atomic::AtomicU16::new(0xFFFF);
static LAST_CONSOLE_BYTE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0xFF);
static ETX_INPUT_COUNT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
// Console vector 060 before guest execution and immediately before F12/STOP.
static VECTOR60_BASE_PC: core::sync::atomic::AtomicU16 = core::sync::atomic::AtomicU16::new(0);
static VECTOR60_BASE_PSW: core::sync::atomic::AtomicU16 = core::sync::atomic::AtomicU16::new(0);
static VECTOR60_STOP_PC: core::sync::atomic::AtomicU16 = core::sync::atomic::AtomicU16::new(0);
static VECTOR60_STOP_PSW: core::sync::atomic::AtomicU16 = core::sync::atomic::AtomicU16::new(0);
static STOP_GUEST_PC: core::sync::atomic::AtomicU16 = core::sync::atomic::AtomicU16::new(0);
static STOP_GUEST_PSW: core::sync::atomic::AtomicU16 = core::sync::atomic::AtomicU16::new(0);

/// Read an aligned word from physical guest RAM for diagnostics.
fn read_guest_word(address: usize) -> u16 {
    let word = address / 2;
    // SAFETY: address is a fixed, aligned vector address within 56-KiB RAM.
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(crate::dvk_cpu_ram::pdp11_embedded_ram[word])) }
}

fn capture_stop_state() {
    use core::sync::atomic::Ordering;
    VECTOR60_STOP_PC.store(read_guest_word(0o60), Ordering::Relaxed);
    VECTOR60_STOP_PSW.store(read_guest_word(0o62), Ordering::Relaxed);
    STOP_GUEST_PC.store(program_counter(), Ordering::Relaxed);
    STOP_GUEST_PSW.store(unsafe { pdp11_embedded_get_psw() }, Ordering::Relaxed);
}
// KOI-7 N0/N1 character-set selection, controlled by the RUS/LAT key.
static RUSSIAN_MODE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);
// Alt/AR2 is a prefix key: apply it to the next translated terminal key.
static AR2_PENDING: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

unsafe extern "C" {
    fn cpu_reset(device: *mut core::ffi::c_void) -> i32;
    fn pdp11_embedded_memory_size() -> u32;
    fn pdp11_embedded_set_instruction_budget(instructions: u32);
    fn pdp11_embedded_set_pc(address: u16) -> i32;
    fn pdp11_embedded_get_pc() -> u16;
    fn pdp11_embedded_get_psw() -> u16;
    fn pdp11_embedded_prepare_boot(unit: u16) -> i32;
    fn pdp11_embedded_write_bytes(address: u32, source: *const u8, length: u32) -> i32;
    fn pdp11_embedded_set_interrupt(priority_level: u8, vector: u16);
    fn pdp11_embedded_clear_interrupt();
    fn pdp11_embedded_request_halt();
    fn sim_instr() -> i32;
}

/// Initialize CPU state and verify that the linked C core sees the SRAM1 RAM.
pub(crate) fn initialize() -> bool {
    // cpu_reset's embedded implementation accepts a null DEVICE pointer and
    // binds M to the statically allocated SRAM1 guest-memory array.
    let status = unsafe { cpu_reset(core::ptr::null_mut()) };
    status == 0
        && unsafe { pdp11_embedded_memory_size() }
            == crate::dvk_cpu_ram::PDP11_MEMORY_BYTES as u32
}

/// Set the guest's initial or next instruction-fetch address.
///
/// The address must be even and leave room for a 16-bit instruction in RAM.
pub(crate) fn set_entry_point(address: u16) -> bool {
    unsafe { pdp11_embedded_set_pc(address) == 1 }
}

/// Return the last PC committed by the interpreter.
pub(crate) fn program_counter() -> u16 {
    unsafe { pdp11_embedded_get_pc() }
}

/// Execute at most `instructions` guest instructions.
///
/// This function does not schedule devices, poll input, or wait for real time.
/// The caller must service foreground devices and republish pending interrupts
/// between slices. It is intentionally not called during startup.
pub(crate) fn run_slice(instructions: u32) -> i32 {
    // The C side clamps zero to one and caps the budget at INT32_MAX.
    unsafe {
        pdp11_embedded_set_instruction_budget(instructions);
        sim_instr()
    }
}


/// Load KMD unit 0's boot sector at physical address zero and prepare the
/// CPU exactly as SIMH's KMD boot routine does.
pub(crate) fn load_boot_sector<D: crate::dvk_kmd::KmdDisk>(disks: &D, unit: u8) -> bool {
    let mut sector = [0u8; 512];
    if disks.read_sector(unit, 0, &mut sector).is_err() {
        return false;
    }

    // The sector is copied only after the complete disk read succeeds.
    unsafe {
        pdp11_embedded_write_bytes(0, sector.as_ptr(), sector.len() as u32) == 1
            && pdp11_embedded_prepare_boot(unit as u16) == 1
    }
}

/// Queue one translated byte and retain it for the on-screen keyboard diagnostic.
#[inline]
/// Translate the host's US-QWERTY key symbol to the DVK's KOI-7 N1
/// Russian keyboard layout. The terminal converts these bytes to CP1251
/// glyphs on output, so input must be encoded in the same KOI-7 alphabet.
#[inline]
fn qwerty_to_koi7_russian(byte: u8) -> u8 {
    let uppercase = byte.is_ascii_uppercase()
        || matches!(byte, b':' | b'"' | b'{' | b'}' | b'<' | b'>');
    let lower = byte.to_ascii_lowercase();
    let code = match lower {
        b'a' => 0x46, // ф
        b'b' => 0x49, // и
        b'c' => 0x53, // с
        b'd' => 0x57, // в
        b'e' => 0x55, // у
        b'f' => 0x41, // а
        b'g' => 0x50, // п
        b'h' => 0x52, // р
        b'i' => 0x5B, // ш
        b'j' => 0x4F, // о
        b'k' => 0x4C, // л
        b'l' => 0x44, // д
        b'm' => 0x58, // ь
        b'n' => 0x54, // т
        b'o' => 0x5D, // щ
        b'p' => 0x5A, // з
        b'q' => 0x4A, // й
        b'r' => 0x4B, // к
        b's' => 0x59, // ы
        b't' => 0x45, // е
        b'u' => 0x47, // г
        b'v' => 0x4D, // м
        b'w' => 0x43, // ц
        b'x' => 0x5E, // ч
        b'y' => 0x4E, // н
        b'z' => 0x51, // я
        b'[' | b'{' => 0x48, // х
        b']' | b'}' => 0x5F, // ъ
        b';' | b':' => 0x56, // ж
        b'\'' | b'"' => 0x5C, // э
        b',' | b'<' => 0x42, // б
        b'.' | b'>' => 0x40, // ю
        _ => return byte,
    };
    if uppercase { code + 0x20 } else { code }
}

fn queue_console_byte(byte: u8) {
    LAST_CONSOLE_BYTE.store(byte, core::sync::atomic::Ordering::Relaxed);
    if byte == 0x03 {
        ETX_INPUT_COUNT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    }
    crate::dvk_qbus::queue_console_input(byte);
}

/// Poll PS/2 and enqueue translated characters for the guest DL11 receiver.
fn service_keyboard_input(terminal: &crate::dvk_terminal::Terminal) {
    // TIM3 performs the time-critical bit sampling. This foreground consumer
    // translates completed key events and forwards bytes to the guest DL11.
    while let Some(key) = crate::ps2_keyboard::take_key_event() {
        LAST_KEY_EVENT.store(key, core::sync::atomic::Ordering::Relaxed);
        if key == crate::ps2_keyboard::KEY_AR2 {
            AR2_PENDING.store(1, core::sync::atomic::Ordering::Relaxed);
            continue;
        }
        if key == crate::ps2_keyboard::KEY_AR1 {
            AR2_PENDING.store(0, core::sync::atomic::Ordering::Relaxed);
            queue_console_byte(0x10);
            continue;
        }
        if AR2_PENDING.swap(0, core::sync::atomic::Ordering::Relaxed) != 0 {
            let command = match key {
                crate::ps2_keyboard::KEY_UP => Some(b'A'),
                crate::ps2_keyboard::KEY_DOWN => Some(b'B'),
                crate::ps2_keyboard::KEY_RIGHT => Some(b'C'),
                crate::ps2_keyboard::KEY_LEFT => Some(b'D'),
                byte if byte <= 0xFF => Some(byte as u8),
                _ => None,
            };
            if let Some(command) = command {
                queue_console_byte(0x11);
                queue_console_byte(command);
                continue;
            }
        }
        match key {
            crate::ps2_keyboard::KEY_UP => {
                if terminal.is_native_15ie() {
                    queue_console_byte(0x1C);
                } else {
                    for byte in [0x1B, b'A'] { queue_console_byte(byte); }
                }
            }
            crate::ps2_keyboard::KEY_DOWN => {
                if terminal.is_native_15ie() {
                    queue_console_byte(0x0A);
                } else {
                    for byte in [0x1B, b'B'] { queue_console_byte(byte); }
                }
            }
            crate::ps2_keyboard::KEY_RIGHT => {
                if terminal.is_native_15ie() {
                    queue_console_byte(0x19);
                } else {
                    for byte in [0x1B, b'C'] { queue_console_byte(byte); }
                }
            }
            crate::ps2_keyboard::KEY_LEFT => {
                if terminal.is_native_15ie() {
                    queue_console_byte(0x08);
                } else {
                    for byte in [0x1B, b'D'] { queue_console_byte(byte); }
                }
            }
            crate::ps2_keyboard::KEY_ENTER => queue_console_byte(0x0D),
            crate::ps2_keyboard::KEY_ESCAPE => queue_console_byte(0x1B),
            crate::ps2_keyboard::KEY_STOP => {
                capture_stop_state();
                write_stop_vector_diagnostic(5);
                unsafe { pdp11_embedded_request_halt() };
            },
            // RUS/LAT are local keyboard-layout selectors on the 15IE.
            // They change how subsequent physical keypresses are encoded;
            // they are not characters sent to the PDP-11. SO/SI are handled
            // separately on the terminal output path to select display charset.
            crate::ps2_keyboard::KEY_RUS => {
                RUSSIAN_MODE.store(1, core::sync::atomic::Ordering::Relaxed);
            }
            crate::ps2_keyboard::KEY_LAT => {
                RUSSIAN_MODE.store(0, core::sync::atomic::Ordering::Relaxed);
            }
            crate::ps2_keyboard::KEY_PS => queue_console_byte(0x0A), // LF, not normalized to CR.
            crate::ps2_keyboard::KEY_C1 => queue_console_byte(0x01), // С1: SOH.
            byte if byte <= 0xFF => {
                let mut byte = byte as u8;
                if RUSSIAN_MODE.load(core::sync::atomic::Ordering::Relaxed) != 0 {
                    byte = qwerty_to_koi7_russian(byte);
                }
                if crate::ps2_keyboard::is_ctrl_down() {
                    // СУ clears bits 6 and 5 of the seven-bit character code.
                    // This is the standard control-key mapping (ASCII & 0x1F).
                    queue_console_byte(byte & 0x1F);
                } else {
                    queue_console_byte(match byte { 0x0A => 0x0D, 0x08 => 0x7F, _ => byte });
                }
            }
            _ => {}
        }
    }
}

/// Run bounded PDP-11 slices, then service storage and republish the KMD IRQ.
/// SDMMC/FatFs access stays in this foreground loop, never in an ISR.
pub(crate) fn run_boot_loop<D: crate::dvk_kmd::KmdDisk>(
    disks: &D,
    terminal: &mut crate::dvk_terminal::Terminal,
) -> ! {
    let mut memory = crate::dvk_cpu_memory::CpuPhysicalMemory;

    VECTOR60_BASE_PC.store(read_guest_word(0o60), core::sync::atomic::Ordering::Relaxed);
    VECTOR60_BASE_PSW.store(read_guest_word(0o62), core::sync::atomic::Ordering::Relaxed);

    // Publish an initial sample immediately on entering the boot loop. This
    // distinguishes failure to enter the loop from a guest that stops early.
    crate::dvk_qbus::reset_io_trace();
    write_cursor_diagnostic(4, terminal);

    // Keep foreground slices short so storage, console and interrupt service
    // remain responsive. The guest CPU is paced independently of VGA refresh.
    const SLICE_INSTRUCTIONS: u32 = 16;

    // Conservative temporary calibration: 100 kguest instructions/s.
    // The earlier 500 k/s estimate was not verified against the actual DVK-2
    // CPU variant and made timing-sensitive games run too quickly. This
    // uniform rate is a calibration knob until per-instruction timing exists.
    const CPU_INSTRUCTIONS_PER_SECOND: u32 = 100_000;
    const CPU_CYCLES_PER_INSTRUCTION: u32 = 480_000_000 / CPU_INSTRUCTIONS_PER_SECOND;
    const CPU_SLICE_CYCLES: u32 = SLICE_INSTRUCTIONS * CPU_CYCLES_PER_INSTRUCTION;

    // The DVK line clock runs at 50 Hz. SIMH's TTI keyboard service is
    // independently coscheduled at the 60-Hz terminal polling cadence.
    // DWT runs at 480 MHz.
    const CLOCK_PERIOD_CYCLES: u32 = 480_000_000 / 50;
    const TTI_POLL_PERIOD_CYCLES: u32 = 480_000_000 / 60;
    let start_cycles = cortex_m::peripheral::DWT::cycle_count();
    let mut next_cpu_deadline = start_cycles;
    let mut next_clock_tick = start_cycles.wrapping_add(CLOCK_PERIOD_CYCLES);
    let mut next_tti_poll = start_cycles.wrapping_add(TTI_POLL_PERIOD_CYCLES);
    let mut next_diag_update = start_cycles.wrapping_add(48_000_000); // 100 ms

    loop {
        let result = run_slice(SLICE_INSTRUCTIONS);
        if result != 0 {
            // A SIMH stop reason indicates an unhandled guest trap or CPU stop.
            write_cursor_diagnostic(4, terminal);
            let message = b"PDP BOOT STOP";
            for (column, character) in message.iter().copied().enumerate() {
                crate::text::set_cell(
                    3 * crate::text::TEXT_COLUMNS + column,
                    character,
                    0xF800,
                    0x001F,
                );
            }
            loop {
                core::hint::spin_loop();
            }
        }

        let now = cortex_m::peripheral::DWT::cycle_count();
        if crate::dvk_qbus::take_clock_restart() {
            next_clock_tick = now.wrapping_add(CLOCK_PERIOD_CYCLES);
        }
        if now.wrapping_sub(next_clock_tick) as i32 >= 0 {
            crate::dvk_qbus::clock_tick();
            next_clock_tick = next_clock_tick.wrapping_add(CLOCK_PERIOD_CYCLES);
            // Do not emit a burst of catch-up clock interrupts after a long
            // foreground stall; the original clock service schedules one next event.
            if now.wrapping_sub(next_clock_tick) as i32 >= 0 {
                next_clock_tick = now.wrapping_add(CLOCK_PERIOD_CYCLES);
            }
        }
        // Stage newly received PS/2 characters before the regular TTI poll.
        service_keyboard_input(terminal);
        let tti_poll_requested = crate::dvk_qbus::take_tti_poll_request();
        if tti_poll_requested || now.wrapping_sub(next_tti_poll) as i32 >= 0 {
            crate::dvk_qbus::poll_console_input(now);
            if !tti_poll_requested {
                next_tti_poll = next_tti_poll.wrapping_add(TTI_POLL_PERIOD_CYCLES);
                if now.wrapping_sub(next_tti_poll) as i32 >= 0 {
                    next_tti_poll = now.wrapping_add(TTI_POLL_PERIOD_CYCLES);
                }
            }
        }

        if now.wrapping_sub(next_diag_update) as i32 >= 0 {
            write_cursor_diagnostic(4, terminal);
            next_diag_update = now.wrapping_add(48_000_000);
        }
        crate::dvk_qbus::service_foreground(&mut memory, disks);
        crate::dvk_qbus::drain_console_output(terminal, cortex_m::peripheral::DWT::cycle_count());
        terminal.poll();

        match crate::dvk_qbus::pending_interrupt() {
            Some((level, vector)) => unsafe {
                pdp11_embedded_set_interrupt(level, vector);
            },
            None => unsafe {
                pdp11_embedded_clear_interrupt();
            },
        }

        // Limit sustained guest execution to the conservative calibration
        // rate above. Device/storage work consumes this same wall-clock budget.
        // If the foreground falls behind, rebase rather than catch-up bursts.
        next_cpu_deadline = next_cpu_deadline.wrapping_add(CPU_SLICE_CYCLES);
        let mut pace_now = cortex_m::peripheral::DWT::cycle_count();
        while (pace_now.wrapping_sub(next_cpu_deadline) as i32) < 0 {
            core::hint::spin_loop();
            pace_now = cortex_m::peripheral::DWT::cycle_count();
        }
        if (pace_now.wrapping_sub(next_cpu_deadline) as i32) >= CPU_SLICE_CYCLES as i32 {
            next_cpu_deadline = pace_now;
        }
    }
}


/// Show the original and pre-STOP contents of PDP-11 console vector 060.
fn write_stop_vector_diagnostic(row: usize) {
    use core::sync::atomic::Ordering;
    fn put(base: usize, column: usize, bytes: &[u8]) {
        for (offset, byte) in bytes.iter().copied().enumerate() {
            crate::text::set_cell(base + column + offset, byte, 0xFFFF, 0x001F);
        }
    }
    fn put_hex(base: usize, column: usize, value: u16) {
        for offset in 0..4 {
            let shift = (3 - offset) * 4;
            let nibble = ((value >> shift) & 0x0F) as u8;
            let byte = if nibble < 10 { b'0' + nibble } else { b'A' + nibble - 10 };
            crate::text::set_cell(base + column + offset, byte, 0xFFFF, 0x001F);
        }
    }
    let base = row * crate::text::TEXT_COLUMNS;
    put(base, 0, b"V060 BASE=");
    put_hex(base, 10, VECTOR60_BASE_PC.load(Ordering::Relaxed));
    put(base, 14, b"/");
    put_hex(base, 15, VECTOR60_BASE_PSW.load(Ordering::Relaxed));
    put(base, 20, b" STOP=");
    put_hex(base, 26, VECTOR60_STOP_PC.load(Ordering::Relaxed));
    put(base, 30, b"/");
    put_hex(base, 31, VECTOR60_STOP_PSW.load(Ordering::Relaxed));
    put(base, 36, b" PC=");
    put_hex(base, 40, STOP_GUEST_PC.load(Ordering::Relaxed));
    put(base, 46, b" PSW=");
    put_hex(base, 51, STOP_GUEST_PSW.load(Ordering::Relaxed));

    // Dump 48 words to include the receiver ISR's exit path.
    let handler = VECTOR60_STOP_PC.load(Ordering::Relaxed) as usize;
    for index in 0..48 {
        let row_offset = 1 + index / 4;
        let column = 10 + (index % 4) * 10;
        let line = (row + row_offset) * crate::text::TEXT_COLUMNS;
        if index % 4 == 0 {
            let offset = index * 2;
            put(line, 0, b"ISR +");
            put_hex(line, 5, offset as u16);
            put(line, 9, b":");
        }
        put_hex(line, column, read_guest_word(handler + index * 2));
    }
}

/// Show the keyboard-to-DL11 receive path on a reserved diagnostic row.
fn write_cursor_diagnostic(row: usize, _terminal: &crate::dvk_terminal::Terminal) {
    use core::sync::atomic::Ordering;

    fn put(base: usize, column: usize, bytes: &[u8]) {
        for (offset, byte) in bytes.iter().copied().enumerate() {
            crate::text::set_cell(base + column + offset, byte, 0xFFFF, 0x001F);
        }
    }
    fn put_hex(base: usize, column: usize, value: u32, digits: usize) {
        for offset in 0..digits {
            let shift = (digits - offset - 1) * 4;
            let nibble = ((value >> shift) & 0x0F) as u8;
            let byte = if nibble < 10 { b'0' + nibble } else { b'A' + nibble - 10 };
            crate::text::set_cell(base + column + offset, byte, 0xFFFF, 0x001F);
        }
    }

    let base = row * crate::text::TEXT_COLUMNS;
    let key = LAST_KEY_EVENT.load(Ordering::Relaxed) as u32;
    let byte = LAST_CONSOLE_BYTE.load(Ordering::Relaxed) as u32;
    let (rx_data, rx_done, rx_ie, queued, read_count, last_read, read_trace,
        csr_read_count, csr_last_read, csr_last_pc, csr_read_trace) = crate::dvk_qbus::input_trace();
    let rx_status = ((rx_done as u32) << 1) | rx_ie as u32;

    put(base, 0, b"KEY=");
    put_hex(base, 4, key, 4);
    put(base, 9, b"BYTE=");
    put_hex(base, 14, byte, 2);
    put(base, 17, b"RX=");
    put_hex(base, 20, rx_status, 2);
    put(base, 23, b"DATA=");
    put_hex(base, 28, rx_data as u32, 2);
    put(base, 31, b"Q=");
    put_hex(base, 33, queued as u32, 2);
    put(base, 36, b"READ=");
    put_hex(base, 41, read_count, 8);
    put(base, 50, b"LAST=");
    put_hex(base, 55, last_read as u32, 2);
    put(base, 59, b"HIST=");
    for (index, (byte, pc)) in read_trace.iter().copied().enumerate() {
        let column = 64 + index * 9;
        put_hex(base, column, byte as u32, 2);
        put(base, column + 2, b"@");
        put_hex(base, column + 3, pc as u32, 4);
        if index != 3 { put(base, column + 7, b" "); }
    }
    put(base, 103, b"CSR=");
    put_hex(base, 107, csr_read_count, 8);
    put(base, 116, b"/");
    put_hex(base, 117, csr_last_read as u32, 2);
    put(base, 119, b"@");
    put_hex(base, 120, csr_last_pc as u32, 4);
    for (index, (status, pc)) in csr_read_trace.iter().copied().enumerate() {
        let column = 126 + index * 8;
        put_hex(base, column, status as u32, 2);
        put(base, column + 2, b"@");
        put_hex(base, column + 3, pc as u32, 4);
    }
}
