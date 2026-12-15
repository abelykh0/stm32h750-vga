//! MPU attributes for memory shared with display DMA peripherals.

use core::ptr::{read_volatile, write_volatile};

// Cortex-M7 MPU registers.
const MPU_BASE: usize = 0xE000_ED90;
const MPU_CTRL: *mut u32 = (MPU_BASE + 0x04) as *mut u32;
const MPU_RNR: *mut u32 = (MPU_BASE + 0x08) as *mut u32;
const MPU_RBAR: *mut u32 = (MPU_BASE + 0x0C) as *mut u32;
const MPU_RASR: *mut u32 = (MPU_BASE + 0x10) as *mut u32;

const MPU_ENABLE: u32 = 1 << 0;
const MPU_PRIVDEFENA: u32 = 1 << 2;

const REGION_ENABLE: u32 = 1 << 0;
const REGION_SIZE_128_KIB: u32 = 16 << 1;
const REGION_SIZE_256_KIB: u32 = 17 << 1;
const REGION_XN: u32 = 1 << 28;
const REGION_FULL_ACCESS: u32 = 0b011 << 24;
// TEX=001, S=1, C=0, B=0: shareable normal, non-cacheable memory.
const REGION_NORMAL_NON_CACHEABLE: u32 = (1 << 19) | (1 << 18);

/// Configure DMA-visible memory before enabling the Cortex-M7 D-cache.
///
/// Region 0 covers the 180 KiB pair of LTDC stripe buffers in AXI SRAM
/// (the MPU region is 256 KiB). Region 1 covers the MDMA command buffers
/// and linked-list nodes in SRAM2 (128 KiB).
pub(crate) fn configure_dma_memory() {
    unsafe {
        // Disable the MPU while replacing its region descriptors.
        write_volatile(MPU_CTRL, 0);
        core::arch::asm!("dsb", "isb", options(nostack, preserves_flags));

        // Region 0: 0x2400_0000..0x2403_FFFF, AXI SRAM stripe buffers.
        write_volatile(MPU_RNR, 0);
        write_volatile(MPU_RBAR, 0x2400_0000);
        write_volatile(
            MPU_RASR,
            REGION_XN
                | REGION_FULL_ACCESS
                | REGION_NORMAL_NON_CACHEABLE
                | REGION_SIZE_256_KIB
                | REGION_ENABLE,
        );

        // Region 1: 0x3002_0000..0x3003_FFFF, MDMA command storage.
        write_volatile(MPU_RNR, 1);
        write_volatile(MPU_RBAR, 0x3002_0000);
        write_volatile(
            MPU_RASR,
            REGION_XN
                | REGION_FULL_ACCESS
                | REGION_NORMAL_NON_CACHEABLE
                | REGION_SIZE_128_KIB
                | REGION_ENABLE,
        );

        // Keep the privileged default memory map for all other addresses.
        write_volatile(MPU_CTRL, MPU_ENABLE | MPU_PRIVDEFENA);
        core::arch::asm!("dsb", "isb", options(nostack, preserves_flags));
    }

    // Read back CTRL to ensure the configuration write has completed.
    let _ = unsafe { read_volatile(MPU_CTRL) };
}
