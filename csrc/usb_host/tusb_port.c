#include <stdbool.h>
#include <stdint.h>

#include "tusb.h"
#include "host/usbh.h"
#include "host/hcd.h"
#include "class/hid/hid_host.h"

// TinyUSB DWC2 helper uses this CMSIS clock symbol for its delay helper.
uint32_t SystemCoreClock = 480000000UL;

bool stm32_usb_host_init(void) {
  const tuh_configure_dwc2_t dwc2_config = {
    .use_hs_phy = false
  };

  if (!tuh_configure(1, TUH_CFGID_DWC2, &dwc2_config)) {
    return false;
  }

  const tusb_rhport_init_t rh_init = {
    .role = TUSB_ROLE_HOST,
    .speed = TUSB_SPEED_FULL
  };

  return tuh_rhport_init(1, &rh_init);
}

void stm32_usb_host_task(void) {
  tuh_task_ext(0, false);
}

void stm32_usb_host_irq(void) {
  hcd_int_handler(1, true);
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
