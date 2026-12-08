//! Initialization and execution boundary for the embedded PDP-11 CPU core.
//!
//! Initialization binds the fixed guest RAM and resets CPU state. Execution is
//! deliberately opt-in: the foreground scheduler must call `run_slice` only
//! after guest PC/PSW and device-service ordering have been established.

unsafe extern "C" {
    fn cpu_reset(device: *mut core::ffi::c_void) -> i32;
    fn pdp11_embedded_memory_size() -> u32;
    fn pdp11_embedded_set_instruction_budget(instructions: u32);
    fn pdp11_embedded_set_pc(address: u16) -> i32;
    fn pdp11_embedded_get_pc() -> u16;
    fn pdp11_embedded_get_register(register_number: u32, value: *mut u16) -> i32;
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


/// Run a deliberately small RAM-resident CPU smoke test.
///
/// The test writes `MOV #012345,R0; INC R0` at address zero, executes
/// exactly two instructions, then checks R0 and the committed PC. It is
/// opt-in and is not called by startup. Calling it replaces the first six
/// bytes of guest RAM and changes the CPU execution state.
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
