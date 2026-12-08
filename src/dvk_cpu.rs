//! Initialization boundary for the embedded PDP-11 CPU core.
//!
//! This deliberately initializes CPU state and binds the fixed guest RAM,
//! but does not execute guest instructions or alter foreground scheduling.

unsafe extern "C" {
    fn cpu_reset(device: *mut core::ffi::c_void) -> i32;
    fn pdp11_embedded_memory_size() -> u32;
}

pub(crate) fn initialize() -> bool {
    // cpu_reset's embedded implementation accepts a null DEVICE pointer and
    // binds M to the statically allocated SRAM1 guest-memory array.
    let status = unsafe { cpu_reset(core::ptr::null_mut()) };
    status == 0
        && unsafe { pdp11_embedded_memory_size() }
            == crate::dvk_cpu_ram::PDP11_MEMORY_BYTES as u32
}
