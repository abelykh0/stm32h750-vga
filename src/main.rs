#![no_std]
#![no_main]

mod board;
mod ltdc;
mod text;
mod renderer;
#[path = "../fonts/font_data.rs"]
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
mod dvk_settings;
mod ps2_keyboard;
#[cfg(feature = "cpu-measurement")]
mod cpu;

use cortex_m_rt::entry;
use panic_halt as _;
use stm32h7xx_hal::pac;


unsafe extern "C" {
    static __itcm_load: u8;
    static mut __itcm_start: u8;
    static __itcm_end: u8;
}

/// Copy time-critical interrupt handlers from their Flash load image to ITCM.
/// ITCM is kept separate from DMA-visible SRAM and is ready before IRQs are enabled.
fn initialize_itcm() {
    unsafe {
        let source = core::ptr::addr_of!(__itcm_load);
        let destination = core::ptr::addr_of_mut!(__itcm_start);
        let length = core::ptr::addr_of!(__itcm_end) as usize - destination as usize;
        core::ptr::copy_nonoverlapping(source, destination, length);
    }
    cortex_m::asm::dsb();
    cortex_m::asm::isb();
}

#[entry]
fn main() -> ! {
    // Populate ITCM before enabling any peripheral interrupts.
    initialize_itcm();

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
    ps2_keyboard::init(&mut core);

    // Initialize guest RAM and reset the PDP-11 core; skip startup smoke tests.
    dvk_cpu_ram::initialize();
    let cpu_ready = dvk_cpu::initialize();
    if cpu_ready {
        // Initialize all Qbus devices, including the DW controller's timed
        // power-on seek, before loading the guest bootstrap sector.
        dvk_qbus::reset_for_boot();
    }

    // Mount the FAT volume and retain the KMD and optional DW image handles.
    let mut disk_images = if cpu_ready {
        dvk_disk::DiskImages::mount(sdmmc).ok()
    } else {
        None
    };
    // Mount validates all four configured KMD images; the DW image is optional.
    let image_valid = disk_images.is_some();
    if let Some(images) = disk_images.as_ref() { let cfg=images.config(); dvk_cpu::configure_clock(cfg.cpu_hz); dvk_qbus::configure_terminal_baud(cfg.baud); }

    // Read the raw 8 KiB MC1201.02 monitor image once, then close its file.
    // The ROM buffer is separate from guest RAM and is not modified afterward.
    if let Some(images) = disk_images.as_ref() {
        let _ = images.load_monitor_rom(dvk_cpu_ram::monitor_rom_buffer());
    }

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
    if !status.is_empty() {
        text::show_error_message(status);
    }

    // Draw host shell first, then place the independent guest terminal viewport over it.
    dvk_shell::draw(disk_images.as_ref());
    let mut terminal = dvk_terminal::Terminal::new();

    // Keep the host settings hotkey available even when CPU initialization,
    // disk validation, or boot-sector loading failed.
    #[cfg(not(feature = "cpu-measurement"))]
    {
        let mut guest_running = boot_loaded;
        loop {
            let action = if guest_running {
                let Some(images) = disk_images.as_ref() else {
                    guest_running = false;
                    continue;
                };
                dvk_cpu::run_boot_loop(images, &mut terminal)
            } else {
                if !ps2_keyboard::take_settings_request() {
                    core::hint::spin_loop();
                    continue;
                }
                dvk_cpu::HostAction::Settings
            };
            match action {
                dvk_cpu::HostAction::Settings => {
                    // Release every KMD/DW file handle before the editor opens dvk3.ini.
                    terminal.set_host_cursor_visible(false);
                    drop(disk_images.take());
                    let _saved = dvk_settings::run();
                    terminal.set_host_cursor_visible(true);

                    // Both F10 and Escape return through the same F5-equivalent restart.
                    disk_images = dvk_disk::DiskImages::reopen_from_mounted().ok();
                    let Some(images) = disk_images.as_ref() else {
                        text::show_error_message(b"SETTINGS: DISK REOPEN FAIL");
                        guest_running = false;
                        continue;
                    };
                    let config = images.config();
                    dvk_cpu::configure_clock(config.cpu_hz);
                    dvk_qbus::configure_terminal_baud(config.baud);
                    dvk_shell::draw(Some(images));
                    terminal.reset_for_guest_restart();
                    if !dvk_cpu::initialize() {
                        guest_running = false;
                        continue;
                    }
                    dvk_qbus::reset_for_boot();
                    guest_running = dvk_cpu::load_boot_sector(images, config.boot_unit);
                }
            }
        }
    }

    // Optional benchmark occupies the foreground only when explicitly enabled.
    #[cfg(feature = "cpu-measurement")]
    cpu::run_benchmark()
}


