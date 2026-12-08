//! Minimal Qbus stubs for the isolated PDP-11 instruction smoke test.
//!
//! The test program executes only register/immediate instructions. No physical
//! I/O page is enabled until the KMD/Qbus backend is integrated.

const SCPE_NXM: i32 = 64;

#[unsafe(no_mangle)]
pub extern "C" fn iopageR(data: *mut i32, _address: u32, _access: i32) -> i32 {
    if !data.is_null() {
        // The caller must treat this as a non-existent Qbus address.
    }
    SCPE_NXM
}

#[unsafe(no_mangle)]
pub extern "C" fn iopageW(_data: i32, _address: u32, _access: i32) -> i32 {
    SCPE_NXM
}

#[unsafe(no_mangle)]
pub extern "C" fn pdp11_embedded_reset_devices() {
    // No devices are linked into this CPU-only test.
}
