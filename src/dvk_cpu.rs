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
fn service_keyboard_input(terminal: &crate::dvk_terminal::Terminal) {
    // TIM3 performs the time-critical bit sampling. This foreground consumer
    // translates completed key events and forwards bytes to the guest DL11.
    while let Some(key) = crate::ps2_keyboard::take_key_event() {
        LAST_KEY_EVENT.store(key, core::sync::atomic::Ordering::Relaxed);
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
                    queue_console_byte(0x1D);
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
                    queue_console_byte(0x1A);
                } else {
                    for byte in [0x1B, b'D'] { queue_console_byte(byte); }
                }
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
    write_cursor_diagnostic(4, terminal);
    write_first_row_diagnostic(5, terminal);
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
            write_cursor_diagnostic(4, terminal);
            write_first_row_diagnostic(5, terminal);
            write_keyboard_led_diagnostic(6);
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

        service_keyboard_input(terminal);
        crate::dvk_qbus::service_console_input();
        crate::dvk_qbus::service_foreground(&mut memory, disks);
        crate::dvk_qbus::drain_console_output(terminal);

        // Update one compact diagnostic line periodically, not on every slice.
        diagnostic_divider = diagnostic_divider.wrapping_add(1);
        // Refresh often enough to show early bootstrap progress on the display.
        if diagnostic_divider & 0x07 == 0 {
            write_cursor_diagnostic(4, terminal);
            write_first_row_diagnostic(5, terminal);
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


/// Show the most recently observed unrecognized ESC command.
fn write_cursor_diagnostic(row: usize, terminal: &crate::dvk_terminal::Terminal) {
    fn hex(value: u8) -> (u8, u8) {
        let digit = |n: u8| if n < 10 { b'0' + n } else { b'A' + n - 10 };
        (digit(value >> 4), digit(value & 0x0F))
    }
    fn put_text(base: usize, column: usize, value: &[u8]) {
        for (i, byte) in value.iter().copied().enumerate() {
            crate::text::set_cell(base + column + i, byte, 0xFFFF, 0x001F);
        }
    }
    let base = row * crate::text::TEXT_COLUMNS;
    put_text(base, 0, b"UNKNOWN ESC:");
    for i in 0..4 {
        let col = 13 + i * 3;
        if i < terminal.diagnostic_unknown_escape_len() {
            let (hi, lo) = hex(terminal.diagnostic_unknown_escape_byte(i));
            crate::text::set_cell(base + col, hi, 0xFFFF, 0x001F);
            crate::text::set_cell(base + col + 1, lo, 0xFFFF, 0x001F);
        } else {
            put_text(base, col, b"--");
        }
    }
}


/// Show PS/2 lock state and host-to-keyboard LED command progress.
fn write_keyboard_led_diagnostic(row: usize) {
    fn hex(value: u8) -> u8 {
        if value < 10 { b'0' + value } else { b'A' + value - 10 }
    }
    let (locks, desired, sent, tx, stage, failed) = crate::ps2_keyboard::led_diagnostics();
    let values = [locks, desired, sent, tx, stage, failed];
    let labels: [&[u8]; 6] = [b"LOCK", b"WANT", b"SENT", b"TX", b"STEP", b"FAIL"];
    let base = row * crate::text::TEXT_COLUMNS;
    let mut column = 0;
    for (label, value) in labels.into_iter().zip(values) {
        for byte in label {
            crate::text::set_cell(base + column, *byte, 0xFFFF, 0x001F);
            column += 1;
        }
        crate::text::set_cell(base + column, b'=', 0xFFFF, 0x001F);
        column += 1;
        crate::text::set_cell(base + column, hex(value >> 4), 0xFFFF, 0x001F);
        crate::text::set_cell(base + column + 1, hex(value & 0x0F), 0xFFFF, 0x001F);
        column += 4;
    }
}

/// Display the first guest-output line as raw hexadecimal bytes (two columns each).
fn write_first_row_diagnostic(row: usize, terminal: &crate::dvk_terminal::Terminal) {
    // Display adjacent lowercase CP1251 glyphs directly from the generated
    // font table, bypassing terminal conversion: "абвг".
    for (column, character) in [0xE0, 0xE1, 0xE2, 0xE3].into_iter().enumerate() {
        crate::text::set_cell(column, character, 0xFFFF, 0x0000);
    }
    fn hex(value: u8) -> u8 {
        if value < 10 { b'0' + value } else { b'A' + value - 10 }
    }
    let base = row * crate::text::TEXT_COLUMNS;
    for index in 0..80 {
        let column = index * 2;
        if index < terminal.diagnostic_first_row_len() {
            let byte = terminal.diagnostic_first_row_byte(index);
            crate::text::set_cell(base + column, hex(byte >> 4), 0xFFFF, 0x001F);
            crate::text::set_cell(base + column + 1, hex(byte & 0x0F), 0xFFFF, 0x001F);
        } else {
            crate::text::set_cell(base + column, b' ', 0xFFFF, 0x001F);
            crate::text::set_cell(base + column + 1, b' ', 0xFFFF, 0x001F);
        }
    }
}
