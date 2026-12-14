fn main() {
    println!("cargo:rustc-link-search=.");
    println!("cargo:rerun-if-changed=memory.x");

    // Compile the shared PDP-11 CPU interpreter only. Hosted SIMH SCP,
    // device tables and pdp11_io_lib.c remain excluded.
    println!("cargo:rerun-if-changed=vendor/simh/PDP11/pdp11_cpu.c");
    println!("cargo:rerun-if-changed=vendor/simh/PDP11/pdp11_defs.h");
    println!("cargo:rerun-if-changed=vendor/simh/PDP11/pdp11_cpumod.h");
    println!("cargo:rerun-if-changed=vendor/simh/embedded/pdp11_embedded_sim_defs.h");
    println!("cargo:rerun-if-changed=vendor/simh/embedded/pdp11_embedded_memory.h");
    println!("cargo:rerun-if-changed=vendor/simh/embedded/pdp11_embedded_memory.inc");

    cc::Build::new()
        // Keep the guest CPU interpreter optimized for execution speed even
        // though the Rust firmware uses size optimization to fit internal flash.
        .opt_level(3)
        .file("vendor/simh/PDP11/pdp11_cpu.c")
        .include("vendor/simh/PDP11")
        .include("vendor/simh/embedded")
        .define("PDP11_EMBEDDED", None)
        .flag_if_supported("-std=gnu11")
        .warnings(false)
        .compile("pdp11_embedded_cpu");
}
