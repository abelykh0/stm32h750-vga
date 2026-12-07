use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

const TINYUSB_REV: &str = "dae3f9a366bfcddbf9dcf1b48d7500286a849539";
const CMSIS_DEVICE_REV: &str = "693f8f0a37e7396b234e177f7570b818de0f45bd";
const CMSIS_CORE_REV: &str = "2b7495b8535bdcb306dac29b9ded4cfb679d7e5c";
const STM32_HAL_REV: &str = "v1.11.3";

fn run(command: &mut Command) {
    let status = command.status().expect("failed to execute external build command");
    assert!(status.success(), "external build command failed: {command:?}");
}

fn checkout_repo(url: &str, revision: &str, destination: &Path) {
    if !destination.join(".git").exists() {
        if destination.exists() {
            fs::remove_dir_all(destination).expect("failed to clear incomplete dependency checkout");
        }
        run(Command::new("git")
            .args(["clone", "--depth", "1", "--filter=blob:none", "--no-checkout", url])
            .arg(destination));
    }

    // A clone created with --no-checkout can already point HEAD at the
    // requested commit while its working tree is still empty. The marker is
    // written only after the exact revision has been checked out.
    let marker = destination.join(".git/usb-build-revision");
    let checked_out = fs::read_to_string(&marker)
        .map(|value| value.trim() == revision)
        .unwrap_or(false);

    if !checked_out {
        run(Command::new("git")
            .current_dir(destination)
            .args(["fetch", "--depth", "1", "origin", revision]));
        // Fetch writes the requested commit/tag to FETCH_HEAD, but a
        // fetched tag name is not necessarily created as a local tag.
        // Resolve FETCH_HEAD to an object ID before detached checkout; this
        // works for both pinned commit hashes and release tags on older Git.
        let output = Command::new("git")
            .current_dir(destination)
            .args(["rev-parse", "--verify", "FETCH_HEAD^{commit}"])
            .output()
            .expect("failed to resolve fetched dependency revision");
        assert!(
            output.status.success(),
            "failed to resolve fetched dependency revision {revision}"
        );
        let commit = String::from_utf8(output.stdout)
            .expect("git returned a non-UTF8 commit ID")
            .trim()
            .to_owned();
        run(Command::new("git")
            .current_dir(destination)
            .args(["checkout", "--detach", &commit]));
        fs::write(marker, revision).expect("failed to record dependency revision");
    }
}

fn remove_stm32_host_experiments(source: &mut String) {
    *source = source.replace(
        "  // Board has no OTG_FS VBUS-sense connection: force A-session-valid.\n  // This does not source +5 V; the connector still needs real VBUS.\n  dwc2->gotgctl |= (1u << 4) | (1u << 5); // AVALOEN | AVALOVAL\n",
        "",
    );
    *source = source.replace(
        "  // Match STM32H7 HAL: allow 200 ms for host VBUS to stabilize.\n  tusb_time_delay_ms_api(200);\n",
        "",
    );
    *source = source.replace(
        "    // STM32H750 embedded FS PHY runs at 48 MHz: select 48 MHz and set 1 ms frame interval.\n    dwc2->hcfg = (dwc2->hcfg & ~0x3u) | 0x1u;\n    dwc2->hfir = 48000u;\n",
        "",
    );
}

fn remove_stm32_host_port_power_settle_delay(source: &mut String) {
    *source = source.replace(
        "  dwc2->hprt = HPRT_POWER; // turn on VBUS\n  // Wait for STM32H7 host port power to settle, matching HAL USB_HostInit().\n  tusb_time_delay_ms_api(200);",
        "  dwc2->hprt = HPRT_POWER; // turn on VBUS",
    );
}

fn enable_stm32_fs_phy_after_core_reset(source: &mut String) {
    // ST's STM32H7 HAL enables the embedded FS transceiver after core reset.
    // TinyUSB's generic STM32 hook sets PWRDWN before reset; reassert it here.
    let target = "  TU_ASSERT(dwc2_core_init(rhport, is_hs_phy, is_dma));";
    if !source.contains("Reassert the STM32H7 FS transceiver enable after core reset") {
        let count = source.matches(target).count();
        assert_eq!(count, 1, "expected one DWC2 core-init call for FS PHY enable, found {count}");
        *source = source.replacen(
            target,
            "  TU_ASSERT(dwc2_core_init(rhport, is_hs_phy, is_dma));\n  // Reassert the STM32H7 FS transceiver enable after core reset.\n  dwc2->stm32_gccfg |= STM32_GCCFG_PWRDWN;",
            1,
        );
    }
}

fn restart_stm32_fs_phy_clock(source: &mut String) {
    // STM32H7 HAL USB_HostInit() starts by clearing PCGCCTL so the PHY clock
    // is ungated. TinyUSB's DWC2 host init does not perform this STM32 step.
    let target = "  stm32_usb_host_diag(14);";
    if !source.contains("Restart the STM32H7 FS PHY clock before port power") {
        let count = source.matches(target).count();
        assert_eq!(count, 1, "expected one host-mode transition point for PHY clock restart, found {count}");
        *source = source.replacen(
            target,
            "  stm32_usb_host_diag(14);\n  // Restart the STM32H7 FS PHY clock before port power.\n  dwc2->pcgcctl = 0;",
            1,
        );
    }
}

fn match_stm32_fs_phy_host_speed(source: &mut String) {
    // The dedicated FS PHY is used at full speed. Match STM32H7 HAL:
    // FSLSS is set for a full-speed host; FSLSPCS selects its 48 MHz clock.
    let previous_patch = "  // Embedded FS PHY: keep full/low-speed-only host mode enabled.\\n  if (!is_hs_phy) dwc2->hcfg |= HCFG_FSLS_ONLY;\\n\\n";
    let old_patch = "  // Embedded FS PHY: match STM32H7 HAL host configuration.\\n  if (!is_hs_phy) dwc2->hcfg &= ~HCFG_FSLS_ONLY;\\n\\n";
    let new_patch = "  // STM32H750 dedicated FS PHY: match STM32 HAL host configuration.\\n  if (!is_hs_phy) {\\n    dwc2->hcfg |= HCFG_FSLS_ONLY;\\n    dwc2->hcfg = (dwc2->hcfg & ~0x3u) | 0x1u; // 48 MHz FS/LS clock\\n    dwc2->hfir = 48000u;\\n  }\\n\\n";
    if source.contains("STM32H750 dedicated FS PHY: match STM32 HAL host configuration") {
        // Normalize an already-patched OUT_DIR from earlier builds.
        *source = source.replace("dwc2->hcfg &= ~HCFG_FSLS_ONLY;", "dwc2->hcfg |= HCFG_FSLS_ONLY;");
    } else if source.contains(previous_patch) {
        *source = source.replace(previous_patch, new_patch);
    } else if source.contains(old_patch) {
        *source = source.replace(old_patch, new_patch);
    } else {
        let target = "  // configure a fixed-allocated fifo scheme";
        let count = source.matches(target).count();
        assert_eq!(count, 1, "expected one DWC2 host FIFO initialization point, found {count}");
        *source = source.replacen(target, &format!("{}{}", new_patch, target), 1);
    }
}

fn configure_host_without_vbus_sensing(source: &mut String) {
    // HNP/SRP are disabled and GCCFG.VBDEN is clear. RM0433 says the VBUS
    // sense pin is not required in this fixed-host configuration; do not
    // force either A-session-valid or VBUS-valid through GOTGCTL.
    *source = source.replace(
        "  // Fixed-VBUS board: force the DWC2 VBUS-valid input before port power.\n  dwc2->gotgctl |= (1u << 2) | (1u << 3); // VBVALOEN | VBVALOVAL",
        "",
    );
    let target = "  stm32_usb_host_diag(14);";
    if !source.contains("No VBUS sensing: leave DWC2 session overrides disabled") {
        let count = source.matches(target).count();
        assert_eq!(count, 1, "expected one host-mode transition point for VBUS configuration, found {count}");
        *source = source.replacen(
            target,
            "  stm32_usb_host_diag(14);\n  // No VBUS sensing: leave DWC2 session overrides disabled.\n  dwc2->gotgctl &= ~((1u << 2) | (1u << 3) | (1u << 4) | (1u << 5)); // VBVALOEN/OVAL, AVALOEN/OVAL",
            1,
        );
    }
}

fn enable_stm32h7_otg_hs_controller(tinyusb: &Path) {
    // TinyUSB's STM32H7 port expects FS first and HS second in its controller table.
    let path = tinyusb.join("src/portable/synopsys/dwc2/dwc2_stm32.h");
    let mut source = fs::read_to_string(&path).expect("failed to read TinyUSB STM32 DWC2 port header");
    let target = "  // NOTE: H7 with only 1 USB port: H72x / H73x / H7Ax / H7Bx";
    let old_mapping = "  // STM32H750: expose OTG_HS1 as TinyUSB root port 1; OTG_FS remains root port 0.\n  #if defined(USB2_OTG_FS)\n    #define USB_OTG_HS_PERIPH_BASE USB1_OTG_HS_PERIPH_BASE\n  #endif\n\n";
    let new_mapping = "  // STM32H750: expose both USB cores in TinyUSB root-port order.\n  #if defined(USB2_OTG_FS)\n    #define USB_OTG_FS_PERIPH_BASE USB2_OTG_FS_PERIPH_BASE\n    #define USB_OTG_HS_PERIPH_BASE USB1_OTG_HS_PERIPH_BASE\n  #endif\n\n";
    if source.contains("STM32H750: expose both USB cores in TinyUSB root-port order") {
        return;
    }
    if source.contains(old_mapping) {
        source = source.replace(old_mapping, new_mapping);
    } else {
        let count = source.matches(target).count();
        assert_eq!(count, 1, "expected one STM32H7 TinyUSB port mapping point, found {count}");
        source = source.replacen(target, &format!("{}{}", new_mapping, target), 1);
    }
    fs::write(path, source).expect("failed to enable STM32H750 OTG_HS controller in TinyUSB");
}

fn instrument_tinyusb_hcd(tinyusb: &Path) {
    let path = tinyusb.join("src/portable/synopsys/dwc2/hcd_dwc2.c");
    let mut source = fs::read_to_string(&path).expect("failed to read TinyUSB DWC2 host source");
    if source.contains("stm32_usb_host_diag(10);") {
        // Keep diagnostic hooks, but restore TinyUSB's stock host setup.
        remove_stm32_host_experiments(&mut source);
        enable_stm32_fs_phy_after_core_reset(&mut source);
        restart_stm32_fs_phy_clock(&mut source);
        match_stm32_fs_phy_host_speed(&mut source);
        configure_host_without_vbus_sensing(&mut source);
        remove_stm32_host_port_power_settle_delay(&mut source);
        fs::write(path, source).expect("failed to normalize TinyUSB DWC2 host source");
        return;
    }

    let replacements = [
        (
            "#include \"tusb_option.h\"",
            "#include \"tusb_option.h\"\n\nextern void stm32_usb_host_diag(uint8_t stage);",
            "diagnostic declaration",
        ),
        (
            "bool hcd_init(uint8_t rhport, const tusb_rhport_init_t* rh_init) {",
            "bool hcd_init(uint8_t rhport, const tusb_rhport_init_t* rh_init) {\n  stm32_usb_host_diag(10);",
            "HCD entry",
        ),
        (
            "  TU_ASSERT(dwc2_core_init(rhport, is_hs_phy, is_dma));",
            "  stm32_usb_host_diag(11);\n  TU_ASSERT(dwc2_core_init(rhport, is_hs_phy, is_dma));\n  stm32_usb_host_diag(12);",
            "DWC2 core initialization",
        ),
        (
            "while ((dwc2->gintsts & GINTSTS_CMOD) != GINTSTS_CMODE_HOST) {}",
            "stm32_usb_host_diag(13);\n  while ((dwc2->gintsts & GINTSTS_CMOD) != GINTSTS_CMODE_HOST) {}\n  stm32_usb_host_diag(14);\n  // Board has no OTG_FS VBUS-sense connection: force A-session-valid.\n  // This does not source +5 V; the connector still needs real VBUS.\n  dwc2->gotgctl |= (1u << 4) | (1u << 5); // AVALOEN | AVALOVAL",
            "host-mode transition",
        ),
    ];

    for (old, new, label) in replacements {
        let count = source.matches(old).count();
        assert_eq!(count, 1, "expected one TinyUSB patch target for {label}, found {count}");
        source = source.replacen(old, new, 1);
    }

    remove_stm32_host_experiments(&mut source);
    enable_stm32_fs_phy_after_core_reset(&mut source);
    restart_stm32_fs_phy_clock(&mut source);
    match_stm32_fs_phy_host_speed(&mut source);
    configure_host_without_vbus_sensing(&mut source);
    remove_stm32_host_port_power_settle_delay(&mut source);
    fs::write(path, source).expect("failed to write instrumented TinyUSB DWC2 host source");
}


fn instrument_tinyusb_dcd(tinyusb: &Path) {
    let path = tinyusb.join("src/portable/synopsys/dwc2/dcd_dwc2.c");
    let mut source = fs::read_to_string(&path).expect("failed to read TinyUSB DWC2 device source");
    // Normalize older generated instrumentation when Cargo reuses OUT_DIR.
    source = source.replace("dwc2->gccfg", "dwc2->stm32_gccfg");
    source = source.replace("USB2_OTG_FS->GCCFG", "dwc2->stm32_gccfg");
    source = source.replace(
        "dwc2->grxfsiz, dwc2->gusbcfg, dwc2->stm32_gccfg, dwc2->gotgctl,",
        "dwc2->grxfsiz, dwc2->gusbcfg, dwc2->gotgctl,",
    );
    source = source.replace(
        "uint32_t rxfsiz, uint32_t gusbcfg, uint32_t gccfg, uint32_t gotgctl,",
        "uint32_t rxfsiz, uint32_t gusbcfg, uint32_t gotgctl,",
    );
    source = source.replace(
        "dwc2->dctl, dwc2->gahbcfg);",
        "dwc2->dctl, dwc2->gahbcfg, dwc2->epout[0].doepctl,\n      dwc2->epout[0].doeptsiz, dwc2->epin[0].diepctl, dwc2->stm32_gccfg);",
    );
    source = source.replace(
        "stm32_usb_device_core_diag(dwc2->gintsts, gintmask, dwc2->dsts);",
        "stm32_usb_device_core_diag(dwc2->gintsts, gintmask, dwc2->dsts,\n      dwc2->grxfsiz, dwc2->gusbcfg, dwc2->gotgctl,\n      dwc2->dctl, dwc2->gahbcfg, dwc2->epout[0].doepctl,\n      dwc2->epout[0].doeptsiz, dwc2->epin[0].diepctl, dwc2->stm32_gccfg);",
    );

    let declaration = r#"#include "tusb_option.h""#;
    if !source.contains("extern void stm32_usb_device_rx_diag(uint32_t status);") {
        let count = source.matches(declaration).count();
        assert_eq!(count, 1, "expected one TinyUSB DCD include insertion point, found {count}");
        source = source.replacen(
            declaration,
            r#"#include "tusb_option.h"

extern void stm32_usb_device_rx_diag(uint32_t status);
extern void stm32_usb_device_irq_diag(uint32_t raw_status, uint32_t pending_status, uint32_t rx_status);
extern void stm32_usb_device_core_diag(uint32_t raw_status, uint32_t mask, uint32_t dsts,
    uint32_t rxfsiz, uint32_t gusbcfg, uint32_t gotgctl,
    uint32_t dctl, uint32_t gahbcfg, uint32_t doepctl0,
    uint32_t doeptsiz0, uint32_t diepctl0, uint32_t gccfg);"#,
            1,
        );
    } else {
        let old_declaration =
            "extern void stm32_usb_device_core_diag(uint32_t raw_status, uint32_t mask, uint32_t dsts);";
        if source.contains(old_declaration) {
            source = source.replace(
                old_declaration,
                "extern void stm32_usb_device_core_diag(uint32_t raw_status, uint32_t mask, uint32_t dsts,\n    uint32_t rxfsiz, uint32_t gusbcfg, uint32_t gotgctl,\n    uint32_t dctl, uint32_t gahbcfg, uint32_t doepctl0,\n    uint32_t doeptsiz0, uint32_t diepctl0, uint32_t gccfg);",
            );
        }
    }

    if !source.contains("#include \"stm32h750xx.h\"") {
        let include_target = r#"#include "tusb_option.h""#;
        let count = source.matches(include_target).count();
        assert_eq!(count, 1, "expected one TinyUSB DCD CMSIS include insertion point, found {count}");
        source = source.replacen(
            include_target,
            "#include \"tusb_option.h\"\n\n#include \"stm32h750xx.h\"",
            1,
        );
    }

    // Upgrade an already-instrumented DCD source from the previous 8-argument
    // snapshot to the EP0/PHY snapshot when Cargo reuses OUT_DIR.
    source = source.replace(
        r#"extern void stm32_usb_device_core_diag(uint32_t raw_status, uint32_t mask, uint32_t dsts,
    uint32_t rxfsiz, uint32_t gusbcfg, uint32_t gotgctl,
    uint32_t dctl, uint32_t gahbcfg);"#,
        r#"extern void stm32_usb_device_core_diag(uint32_t raw_status, uint32_t mask, uint32_t dsts,
    uint32_t rxfsiz, uint32_t gusbcfg, uint32_t gotgctl,
    uint32_t dctl, uint32_t gahbcfg, uint32_t doepctl0,
    uint32_t doeptsiz0, uint32_t diepctl0, uint32_t gccfg);"#,
    );

    // Normalize reused OUT_DIR files that already contain the RX hook.
    if !source.contains("extern void stm32_usb_device_irq_diag(") {
        let rx_decl = "extern void stm32_usb_device_rx_diag(uint32_t status);";
        let count = source.matches(rx_decl).count();
        assert_eq!(count, 1, "expected one TinyUSB RX diagnostic declaration, found {count}");
        source = source.replace(
            rx_decl,
            "extern void stm32_usb_device_rx_diag(uint32_t status);\\nextern void stm32_usb_device_irq_diag(uint32_t raw_status, uint32_t pending_status, uint32_t rx_status);",
        );
    } else {
        source = source.replace(
            "extern void stm32_usb_device_irq_diag(uint32_t raw_status, uint32_t pending_status);",
            "extern void stm32_usb_device_irq_diag(uint32_t raw_status, uint32_t pending_status, uint32_t rx_status);",
        );
        source = source.replace(
            "stm32_usb_device_irq_diag(dwc2->gintsts, gintsts);",
            "stm32_usb_device_irq_diag(dwc2->gintsts, gintsts, dwc2->grxstsr);",
        );
    }

    let rx_target = "  const uint8_t epnum = grxstsp.ep_ch_num;";
    if !source.contains("stm32_usb_device_rx_diag(grxstsp.value);") {
        let count = source.matches(rx_target).count();
        assert_eq!(count, 1, "expected one TinyUSB RX status insertion point, found {count}");
        source = source.replacen(
            rx_target,
            "  const uint8_t epnum = grxstsp.ep_ch_num;\n  stm32_usb_device_rx_diag(grxstsp.value);",
            1,
        );
    }

    let irq_target = "  const uint32_t gintsts = dwc2->gintsts & gintmask;";
    if !source.contains("stm32_usb_device_core_diag(dwc2->gintsts, gintmask, dwc2->dsts,") {
        let count = source.matches(irq_target).count();
        assert_eq!(count, 1, "expected one TinyUSB DCD IRQ insertion point, found {count}");
        source = source.replacen(
            irq_target,
            "  const uint32_t gintsts = dwc2->gintsts & gintmask;\n  stm32_usb_device_core_diag(dwc2->gintsts, gintmask, dwc2->dsts,\n      dwc2->grxfsiz, dwc2->gusbcfg, dwc2->gotgctl,\n      dwc2->dctl, dwc2->gahbcfg, dwc2->epout[0].doepctl,\n      dwc2->epout[0].doeptsiz, dwc2->epin[0].diepctl, dwc2->stm32_gccfg);",
            1,
        );
    }

    // Insert the instantaneous IRQ hook independently of the core snapshot.
    if !source.contains("stm32_usb_device_irq_diag(dwc2->gintsts, gintsts, dwc2->grxstsr);") {
        let count = source.matches(irq_target).count();
        assert_eq!(count, 1, "expected one TinyUSB DCD IRQ status line, found {count}");
        source = source.replacen(
            irq_target,
            "  const uint32_t gintsts = dwc2->gintsts & gintmask;\n  stm32_usb_device_irq_diag(dwc2->gintsts, gintsts);",
            1,
        );
    }

    // Capture again after bus-reset handling, when dfifo_device_init() has
    // programmed GRXFSIZ and the EP0 FIFO allocation.
    let reset_target = "    handle_bus_reset(rhport);";
    if !source.contains("// Post-reset snapshot: TinyUSB has now configured GRXFSIZ and EP0.") {
        let count = source.matches(reset_target).count();
        assert_eq!(count, 1, "expected one bus-reset handler call, found {count}");
        source = source.replacen(
            reset_target,
            "    handle_bus_reset(rhport);\n    // Post-reset snapshot: TinyUSB has now configured GRXFSIZ and EP0.\n    stm32_usb_device_core_diag(dwc2->gintsts, dwc2->gintmsk, dwc2->dsts,\n        dwc2->grxfsiz, dwc2->gusbcfg, dwc2->gotgctl,\n        dwc2->dctl, dwc2->gahbcfg, dwc2->epout[0].doepctl,\n        dwc2->epout[0].doeptsiz, dwc2->epin[0].diepctl, dwc2->stm32_gccfg);",
            1,
        );
    }

    fs::write(path, source).expect("failed to write instrumented TinyUSB DWC2 device source");
}


fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=csrc/usb_host/tusb_config.h");
    println!("cargo:rerun-if-changed=csrc/usb_host/tusb_port.c");
    println!("cargo:rerun-if-changed=csrc/usb_host/system_clock.h");
    println!("cargo:rerun-if-changed=csrc/usb_device/tusb_port.c");
    println!("cargo:rerun-if-changed=csrc/usb_hal_host/hal_host.c");
    println!("cargo:rerun-if-changed=csrc/usb_hal_host/stm32h7xx_hal_conf.h");
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_USB_DEVICE_TEST");
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_USB_HS_DEVICE_TEST");
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_USB_HAL_HOST_TEST");
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_PS2_KEYBOARD");

    // The PS/2 default build has no USB dependency or USB interrupt path.
    if env::var_os("CARGO_FEATURE_PS2_KEYBOARD").is_some() {
        return;
    }

    let usb_fs_device_test = env::var_os("CARGO_FEATURE_USB_DEVICE_TEST").is_some();
    let usb_hs_device_test = env::var_os("CARGO_FEATURE_USB_HS_DEVICE_TEST").is_some();
    let usb_hal_host_test = env::var_os("CARGO_FEATURE_USB_HAL_HOST_TEST").is_some();
    assert!(!(usb_fs_device_test && usb_hs_device_test), "select only one USB device test feature");
    let usb_device_test = usb_fs_device_test || usb_hs_device_test;
    assert!(!(usb_hal_host_test && usb_device_test), "usb-hal-host-test cannot be combined with a USB device test feature");
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR not set"));
    let deps = out_dir.join("usb-deps");
    fs::create_dir_all(&deps).expect("failed to create USB dependency directory");

    // Keep third-party source outside the repository and pin every checkout.
    let tinyusb = deps.join("tinyusb");
    let cmsis_device = deps.join("cmsis-device-h7");
    let cmsis_core = deps.join("cmsis-core");
    let stm32_hal = deps.join("stm32h7xx-hal-driver");

    if !usb_hal_host_test {
        checkout_repo(
            "https://github.com/hathach/tinyusb.git",
            TINYUSB_REV,
            &tinyusb,
        );
    }
    checkout_repo(
        "https://github.com/STMicroelectronics/cmsis-device-h7.git",
        CMSIS_DEVICE_REV,
        &cmsis_device,
    );

    if usb_hal_host_test {
        checkout_repo(
            "https://github.com/STMicroelectronics/stm32h7xx-hal-driver.git",
            STM32_HAL_REV,
            &stm32_hal,
        );
    } else {
        enable_stm32h7_otg_hs_controller(&tinyusb);

        // Keep role-specific diagnostics out of the inactive TinyUSB driver.
        if usb_device_test {
            instrument_tinyusb_dcd(&tinyusb);
        } else {
            instrument_tinyusb_hcd(&tinyusb);
        }
    }

    checkout_repo(
        "https://github.com/ARM-software/CMSIS_5.git",
        CMSIS_CORE_REV,
        &cmsis_core,
    );

    let target = env::var("TARGET").expect("TARGET not set");
    let mut build = cc::Build::new();
    build
        .target(&target)
        .include(cmsis_device.join("Include"))
        .include(cmsis_core.join("CMSIS/Core/Include"))
        .define("STM32H750xx", None)
        .define("HSE_VALUE", "25000000U")
        .flag_if_supported("-std=gnu11")
        .flag_if_supported("-fno-strict-aliasing")
        .flag_if_supported("-ffunction-sections")
        .flag_if_supported("-fdata-sections")
        .warnings(false);

    if usb_hal_host_test {
        build
            .include("csrc/usb_hal_host")
            .include(stm32_hal.join("Inc"))
            .include(stm32_hal.join("Inc/Legacy"))
            .define("USE_HAL_DRIVER", None)
            .file(stm32_hal.join("Src/stm32h7xx_hal_hcd.c"))
            .file(stm32_hal.join("Src/stm32h7xx_ll_usb.c"))
            .file("csrc/usb_hal_host/hal_host.c");
    } else {
        build
            .include("csrc/usb_host")
            .flag("-include")
            .flag("csrc/usb_host/system_clock.h")
            .include(tinyusb.join("src"))
            .include(tinyusb.join("src/portable/synopsys/dwc2"))
            .file(tinyusb.join("src/tusb.c"))
            .file(tinyusb.join("src/common/tusb_fifo.c"));

        if usb_hs_device_test {
            build.define("USB_HS_DEVICE_TEST", None);
        }
    }

    if usb_hal_host_test {
        // The isolated ST HAL HCD test uses the same OTG_FS hardware and
        // clocks, but bypasses TinyUSB entirely.
    } else if usb_device_test {
        build
            .define("USB_DEVICE_TEST", None)
            .file(tinyusb.join("src/device/usbd.c"))
            .file(tinyusb.join("src/class/cdc/cdc_device.c"))
            .file(tinyusb.join("src/portable/synopsys/dwc2/dwc2_common.c"))
            .file(tinyusb.join("src/portable/synopsys/dwc2/dcd_dwc2.c"))
            .file("csrc/usb_device/tusb_port.c");
    } else {
        build
            .file(tinyusb.join("src/host/usbh.c"))
            .file(tinyusb.join("src/host/hub.c"))
            .file(tinyusb.join("src/class/hid/hid_host.c"))
            .file(tinyusb.join("src/portable/synopsys/dwc2/dwc2_common.c"))
            .file(tinyusb.join("src/portable/synopsys/dwc2/hcd_dwc2.c"))
            .file("csrc/usb_host/tusb_port.c");
    }

    if usb_hal_host_test {
        build.compile("stm32_hal_host");
        println!("cargo:rerun-if-changed={}", stm32_hal.join("Src").display());
        println!("cargo:rerun-if-changed={}", stm32_hal.join("Inc").display());
    } else {
        build.compile("tinyusb");
        println!("cargo:rerun-if-changed={}", tinyusb.join("src").display());
    }

    println!("cargo:rerun-if-changed={}", cmsis_device.join("Include").display());
    println!("cargo:rerun-if-changed={}", cmsis_core.join("CMSIS/Core/Include").display());
}
