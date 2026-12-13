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
mod dvk_dw;
mod dvk_qbus;
mod dvk_disk;
mod dvk_terminal;
mod dvk_shell;
mod ps2_keyboard;
#[cfg(feature = "cpu-measurement")]
mod cpu;

use cortex_m_rt::entry;
use panic_halt as _;
use stm32h7xx_hal::pac;


/// Show which physical RGB data lines are driven by the RGB565 scanout.
///
/// RGB565 expands five-bit red/blue channels by bit replication. Therefore
/// R2 mirrors R7 and B2 mirrors B7; green retains six independent bits.
fn draw_rgb565_wire_diagnostic() {
    const START_COLUMN: usize = 8;
    // Six columns per swatch fit all 18 wire tests and four references on one row.
    const SWATCH_WIDTH: usize = 6;
    const TESTS: [(&[u8], u32); 22] = [
        (b"R2", 0x800000), // mirrors R7
        (b"R3", 0x080000),
        (b"R4", 0x100000),
        (b"R5", 0x200000),
        (b"R6", 0x400000),
        (b"R7", 0x800000),
        (b"R FULL", 0xFF0000),
        (b"G2", 0x000400),
        (b"G3", 0x000800),
        (b"G4", 0x001000),
        (b"G5", 0x002000),
        (b"G6", 0x004000),
        (b"G7", 0x008000),
        (b"G FULL", 0x00FF00),
        (b"B2", 0x000080), // mirrors B7
        (b"B3", 0x000008),
        (b"B4", 0x000010),
        (b"B5", 0x000020),
        (b"B6", 0x000040),
        (b"B7", 0x000080),
        (b"B FULL", 0x0000FF),
        (b"WHITE", 0xFFFFFF),
    ];

    let title = b"RGB565 DATA-LINE TEST";
    for (column, byte) in title.iter().copied().enumerate() {
        text::set_cell(4 * text::TEXT_COLUMNS + column + START_COLUMN, byte, 0xFFFFFF, 0x0000BD);
    }

    for (index, (label, color)) in TESTS.iter().copied().enumerate() {
        let left = START_COLUMN + index * SWATCH_WIDTH;
        for offset in 0..SWATCH_WIDTH {
            text::set_cell(
                5 * text::TEXT_COLUMNS + left + offset,
                b' ',
                color,
                color,
            );
        }
        let label_column = left + (SWATCH_WIDTH - label.len()) / 2;
        for (offset, byte) in label.iter().copied().enumerate() {
            text::set_cell(
                6 * text::TEXT_COLUMNS + label_column + offset,
                byte,
                0xFFFFFF,
                0x0000BD,
            );
        }
    }
}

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

    let ccdr = board::init(dp.RCC, dp.PWR, &dp.SYSCFG);
    let rtc_ready = rtc::initialize();

    // Initialize DMA2D before the LTDC renderer starts using it.
    dma2d::init(dp.DMA2D, &mut core.NVIC);

    // Build the fixed MDMA linked-list nodes once, before video interrupts start.
    mdma::init();

    // Populate the text grid before LTDC starts rendering.
    text::init();
    // Match the background used inside the Storage, System, and Keyboard panels.
    for index in 0..(text::TEXT_COLUMNS * text::TEXT_ROWS) {
        text::set_cell(index, b' ', 0xFFFFFF, 0x101418);
    }

    // Calibrate only when the optional foreground-throughput measurement is enabled.
    #[cfg(feature = "cpu-measurement")]
    cpu::calibrate();

    // VGA scheduling and text updates remain entirely interrupt-driven.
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

    // PS/2 keyboard uses PB15 (CLK) and PB14 (DATA), matching the files branch.
    // It is polled in the foreground; no additional interrupt or timer is used.
    ps2_keyboard::init();

    // Initialize guest RAM and reset the PDP-11 core; skip startup smoke tests.
    dvk_cpu_ram::initialize();
    let cpu_ready = dvk_cpu::initialize();
    if cpu_ready {
        // Initialize all Qbus devices, including the DW controller's timed
        // power-on seek, before loading the guest bootstrap sector.
        dvk_qbus::reset_for_boot();
    }

    // Mount the FAT volume and retain the KMD and optional DW image handles.
    let disk_images = if cpu_ready {
        dvk_disk::DiskImages::mount(sdmmc).ok()
    } else {
        None
    };
    // Mount validates all four configured KMD images; the DW image is optional.
    let image_valid = disk_images.is_some();
    if let Some(images) = disk_images.as_ref() { let cfg=images.config(); dvk_cpu::configure_clock(cfg.cpu_hz); dvk_qbus::configure_terminal_baud(cfg.baud); }

    // Read the raw 8 KiB MC1201.02 monitor image once, then close its file.
    // The ROM buffer is separate from guest RAM and is not modified afterward.
    let rom_status = if let Some(images) = disk_images.as_ref() {
        images.load_monitor_rom(dvk_cpu_ram::monitor_rom_buffer())
            .map_or_else(|status| status, |_| dvk_disk::MonitorRomStatus::Loaded)
    } else {
        dvk_disk::MonitorRomStatus::StorageUnavailable
    };

    // Load the KMD bootstrap sector directly; no startup CPU/QBUS/DL11 tests.
    let boot_loaded = if image_valid {
        if let Some(images) = disk_images.as_ref() {
            dvk_cpu::load_boot_sector(images, images.config().boot_unit)
        } else {
            false
        }
    } else {
        false
    };

    // Display only startup failures; successful boot is intentionally silent.
    let status: &[u8] = if !cpu_ready {
        b"PDP-11 CPU INIT: FAIL"
    } else if !image_valid {
        b"PDP KMD IMAGE: FAIL"
    } else if !boot_loaded {
        b"PDP BOOT SECTOR: FAIL"
    } else {
        b""
    };
    for (column, character) in status.iter().copied().enumerate() {
        text::set_cell(
            3 * text::TEXT_COLUMNS + column,
            character,
            0xFF0000,
            0x0000BD,
        );
    }

    // Draw host shell first, then place the independent guest terminal viewport over it.
    dvk_shell::draw(disk_images.as_ref(), rom_status);
    draw_rgb565_wire_diagnostic();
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


