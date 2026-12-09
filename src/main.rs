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

    // Board power, PLLs, and system/peripheral clocks.
    let ccdr = board::init(dp.RCC, dp.PWR, &dp.SYSCFG);
    let rtc_ready = rtc::initialize();

    // Initialize DMA2D before the LTDC renderer starts using it.
    dma2d::init(dp.DMA2D, &mut core.NVIC);

    // Build the fixed MDMA linked-list nodes once, before video interrupts start.
    mdma::init();

    // Populate the text grid before LTDC starts rendering.
    text::init();
    // Solid RGB565 blue test screen: spaces with a blue cell background.
    for index in 0..(text::TEXT_COLUMNS * text::TEXT_ROWS) {
        text::set_cell(index, b' ', 0xFFFF, 0x001F);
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

    // Mount the read-only FAT volume and validate the boot image.
    let disk_images = if cpu_ready {
        dvk_disk::DiskImages::mount(sdmmc).ok()
    } else {
        None
    };
    let image_valid = disk_images
        .as_ref()
        .map(|images| images.validate_kmd0().is_ok())
        .unwrap_or(false);

    // Load the KMD bootstrap sector directly; no startup CPU/QBUS/DL11 tests.
    let boot_loaded = if image_valid {
        if let Some(images) = disk_images.as_ref() {
            dvk_cpu::load_boot_sector(images, 0)
        } else {
            false
        }
    } else {
        false
    };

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
