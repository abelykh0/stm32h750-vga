//! Initialization and execution boundary for the embedded PDP-11 CPU core.
//!
//! Initialization binds the fixed guest RAM and resets CPU state. Execution is
//! deliberately opt-in: the foreground scheduler must call `run_slice` only
//! after guest PC/PSW and device-service ordering have been established.

/// Configured guest CPU clock; used by the execution pacer and status display.
static CPU_FREQUENCY_HZ: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(8_000_000);
pub(crate) fn configure_clock(hz:u32){CPU_FREQUENCY_HZ.store(hz,core::sync::atomic::Ordering::Relaxed);}
pub(crate) fn cpu_frequency_hz()->u32{CPU_FREQUENCY_HZ.load(core::sync::atomic::Ordering::Relaxed)}

// Alt/AR2 prefixes the next translated terminal key.
static AR2_PENDING: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);
static GUEST_RESET_PENDING: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum HostAction { Settings }

unsafe extern "C" {
    fn cpu_reset(device: *mut core::ffi::c_void) -> i32;
    fn pdp11_embedded_memory_size() -> u32;
    fn pdp11_embedded_set_cycle_budget(cycles: u32);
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
    // SAFETY: both calls use the embedded SIMH ABI; cpu_reset explicitly
    // accepts a null DEVICE pointer and memory_size has no pointer arguments.
    unsafe {
        cpu_reset(core::ptr::null_mut()) == 0
            && pdp11_embedded_memory_size()
                == crate::dvk_cpu_ram::PDP11_MEMORY_BYTES as u32
    }
}

/// Execute guest instructions until the requested guest-cycle budget is consumed.
///
/// This function does not schedule devices, poll input, or wait for real time.
/// The caller must service foreground devices and republish pending interrupts
/// between slices. It is intentionally not called during startup.
pub(crate) fn run_slice(cycles: u32) -> i32 {
    // The C side clamps zero to one and caps the budget at INT32_MAX.
    unsafe {
        pdp11_embedded_set_cycle_budget(cycles);
        sim_instr()
    }
}


/// Load the selected disk's boot block at physical address zero.
/// Unit 4 selects DW0; units 0-3 select the corresponding KMD image.
pub(crate) fn load_boot_sector<
    D: crate::dvk_kmd::KmdDisk + crate::dvk_dw::DwDisk,
>(disks: &D, unit: u8) -> bool {
    let mut sector = [0u8; 512];
    let read_ok = if unit == 4 {
        disks.dw_read_sector(0, &mut sector)
    } else {
        disks.read_sector(unit, 0, &mut sector)
    };
    if read_ok.is_err() {
        return false;
    }

    // DW's RT-11 boot block is installed by COPY/BOOT:DW in LBA 0.
    // Start it at address zero with drive number zero in the bootstrap register.
    let boot_register = if unit == 4 { 0 } else { unit as u16 };
    unsafe {
        pdp11_embedded_write_bytes(0, sector.as_ptr(), sector.len() as u32) == 1
            && pdp11_embedded_prepare_boot(boot_register) == 1
    }
}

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
    crate::dvk_qbus::queue_console_input(byte);
}

/// Poll PS/2 and enqueue translated characters for the guest DL11 receiver.
fn service_keyboard_input(terminal: &mut crate::dvk_terminal::Terminal) -> bool {
    // TIM3 performs the time-critical bit sampling. This foreground consumer
    // translates completed key events and forwards bytes to the guest DL11.
    if crate::ps2_keyboard::take_settings_request() { return true; }
    while let Some(key) = crate::ps2_keyboard::take_key_event() {
        if key == crate::ps2_keyboard::KEY_ESCAPE { continue; }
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
            // MS7004/LK201 editing keys are raw one-byte codes, not
            // ANSI/VT52 escape sequences.
            crate::ps2_keyboard::KEY_FIND => queue_console_byte(0x8A),
            crate::ps2_keyboard::KEY_MS_INSERT => queue_console_byte(0x8B),
            crate::ps2_keyboard::KEY_REMOVE => queue_console_byte(0x8C),
            crate::ps2_keyboard::KEY_SELECT => queue_console_byte(0x8D),
            crate::ps2_keyboard::KEY_PREV => queue_console_byte(0x8E),
            crate::ps2_keyboard::KEY_NEXT => queue_console_byte(0x8F),
            crate::ps2_keyboard::KEY_PAGE_UP => {
                for byte in [0x1B, b'[', b'5', b'~'] { queue_console_byte(byte); }
            }
            crate::ps2_keyboard::KEY_PAGE_DOWN => {
                for byte in [0x1B, b'[', b'6', b'~'] { queue_console_byte(byte); }
            }
            crate::ps2_keyboard::KEY_INSERT => {
                for byte in [0x1B, b'[', b'2', b'~'] { queue_console_byte(byte); }
            }
            crate::ps2_keyboard::KEY_DELETE => {
                for byte in [0x1B, b'[', b'3', b'~'] { queue_console_byte(byte); }
            }
            crate::ps2_keyboard::KEY_UP => {
                if terminal.is_native_15ie() {
                    queue_console_byte(0x1C);
                } else {
                    for byte in [0x1B, b'A'] { queue_console_byte(byte); }
                }
            }
            crate::ps2_keyboard::KEY_DOWN => {
                if terminal.is_native_15ie() {
                    // 15ИЭ-00-013 cursor-down key code (15vvv.map).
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
                    // 15ИЭ-00-013 cursor-left key code (15vvv.map).
                    queue_console_byte(0x1A);
                } else {
                    for byte in [0x1B, b'D'] { queue_console_byte(byte); }
                }
            }
            crate::ps2_keyboard::KEY_ENTER => queue_console_byte(0x0D),
            crate::ps2_keyboard::KEY_STOP => {
                unsafe { pdp11_embedded_request_halt() };
            }
            crate::ps2_keyboard::KEY_RESET => {
                GUEST_RESET_PENDING.store(true, core::sync::atomic::Ordering::Release);
            },
            // Keep the host keyboard mapping, local display alphabet, and
            // guest KOI-7 mode synchronized. The guest receives SO for RUS
            // and SI for LAT, matching the original DVK keyboard behavior.
            crate::ps2_keyboard::KEY_RUS => {
                terminal.set_keyboard_layout(true);
                queue_console_byte(0x0E);
            }
            crate::ps2_keyboard::KEY_LAT => {
                terminal.set_keyboard_layout(false);
                queue_console_byte(0x0F);
            }
            crate::ps2_keyboard::KEY_PS | crate::ps2_keyboard::KEY_SAVE => queue_console_byte(0x0A), // LF, not normalized to CR.
            crate::ps2_keyboard::KEY_C1 => queue_console_byte(0x01), // С1: SOH.
            byte if byte <= 0xFF => {
                let mut byte = byte as u8;
                if terminal.is_keyboard_russian() {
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
    false
}

#[inline]
fn show_reset_error(message: &[u8]) {
    for (column, character) in message.iter().copied().enumerate() {
        crate::text::set_cell(
            3 * crate::text::TEXT_COLUMNS + column,
            character,
            0xFF0000,
            0x0000BD,
        );
    }
}

/// A stopped guest keeps the host settings hotkey alive.
fn wait_for_host_settings() {
    loop {
        if crate::ps2_keyboard::take_settings_request() {
            return;
        }
        core::hint::spin_loop();
    }
}

/// Run bounded PDP-11 slices, service KMD/DW storage, and republish device interrupts.
/// SDMMC/FatFs access stays in this foreground loop, never in an ISR.
pub(crate) fn run_boot_loop<D: crate::dvk_kmd::KmdDisk + crate::dvk_dw::DwDisk>(
    disks: &D,
    terminal: &mut crate::dvk_terminal::Terminal,
) -> HostAction {
    let mut memory = crate::dvk_cpu_memory::CpuPhysicalMemory;

    // A 6144-cycle slice is 768 us at the 8 MHz guest clock (1.5x the
    // previous 4096-cycle batch). Keep device-service latency below 1 ms.
    const SLICE_GUEST_CYCLES: u32 = 6144;
    // Convert guest CPU cycles to DWT cycles using the configured CPU clock.
    let cpu_slice_dwt_cycles = SLICE_GUEST_CYCLES * (480_000_000 / cpu_frequency_hz());

    // Both the DVK line clock and DL11 terminal input service use a 50-Hz
    // foreground cadence. DWT runs at 480 MHz.
    const CLOCK_PERIOD_CYCLES: u32 = 480_000_000 / 50;
    const TTI_POLL_PERIOD_CYCLES: u32 = 480_000_000 / 50;
    
    let start_cycles = cortex_m::peripheral::DWT::cycle_count();
    let mut next_cpu_deadline = start_cycles;
    let mut next_clock_tick = start_cycles.wrapping_add(CLOCK_PERIOD_CYCLES);
    let mut next_tti_poll = start_cycles.wrapping_add(TTI_POLL_PERIOD_CYCLES);

    loop {
        let result = run_slice(SLICE_GUEST_CYCLES);
        let now = cortex_m::peripheral::DWT::cycle_count();
        if result != 0 {
            // A SIMH stop reason indicates an unhandled guest trap or CPU stop.
            let message = b"PDP BOOT STOP";
            for (column, character) in message.iter().copied().enumerate() {
                crate::text::set_cell(
                    3 * crate::text::TEXT_COLUMNS + column,
                    character,
                    0xFF0000,
                    0x0000FF,
                );
            }
            wait_for_host_settings();
            return HostAction::Settings;
        }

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
        if service_keyboard_input(terminal) {
            return HostAction::Settings;
        }
        if GUEST_RESET_PENDING.swap(false, core::sync::atomic::Ordering::AcqRel) {
            // Reset the guest display and keyboard alphabet before booting again.
            terminal.reset_for_guest_restart();

            // Reset the CPU and Qbus in foreground context, then reload the
            // boot sector so F5 restarts the guest from its disk bootstrap.
            if !initialize() {
                show_reset_error(b"PDP RESET: CPU FAIL");
                wait_for_host_settings();
                return HostAction::Settings;
            }
            crate::dvk_qbus::reset_for_boot();
            if !load_boot_sector(disks, crate::dvk_disk::configured_boot_unit()) {
                show_reset_error(b"PDP RESET: DISK FAIL");
                wait_for_host_settings();
                return HostAction::Settings;
            }
            AR2_PENDING.store(0, core::sync::atomic::Ordering::Relaxed);
            next_clock_tick = now.wrapping_add(CLOCK_PERIOD_CYCLES);
            next_tti_poll = now.wrapping_add(TTI_POLL_PERIOD_CYCLES);
            next_cpu_deadline = now;
            continue;
        }
        // A guest RBUF read reschedules the next service interval; it does not
        // trigger an immediate poll. This matches SIMH's delayed activation.
        if crate::dvk_qbus::take_tti_poll_reschedule() {
            // SIMH's RBUF read activates TTI after one serial character time;
            // tti_svc then restores its regular 50-Hz poll cadence.
            next_tti_poll = now.wrapping_add(crate::dvk_qbus::tti_rbuf_repoll_cycles());
        } else if now.wrapping_sub(next_tti_poll) as i32 >= 0 {
            crate::dvk_qbus::poll_console_input(now);
            next_tti_poll = next_tti_poll.wrapping_add(TTI_POLL_PERIOD_CYCLES);
            if now.wrapping_sub(next_tti_poll) as i32 >= 0 {
                next_tti_poll = now.wrapping_add(TTI_POLL_PERIOD_CYCLES);
            }
        }
        crate::dvk_qbus::service_foreground(&mut memory, disks);
        crate::dvk_qbus::drain_console_output(terminal, cortex_m::peripheral::DWT::cycle_count());
        crate::dvk_shell::set_keyboard_layout(terminal.is_keyboard_russian());
        terminal.poll();

        // SAFETY: these scalar-only calls update the embedded CPU's
        // interrupt latch from the single foreground execution context.
        unsafe {
            match crate::dvk_qbus::pending_interrupt() {
                Some((level, vector)) => pdp11_embedded_set_interrupt(level, vector),
                None => pdp11_embedded_clear_interrupt(),
            }
        }

        // Pace guest cycles against the configured clock. Foreground
        // device/storage work consumes the same wall-clock budget.
        next_cpu_deadline = next_cpu_deadline.wrapping_add(cpu_slice_dwt_cycles);
        let mut pace_now = cortex_m::peripheral::DWT::cycle_count();
        while (pace_now.wrapping_sub(next_cpu_deadline) as i32) < 0 {
            core::hint::spin_loop();
            pace_now = cortex_m::peripheral::DWT::cycle_count();
        }
        if (pace_now.wrapping_sub(next_cpu_deadline) as i32) >= cpu_slice_dwt_cycles as i32 {
            next_cpu_deadline = pace_now;
        }


    }
}
