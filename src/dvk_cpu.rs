//! Initialization and execution boundary for the embedded PDP-11 CPU core.
//!
//! Initialization binds the fixed guest RAM and resets CPU state. Execution is
//! deliberately opt-in: the foreground scheduler must call `run_slice` only
//! after guest PC/PSW and device-service ordering have been established.

static LAST_KEY_EVENT: core::sync::atomic::AtomicU16 = core::sync::atomic::AtomicU16::new(0xFFFF);
static LAST_CONSOLE_BYTE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0xFF);
static ETX_INPUT_COUNT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
// KOI-7 N0/N1 character-set selection, controlled by the RUS/LAT key.
static RUSSIAN_MODE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

unsafe extern "C" {
    fn cpu_reset(device: *mut core::ffi::c_void) -> i32;
    fn pdp11_embedded_memory_size() -> u32;
    fn pdp11_embedded_set_instruction_budget(instructions: u32);
    fn pdp11_embedded_set_pc(address: u16) -> i32;
    fn pdp11_embedded_get_pc() -> u16;
    fn pdp11_embedded_get_register(register_number: u32, value: *mut u16) -> i32;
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


/// Run the RAM-resident CPU smoke test.
///
/// The test writes `MOV #012345,R0; INC R0` at address zero, executes
/// exactly two instructions, then checks R0 and the committed PC. It replaces
/// the first six bytes of guest RAM and leaves the CPU at the test's exit PC.
pub(crate) fn run_instruction_smoke_test() -> bool {
    const PROGRAM: [u16; 3] = [0o12700, 0o12345, 0o05200];
    let ram = core::ptr::addr_of_mut!(crate::dvk_cpu_ram::pdp11_embedded_ram)
        .cast::<u16>();

    for (index, instruction) in PROGRAM.iter().enumerate() {
        // SAFETY: this opt-in test exclusively owns guest RAM before execution.
        unsafe { core::ptr::write_volatile(ram.add(index), *instruction) };
    }

    if !set_entry_point(0) || run_slice(2) != 0 || program_counter() != 6 {
        return false;
    }

    let mut r0 = 0u16;
    unsafe { pdp11_embedded_get_register(0, &mut r0) == 1 && r0 == 0o12346 }
}


/// Execute a real PDP-11 absolute-address read from the mapped KMD control
/// register. With the MMU disabled, virtual 0172140 maps to the physical
/// DVK-2 Qbus address 017772140.
pub(crate) fn run_qbus_read_smoke_test() -> bool {
    const TEST_PC: u16 = 8;
    const KMD_CONTROL_VIRTUAL: u16 = 0o172140;
    const PROGRAM: [u16; 2] = [
        0o13700, // MOV @#0172140,R0 (absolute source, register destination)
        KMD_CONTROL_VIRTUAL,
    ];

    let ram = core::ptr::addr_of_mut!(crate::dvk_cpu_ram::pdp11_embedded_ram)
        .cast::<u16>();
    for (index, instruction) in PROGRAM.iter().enumerate() {
        // SAFETY: the bounded startup test owns guest RAM while the CPU is stopped.
        unsafe { core::ptr::write_volatile(ram.add((TEST_PC as usize / 2) + index), *instruction) };
    }

    if !set_entry_point(TEST_PC) || run_slice(1) != 0 || program_counter() != TEST_PC + 4 {
        return false;
    }

    let mut r0 = 0u16;
    unsafe { pdp11_embedded_get_register(0, &mut r0) == 1 && r0 == 0o40 }
}


/// Exercise guest writes to the KMD control register and verify its interrupt
/// request is asserted by IE|DONE and cleared when IE is removed.
pub(crate) fn run_qbus_write_smoke_test() -> bool {
    const TEST_PC: u16 = 16;
    const KMD_CONTROL_VIRTUAL: u16 = 0o172140;
    const PROGRAM: [u16; 8] = [
        0o12737, // MOV #0100,@#0172140: enable KMD interrupt while DONE is set
        0o00100,
        KMD_CONTROL_VIRTUAL,
        0o13700, // MOV @#0172140,R0
        KMD_CONTROL_VIRTUAL,
        0o12737, // MOV #0,@#0172140: clear interrupt enable
        0,
        KMD_CONTROL_VIRTUAL,
    ];

    let ram = core::ptr::addr_of_mut!(crate::dvk_cpu_ram::pdp11_embedded_ram)
        .cast::<u16>();
    for (index, instruction) in PROGRAM.iter().enumerate() {
        // SAFETY: the bounded startup test owns guest RAM while the CPU is stopped.
        unsafe { core::ptr::write_volatile(ram.add((TEST_PC as usize / 2) + index), *instruction) };
    }

    // First instruction writes IE=1. KMD starts with DONE=1, so IRQ must assert.
    if !set_entry_point(TEST_PC)
        || run_slice(1) != 0
        || program_counter() != TEST_PC + 6
        || crate::dvk_qbus::pending_interrupt()
            != Some((crate::dvk_kmd::INTERRUPT_PRIORITY_LEVEL, crate::dvk_kmd::INTERRUPT_VECTOR))
    {
        return false;
    }

    // Read back the control register: DONE (040) | IE (0100) = 0140.
    if run_slice(1) != 0 || program_counter() != TEST_PC + 10 {
        return false;
    }
    let mut r0 = 0u16;
    if unsafe { pdp11_embedded_get_register(0, &mut r0) != 1 || r0 != 0o140 } {
        return false;
    }

    // Disable IE and verify the level-sensitive request is no longer pending.
    run_slice(1) == 0
        && program_counter() == TEST_PC + 16
        && crate::dvk_qbus::pending_interrupt().is_none()
}


/// Exercise the KMD GO/TR/DR handshake through guest PDP-11 instructions.
/// The DR write queues a command but deliberately does not service storage.
pub(crate) fn run_kmd_command_handshake_smoke_test() -> bool {
    const TEST_PC: u16 = 32;
    const KMD_CONTROL_VIRTUAL: u16 = 0o172140;
    const KMD_DATA_VIRTUAL: u16 = 0o172142;
    const PROGRAM: [u16; 12] = [
        0o12737, // MOV #1,@#0172140: GO, command 0 (READ)
        1,
        KMD_CONTROL_VIRTUAL,
        0o13700, // MOV @#0172140,R0: expect TR
        KMD_CONTROL_VIRTUAL,
        0o12737, // MOV #0100,@#0172142: provide parameter-block address
        0o00100,
        KMD_DATA_VIRTUAL,
        0o13701, // MOV @#0172140,R1: TR must be cleared; DONE remains clear
        KMD_CONTROL_VIRTUAL,
        0o13702, // MOV @#0172142,R2: data register readback
        KMD_DATA_VIRTUAL,
    ];

    let ram = core::ptr::addr_of_mut!(crate::dvk_cpu_ram::pdp11_embedded_ram)
        .cast::<u16>();
    for (index, instruction) in PROGRAM.iter().enumerate() {
        // SAFETY: the bounded startup test owns guest RAM while the CPU is stopped.
        unsafe { core::ptr::write_volatile(ram.add((TEST_PC as usize / 2) + index), *instruction) };
    }

    if !set_entry_point(TEST_PC) || run_slice(5) != 0 || program_counter() != TEST_PC + 24 {
        return false;
    }

    let mut r0 = 0u16;
    let mut r1 = 0u16;
    let mut r2 = 0u16;
    unsafe {
        pdp11_embedded_get_register(0, &mut r0) == 1
            && pdp11_embedded_get_register(1, &mut r1) == 1
            && pdp11_embedded_get_register(2, &mut r2) == 1
            && r0 == 0o200
            && r1 == 0
            && r2 == 0o100
    }
}


/// Complete the queued READ command against the mounted physical KMD image.
/// This exercises the live Qbus registers, KMD parameter decoding, FatFs sector
/// access, DMA into guest RAM, and DONE/ERR completion status.
pub(crate) fn run_kmd_service_smoke_test<D: crate::dvk_kmd::KmdDisk>(disks: &D) -> bool {
    // Read the reference sector directly from the real FAT image. The KMD
    // command below must independently fetch the same sector and DMA it to RAM.
    let mut expected = [0u8; 512];
    if disks.read_sector(0, 0, &mut expected).is_err() {
        return false;
    }

    // KMD parameter block at 0100: unit/head=0, DMA=0200, CHS=(0,0,1),
    // word count=256 (one 512-byte sector).
    let ram = core::ptr::addr_of_mut!(crate::dvk_cpu_ram::pdp11_embedded_ram)
        .cast::<u16>();
    let parameters = [0u16, 0o200, 1, 256];
    for (index, value) in parameters.iter().enumerate() {
        // SAFETY: the startup smoke test exclusively owns guest RAM.
        unsafe { core::ptr::write_volatile(ram.add((0o100usize / 2) + index), *value) };
    }

    // The preceding guest handshake has queued this command in the live Qbus.
    let mut memory = crate::dvk_cpu_memory::CpuPhysicalMemory;
    crate::dvk_qbus::service_foreground(&mut memory, disks);

    let mut control = 0i32;
    crate::dvk_qbus::iopageR(
        &mut control,
        crate::dvk_qbus::DVK2_KMD_BASE,
        crate::dvk_qbus::ACCESS_READ,
    ) == 0
        && control == 0o40
        && crate::dvk_kmd::KmdMemory::read_word(&memory, 0o200)
            == Some(u16::from_le_bytes([expected[0], expected[1]]))
        && crate::dvk_kmd::KmdMemory::read_word(&memory, 0o600)
            == Some(u16::from_le_bytes([expected[256], expected[257]]))
        && crate::dvk_kmd::KmdMemory::read_word(&memory, 0o1176)
            == Some(u16::from_le_bytes([expected[510], expected[511]]))
}


/// Verify that a real guest PDP-11 absolute-address write reaches the
/// emulated DL11 transmitter buffer at the address defined by vendored SIMH.
/// This isolates console bus decoding from whatever the boot ROM is doing.
pub(crate) fn run_dl11_tto_smoke_test() -> bool {
    const TEST_PC: u16 = 64;
    const TTO_BUFFER_VIRTUAL: u16 = 0o177566;
    const PROGRAM: [u16; 3] = [
        0o12737, // MOV # 'A', @#0177566
        b'A' as u16,
        TTO_BUFFER_VIRTUAL,
    ];

    // Start from an empty transmitter queue and clean device state. This test
    // runs after the KMD sector-service test, so no pending disk command is lost.
    crate::dvk_qbus::reset_devices();

    let ram = core::ptr::addr_of_mut!(crate::dvk_cpu_ram::pdp11_embedded_ram)
        .cast::<u16>();
    for (index, instruction) in PROGRAM.iter().enumerate() {
        // SAFETY: the startup test owns guest RAM while the CPU is stopped.
        unsafe { core::ptr::write_volatile(ram.add((TEST_PC as usize / 2) + index), *instruction) };
    }

    set_entry_point(TEST_PC)
        && run_slice(1) == 0
        && program_counter() == TEST_PC + 6
        && crate::dvk_qbus::console_write_count() == 1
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
fn queue_console_byte(byte: u8) {
    LAST_CONSOLE_BYTE.store(byte, core::sync::atomic::Ordering::Relaxed);
    if byte == 0x03 {
        ETX_INPUT_COUNT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    }
    crate::dvk_qbus::queue_console_input(byte);
}

/// Poll PS/2 and enqueue translated characters for the guest DL11 receiver.
fn service_keyboard_input() {
    // TIM3 performs the time-critical bit sampling. This foreground consumer
    // translates completed key events and forwards bytes to the guest DL11.
    while let Some(key) = crate::ps2_keyboard::take_key_event() {
        LAST_KEY_EVENT.store(key, core::sync::atomic::Ordering::Relaxed);
        match key {
            crate::ps2_keyboard::KEY_UP => {
                for byte in [0x1B, b'[', b'A'] { queue_console_byte(byte); }
            }
            crate::ps2_keyboard::KEY_DOWN => {
                for byte in [0x1B, b'[', b'B'] { queue_console_byte(byte); }
            }
            crate::ps2_keyboard::KEY_RIGHT => {
                for byte in [0x1B, b'[', b'C'] { queue_console_byte(byte); }
            }
            crate::ps2_keyboard::KEY_LEFT => {
                for byte in [0x1B, b'[', b'D'] { queue_console_byte(byte); }
            }
            crate::ps2_keyboard::KEY_ENTER => queue_console_byte(0x0D),
            crate::ps2_keyboard::KEY_ESCAPE => queue_console_byte(0x1B),
            crate::ps2_keyboard::KEY_STOP => unsafe { pdp11_embedded_request_halt() },
            crate::ps2_keyboard::KEY_RUS_LAT => {
                // KOI-7: SO selects Cyrillic N1; SI restores Latin N0.
                let russian = RUSSIAN_MODE.fetch_xor(1, core::sync::atomic::Ordering::Relaxed) == 0;
                queue_console_byte(if russian { 0x0E } else { 0x0F });
            }
            byte if byte <= 0xFF => {
                let mut byte = byte as u8;
                if RUSSIAN_MODE.load(core::sync::atomic::Ordering::Relaxed) != 0 {
                    // KOI-7 N1 puts lowercase Cyrillic at 0x40..0x5F and
                    // uppercase Cyrillic at 0x60..0x7E: invert Latin case
                    // so ordinary unshifted/shifted typing keeps its case.
                    byte = match byte {
                        b'a'..=b'z' => byte - 0x20,
                        b'A'..=b'Z' => byte + 0x20,
                        _ => byte,
                    };
                }
                queue_console_byte(match byte { 0x0A => 0x0D, 0x08 => 0x7F, _ => byte });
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

    // Publish an initial sample immediately on entering the boot loop. This
    // distinguishes failure to enter the loop from a guest that stops early.
    crate::dvk_qbus::reset_io_trace();
    let (io_writes, io_address, io_value) = crate::dvk_qbus::io_write_trace();
    write_hex_diagnostic(
        4, program_counter(), crate::dvk_qbus::console_write_count(),
        io_writes, io_address, io_value,
    );
    let mut diagnostic_divider = 0u8;

    // SIMH's embedded instruction budget counts instructions, not PDP-11
    // hardware clock cycles. Use an initial 10-cycle/instruction estimate
    // for a 3 MHz PDP-11 target; instruction-specific timing can replace this
    // approximation later. The DWT runs at the 480 MHz Cortex-M7 core clock.
    const SLICE_INSTRUCTIONS: u32 = 16;
    const TARGET_INSTRUCTIONS_PER_SECOND: u32 = 300_000;
    const CORE_CLOCK_HZ: u32 = 480_000_000;
    const SLICE_CYCLES: u32 =
        CORE_CLOCK_HZ / TARGET_INSTRUCTIONS_PER_SECOND * SLICE_INSTRUCTIONS;
    let mut next_slice_deadline = cortex_m::peripheral::DWT::cycle_count();

    loop {
        let result = run_slice(SLICE_INSTRUCTIONS);
        next_slice_deadline = next_slice_deadline.wrapping_add(SLICE_CYCLES);
        let now = cortex_m::peripheral::DWT::cycle_count();
        if now.wrapping_sub(next_slice_deadline) as i32 >= 0 {
            // The interpreter or a foreground delay missed its slot. Rebase
            // instead of running catch-up slices and producing a burst.
            next_slice_deadline = now;
        } else {
            while (cortex_m::peripheral::DWT::cycle_count()
                .wrapping_sub(next_slice_deadline) as i32) < 0
            {
                core::hint::spin_loop();
            }
        }
        if result != 0 {
            // A SIMH stop reason indicates an unhandled guest trap or CPU stop.
            let (io_writes, io_address, io_value) = crate::dvk_qbus::io_write_trace();
            write_hex_diagnostic(
                4, program_counter(), crate::dvk_qbus::console_write_count(),
                io_writes, io_address, io_value,
            );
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

        service_keyboard_input();
        crate::dvk_qbus::service_console_input();
        crate::dvk_qbus::service_foreground(&mut memory, disks);
        crate::dvk_qbus::drain_console_output(terminal);

        // Update one compact diagnostic line periodically, not on every slice.
        diagnostic_divider = diagnostic_divider.wrapping_add(1);
        // Refresh often enough to show early bootstrap progress on the display.
        if diagnostic_divider & 0x07 == 0 {
            let pc = program_counter();
            let tto_writes = crate::dvk_qbus::console_write_count();
            let (io_writes, io_address, io_value) = crate::dvk_qbus::io_write_trace();
            write_hex_diagnostic(4, pc, tto_writes, io_writes, io_address, io_value);
            write_terminal_output_trace(5, terminal);
        }
        match crate::dvk_qbus::pending_interrupt() {
            Some((level, vector)) => unsafe {
                pdp11_embedded_set_interrupt(level, vector);
            },
            None => unsafe {
                pdp11_embedded_clear_interrupt();
            },
        }
    }
}


/// Display the newest 128 guest-to-terminal bytes as characters; controls use hex.
fn write_terminal_output_trace(first_row: usize, terminal: &crate::dvk_terminal::Terminal) {
    fn digit(value: u8) -> u8 {
        if value < 10 { b'0' + value } else { b'A' + value - 10 }
    }

    // Four rows of 32 bytes. Printable ASCII is shown literally; all control
    // and non-ASCII bytes are shown as <HH>, making ESC visible as <1B>.
    let count = terminal.output_trace_len();
    for line in 0..4 {
        let base = (first_row + line) * crate::text::TEXT_COLUMNS;
        let label = [b'O', b'U', b'T', b'0' + line as u8, b':'];
        for (column, ch) in label.into_iter().enumerate() {
            crate::text::set_cell(base + column, ch, 0xFFFF, 0x001F);
        }
        for slot in 0..32 {
            let age = 127 - (line * 32 + slot);
            let column = 6 + slot * 4;
            if age >= count {
                for offset in 0..4 {
                    crate::text::set_cell(base + column + offset, b' ', 0xFFFF, 0x001F);
                }
                continue;
            }
            let byte = terminal.output_trace_byte(age);
            if (0x20..=0x7E).contains(&byte) {
                crate::text::set_cell(base + column, byte, 0xFFFF, 0x001F);
                for offset in 1..4 {
                    crate::text::set_cell(base + column + offset, b' ', 0xFFFF, 0x001F);
                }
            } else {
                let chars = [b'<', digit(byte >> 4), digit(byte & 0x0F), b'>'];
                for (offset, ch) in chars.into_iter().enumerate() {
                    crate::text::set_cell(base + column + offset, ch, 0xFFFF, 0x001F);
                }
            }
        }
    }
}

/// Display the committed guest PC and DL11 transmitter write count.
fn write_hex_diagnostic(
    row: usize,
    pc: u16,
    tto_writes: u32,
    io_writes: u32,
    io_address: u32,
    io_value: u16,
) {
    fn hex_digit(value: u8) -> u8 {
        if value < 10 { b'0' + value } else { b'A' + value - 10 }
    }
    fn put_hex(base: usize, column: usize, value: u32, digits: usize) {
        for index in 0..digits {
            let shift = (digits - 1 - index) * 4;
            crate::text::set_cell(
                base + column + index,
                hex_digit(((value >> shift) & 0xF) as u8),
                0xFFFF,
                0x001F,
            );
        }
    }
    fn put_text(base: usize, column: usize, value: &[u8]) {
        for (index, byte) in value.iter().copied().enumerate() {
            crate::text::set_cell(base + column + index, byte, 0xFFFF, 0x001F);
        }
    }

    let base = row * crate::text::TEXT_COLUMNS;
    put_text(base, 0, b"PC:");
    put_hex(base, 3, u32::from(pc), 4);
    put_text(base, 8, b"TTO:");
    put_hex(base, 12, tto_writes, 8);
    put_text(base, 22, b"IO:");
    put_hex(base, 25, io_address, 8);
    put_text(base, 34, b"=");
    put_hex(base, 35, u32::from(io_value), 4);
    put_text(base, 41, b"N:");
    put_hex(base, 43, io_writes, 8);
    let (polls, frames, keys, scan_code) = crate::ps2_keyboard::diagnostics();
    put_text(base, 54, b"PS2:");
    put_hex(base, 58, polls, 4);
    put_text(base, 63, b"/");
    put_hex(base, 64, frames, 4);
    put_text(base, 69, b"/");
    put_hex(base, 70, keys, 4);
    put_text(base, 76, b"KEY:");
    put_hex(
        base, 80,
        u32::from(LAST_KEY_EVENT.load(core::sync::atomic::Ordering::Relaxed)),
        4,
    );
    put_text(base, 86, b"IN:");
    put_hex(
        base, 89,
        u32::from(LAST_CONSOLE_BYTE.load(core::sync::atomic::Ordering::Relaxed)),
        2,
    );
    put_text(base, 93, b"SC:");
    put_hex(base, 96, u32::from(scan_code), 2);
    put_text(base, 102, b"ETX:");
    put_hex(
        base, 106,
        ETX_INPUT_COUNT.load(core::sync::atomic::Ordering::Relaxed),
        8,
    );
}
