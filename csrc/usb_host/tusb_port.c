#include <stdbool.h>
#include <stdint.h>

#include "tusb.h"
#include "host/usbh.h"
#include "host/hcd.h"
#include "class/hid/hid_host.h"
#include "dwc2_common.h"

// TinyUSB DWC2 helper uses this CMSIS clock symbol for its delay helper.
uint32_t SystemCoreClock = 480000000UL;

extern void stm32_usb_host_diag(uint8_t stage);

bool stm32_usb_host_init(void) {
  const tusb_rhport_init_t rh_init = {
    .role = TUSB_ROLE_HOST,
    .speed = TUSB_SPEED_FULL
  };

  stm32_usb_host_diag(8);
  const bool initialized = tuh_rhport_init(0, &rh_init);
  if (initialized) {
    // Force the DWC2 VBUS-valid input high in software. The connector's
    // VBUS pin is supplied directly from +5 V, but no VBUS-sense input is
    // routed to the MCU. GOTGCTL.VBVALOEN enables the override and
    // GOTGCTL.VBVALOVAL supplies the valid level.
    DWC2_REG(0)->gotgctl |= (1u << 2) | (1u << 3);

    // TinyUSB has completed host initialization and enabled the root port.
    // Host root port 0 is the STM32H750 dedicated OTG_FS controller.
    stm32_usb_host_diag(9);
  }
  return initialized;
}

// Bit 0: physical root-port connection; bit 1: enumeration reached
// TinyUSB's default device address (before configuration/mount).
uint32_t stm32_usb_host_gintsts(void) {
  return DWC2_REG(0)->gintsts;
}

uint32_t stm32_usb_host_hprt(void) {
  return DWC2_REG(0)->hprt;
}

uint32_t stm32_usb_host_gotgctl(void) {
  return DWC2_REG(0)->gotgctl;
}

uint32_t stm32_usb_host_gccfg(void) {
  return DWC2_REG(0)->stm32_gccfg;
}

uint32_t stm32_usb_host_gusbcfg(void) {
  return DWC2_REG(0)->gusbcfg;
}

uint32_t stm32_usb_host_hcfg(void) {
  return DWC2_REG(0)->hcfg;
}

uint32_t stm32_usb_host_pcgcctl(void) {
  return DWC2_REG(0)->pcgcctl;
}

uint32_t stm32_usb_host_cid(void) {
  return DWC2_REG(0)->guid;
}

uint32_t stm32_usb_host_gsnpsid(void) {
  return DWC2_REG(0)->gsnpsid;
}

uint32_t stm32_usb_host_ghwcfg2(void) {
  return DWC2_REG(0)->ghwcfg2;
}

uint8_t stm32_usb_host_port_state(void) {
  uint8_t state = hcd_port_connect_status(0) ? 0x01u : 0u;
  if (tuh_connected(0)) {
    state |= 0x02u;
  }
  return state;
}

void stm32_usb_host_task(void) {
  tuh_task_ext(0, false);
}

void stm32_usb_host_irq(void) {
  hcd_int_handler(0, true);
}

uint8_t stm32_usb_hid_interface_protocol(uint8_t dev_addr, uint8_t instance) {
  return tuh_hid_interface_protocol(dev_addr, instance);
}

uint8_t stm32_usb_hid_get_protocol(uint8_t dev_addr, uint8_t instance) {
  return tuh_hid_get_protocol(dev_addr, instance);
}

bool stm32_usb_hid_set_protocol(uint8_t dev_addr, uint8_t instance, uint8_t protocol) {
  return tuh_hid_set_protocol(dev_addr, instance, protocol);
}

bool stm32_usb_hid_receive_report(uint8_t dev_addr, uint8_t instance) {
  return tuh_hid_receive_report(dev_addr, instance);
}
