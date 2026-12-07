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
    // Host-mode VBUS-valid override: bypass the PHY VBUS-valid comparator.
    // GOTGCTL.VBVALOEN (bit 2) enables the override; VBVALOVAL (bit 3)
    // forces VBUS-valid high. This is distinct from A-session-valid
    // override (AVALOEN/AVALOVAL, bits 4/5).
    DWC2_REG(0)->gotgctl |= (1u << 2) | (1u << 3);
    stm32_usb_host_diag(9);
  }
  return initialized;
}

// Bit 0: physical root-port connection; bit 1: enumeration reached
// TinyUSB's default device address (before configuration/mount).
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

uint32_t stm32_usb_host_gintsts(void) {
  return DWC2_REG(0)->gintsts;
}

// Sample the actual MCU pad levels: bit 0 = PA11/DM, bit 1 = PA12/DP.
uint8_t stm32_usb_host_gpio_pads(void) {
  const uint32_t idr = GPIOA->IDR;
  return (uint8_t)(((idr >> 11) & 1u) | (((idr >> 12) & 1u) << 1));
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
