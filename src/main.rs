#![no_std]
#![no_main]

mod board;
mod ltdc;
mod text;
mod renderer;
mod font_data;
mod dma2d;
mod mdma;
mod rtc;
mod dvk_cpu_ram;
mod dvk_cpu;
mod dvk_cpu_memory;
mod dvk_kmd;
mod dvk_qbus;
mod dvk_disk;
mod dvk_terminal;
mod ps2_keyboard;
#[cfg(feature = "cpu-measurement")]
mod cpu;

use cortex_m_rt::entry;
use panic_halt as _;
use stm32h7xx_hal::pac;

#[entry]
fn main() -> ! {
    let dp = pac::Peripherals::take().unwrap();

    // Enable the Cortex-M7 cycle counter for startup benchmark calibration.
    let mut core = cortex_m::Peripherals::take().unwrap();
    // Keep instruction caching enabled, but disable D-cache for the framebuffer test.
    core.SCB.disable_dcache(&mut core.CPUID);
    core.SCB.enable_icache();
    core.DCB.enable_trace();
    core.DWT.enable_cycle_counter();

    // Measure startup phases independently; wrapping subtraction handles DWT rollover.
    let mut phase_start = cortex_m::peripheral::DWT::cycle_count();
    let ccdr = board::init(dp.RCC, dp.PWR, &dp.SYSCFG);
    let board_cycles = cortex_m::peripheral::DWT::cycle_count().wrapping_sub(phase_start);
    phase_start = cortex_m::peripheral::DWT::cycle_count();
    let rtc_ready = rtc::initialize();
    let rtc_cycles = cortex_m::peripheral::DWT::cycle_count().wrapping_sub(phase_start);

    // Initialize DMA2D before the LTDC renderer starts using it.
    phase_start = cortex_m::peripheral::DWT::cycle_count();
    dma2d::init(dp.DMA2D, &mut core.NVIC);
    let dma2d_cycles = cortex_m::peripheral::DWT::cycle_count().wrapping_sub(phase_start);

    // Build the fixed MDMA linked-list nodes once, before video interrupts start.
    phase_start = cortex_m::peripheral::DWT::cycle_count();
    mdma::init();
    let mdma_cycles = cortex_m::peripheral::DWT::cycle_count().wrapping_sub(phase_start);

    // Populate the text grid before LTDC starts rendering.
    phase_start = cortex_m::peripheral::DWT::cycle_count();
    text::init();
    // Solid RGB565 blue test screen: spaces with a blue cell background.
    for index in 0..(text::TEXT_COLUMNS * text::TEXT_ROWS) {
        text::set_cell(index, b' ', 0xFFFF, 0x001F);
    }
    let text_cycles = cortex_m::peripheral::DWT::cycle_count().wrapping_sub(phase_start);

    // Calibrate only when the optional foreground-throughput measurement is enabled.
    #[cfg(feature = "cpu-measurement")]
    cpu::calibrate();

    // VGA scheduling and text updates remain entirely interrupt-driven.
    phase_start = cortex_m::peripheral::DWT::cycle_count();
    let (_led, sdmmc) = ltdc::init(
        dp.GPIOA,
        dp.GPIOB,
        dp.GPIOC,
        dp.GPIOD,
        dp.GPIOE,
        dp.SDMMC1,
        dp.LTDC,
        ccdr,
        rtc_ready,
        &mut core.NVIC,
    );
    let video_cycles = cortex_m::peripheral::DWT::cycle_count().wrapping_sub(phase_start);

    // PS/2 keyboard uses PB15 (CLK) and PB14 (DATA), matching the files branch.
    // It is polled in the foreground; no additional interrupt or timer is used.
    phase_start = cortex_m::peripheral::DWT::cycle_count();
    ps2_keyboard::init();
    let keyboard_cycles = cortex_m::peripheral::DWT::cycle_count().wrapping_sub(phase_start);

    // Initialize guest RAM and reset the PDP-11 core; skip startup smoke tests.
    write_startup_progress(7, b"CPU INIT...");
    phase_start = cortex_m::peripheral::DWT::cycle_count();
    dvk_cpu_ram::initialize();
    let cpu_ready = dvk_cpu::initialize();
    let cpu_cycles = cortex_m::peripheral::DWT::cycle_count().wrapping_sub(phase_start);
    write_startup_timing(7, b"CPU INIT", cpu_cycles);

    // Mount the read-only FAT volume. Use RTC seconds as a long-duration
    // cross-check because the 32-bit DWT counter wraps every 8.95 seconds.
    write_startup_progress(8, b"FAT MOUNT...");
    let mount_rtc_start = rtc_seconds_of_day();
    phase_start = cortex_m::peripheral::DWT::cycle_count();
    let disk_images = if cpu_ready {
        dvk_disk::DiskImages::mount(sdmmc, |row, label, cycles| {
            write_startup_timing(row, label, cycles);
        }).ok()
    } else {
        None
    };
    let mount_cycles = cortex_m::peripheral::DWT::cycle_count().wrapping_sub(phase_start);
    let mount_rtc_end = rtc_seconds_of_day();
    let mount_millis = long_phase_millis(mount_cycles, mount_rtc_start, mount_rtc_end);
    write_startup_millis(8, b"FAT MOUNT", mount_millis);
    write_startup_progress(9, b"KMD VALID...");
    phase_start = cortex_m::peripheral::DWT::cycle_count();
    let image_valid = disk_images
        .as_ref()
        .map(|images| images.validate_kmd0().is_ok())
        .unwrap_or(false);
    let validate_cycles = cortex_m::peripheral::DWT::cycle_count().wrapping_sub(phase_start);
    write_startup_timing(9, b"KMD VALID", validate_cycles);

    // Load the KMD bootstrap sector directly; no startup CPU/QBUS/DL11 tests.
    write_startup_progress(41, b"BOOT READ...");
    phase_start = cortex_m::peripheral::DWT::cycle_count();
    let boot_loaded = if image_valid {
        if let Some(images) = disk_images.as_ref() {
            dvk_cpu::load_boot_sector(images, 0)
        } else {
            false
        }
    } else {
        false
    };
    let boot_read_cycles = cortex_m::peripheral::DWT::cycle_count().wrapping_sub(phase_start);

    // Keep the RTC wall clock visible at the right side of the first status row.
    if let Some((hours, minutes, seconds)) = rtc::read_time() {
        write_rtc_clock(hours, minutes, seconds);
    }
    write_startup_timing(0, b"BOARD", board_cycles);
    write_startup_timing(1, b"RTC INIT", rtc_cycles);
    write_startup_timing(2, b"DMA2D+MDMA", dma2d_cycles.wrapping_add(mdma_cycles));
    write_startup_timing(4, b"TEXT INIT", text_cycles);
    write_startup_timing(5, b"VIDEO/LTDC", video_cycles);
    write_startup_timing(6, b"PS2 INIT", keyboard_cycles);
    write_startup_timing(7, b"CPU INIT", cpu_cycles);
    write_startup_millis(8, b"FAT MOUNT", mount_millis);
    write_startup_timing(9, b"KMD VALID", validate_cycles);
    write_startup_timing(41, b"BOOT READ", boot_read_cycles);

    let status: &[u8] = if !cpu_ready {
        b"PDP-11 CPU INIT: FAIL"
    } else if boot_loaded {
        b"PDP BOOT - SECTOR LOADED; STARTING"
    } else if image_valid {
        b"PDP BOOT SECTOR: FAIL"
    } else {
        b"PDP KMD IMAGE: FAIL"
    };
    let status_color = if cpu_ready && boot_loaded { 0x07E0 } else { 0xF800 };
    for (column, character) in status.iter().copied().enumerate() {
        text::set_cell(
            3 * text::TEXT_COLUMNS + column,
            character,
            status_color,
            0x001F,
        );
    }

    // Draw the centered 80x24 DVK terminal and its pseudo-graphic border.
    // Keep the terminal state alive while the PDP-11 runs.
    let mut terminal = dvk_terminal::Terminal::new();

    // Start the guest only after the boot sector has been copied successfully.
    // The foreground loop executes bounded CPU slices and services KMD requests.
    #[cfg(not(feature = "cpu-measurement"))]
    if boot_loaded {
        if let Some(images) = disk_images.as_ref() {
            dvk_cpu::run_boot_loop(images, &mut terminal);
        }
    }

    #[cfg(not(feature = "cpu-measurement"))]
    loop {}

    // Optional benchmark occupies the foreground only when explicitly enabled.
    #[cfg(feature = "cpu-measurement")]
    cpu::run_benchmark()
}



fn rtc_seconds_of_day() -> Option<u32> {
    let (hours, minutes, seconds) = rtc::read_time()?;
    Some(u32::from(hours) * 3600 + u32::from(minutes) * 60 + u32::from(seconds))
}

/// Use the DWT's millisecond precision for short phases and RTC seconds when
/// a phase spans most of the DWT counter's 8.95-second wrap interval.
fn long_phase_millis(cycles: u32, start: Option<u32>, end: Option<u32>) -> u32 {
    if let (Some(start), Some(end)) = (start, end) {
        let seconds = (end + 86_400 - start) % 86_400;
        if seconds >= 8 {
            return seconds.saturating_mul(1000);
        }
    }
    cycles / 480_000
}

fn write_startup_progress(row: usize, label: &[u8]) {
    let base = row * text::TEXT_COLUMNS;
    for column in 0..24 {
        text::set_cell(base + column, b' ', 0xFFFF, 0x001F);
    }
    for (column, byte) in label.iter().copied().enumerate() {
        text::set_cell(base + column, byte, 0xFFFF, 0x001F);
    }
}

fn write_rtc_clock(hours: u8, minutes: u8, seconds: u8) {
    let value = [
        b'R', b'T', b'C', b' ',
        b'0' + hours / 10, b'0' + hours % 10, b':',
        b'0' + minutes / 10, b'0' + minutes % 10, b':',
        b'0' + seconds / 10, b'0' + seconds % 10,
    ];
    for (offset, byte) in value.into_iter().enumerate() {
        text::set_cell(30 + offset, byte, 0xFFFF, 0x001F);
    }
}

fn write_startup_millis(row: usize, label: &[u8], millis: u32) {
    let base = row * text::TEXT_COLUMNS;
    for (column, byte) in label.iter().copied().enumerate() {
        text::set_cell(base + column, byte, 0xFFFF, 0x001F);
    }
    let digits = [
        b'0' + ((millis / 10000) % 10) as u8,
        b'0' + ((millis / 1000) % 10) as u8,
        b'0' + ((millis / 100) % 10) as u8,
        b'0' + ((millis / 10) % 10) as u8,
        b'0' + (millis % 10) as u8,
    ];
    let value_column = label.len() + 2;
    for (offset, byte) in b"TIME=".iter().copied().enumerate() {
        text::set_cell(base + value_column + offset, byte, 0xFFFF, 0x001F);
    }
    for (offset, byte) in digits.into_iter().enumerate() {
        text::set_cell(base + value_column + 5 + offset, byte, 0xFFFF, 0x001F);
    }
    for (offset, byte) in b" ms".iter().copied().enumerate() {
        text::set_cell(base + value_column + 10 + offset, byte, 0xFFFF, 0x001F);
    }
}

fn write_startup_timing(row: usize, label: &[u8], cycles: u32) {
    write_startup_millis(row, label, cycles / 480_000);
}
