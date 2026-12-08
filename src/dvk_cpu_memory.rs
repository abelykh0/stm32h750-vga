//! Safe Rust adapter for the embedded PDP-11 physical-memory bridge.
//!
//! This module is intentionally not declared from main.rs yet: its C symbols
//! become linkable only when the upstream CPU translation unit includes
//! pdp11_embedded_memory.inc and is added to the firmware C build.

use crate::dvk_kmd::KmdMemory;

unsafe extern "C" {
    fn pdp11_embedded_memory_size() -> u32;
    fn pdp11_embedded_read_word(physical_address: u32, value: *mut u16) -> i32;
    fn pdp11_embedded_write_bytes(
        physical_address: u32,
        source: *const u8,
        length: u32,
    ) -> i32;
}

/// Checked access to the physical RAM owned by the PDP-11 CPU core.
pub(crate) struct CpuPhysicalMemory;

impl KmdMemory for CpuPhysicalMemory {
    fn read_word(&self, address: u32) -> Option<u16> {
        let mut value = 0u16;
        // The C bridge validates alignment, RAM availability, and the complete
        // two-byte range before dereferencing the CPU's physical memory array.
        let success = unsafe { pdp11_embedded_read_word(address, &mut value) };
        (success != 0).then_some(value)
    }

    fn write_bytes(&mut self, address: u32, bytes: &[u8]) -> bool {
        let Ok(length) = u32::try_from(bytes.len()) else {
            return false;
        };
        // The C bridge validates the complete destination range before copying.
        unsafe { pdp11_embedded_write_bytes(address, bytes.as_ptr(), length) != 0 }
    }

    fn byte_len(&self) -> u32 {
        // Reports the currently configured PDP-11 RAM size.
        unsafe { pdp11_embedded_memory_size() }
    }
}
