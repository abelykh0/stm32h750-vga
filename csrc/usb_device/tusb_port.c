#include <stdbool.h>
#include <stdint.h>

#include "tusb.h"
#include "device/dcd.h"
#include "device/usbd.h"

uint32_t SystemCoreClock = 480000000UL;

enum {
  ITF_NUM_CDC = 0,
  ITF_NUM_CDC_DATA = 1,
  ITF_NUM_TOTAL = 2,
  EPNUM_CDC_NOTIF = 0x81,
  EPNUM_CDC_OUT = 0x02,
  EPNUM_CDC_IN = 0x82
};

static const tusb_desc_device_t device_descriptor = {
  .bLength = sizeof(tusb_desc_device_t),
  .bDescriptorType = TUSB_DESC_DEVICE,
  .bcdUSB = 0x0200,
  .bDeviceClass = TUSB_CLASS_MISC,
  .bDeviceSubClass = MISC_SUBCLASS_COMMON,
  .bDeviceProtocol = MISC_PROTOCOL_IAD,
  .bMaxPacketSize0 = CFG_TUD_ENDPOINT0_SIZE,
  .idVendor = 0x1209,
  .idProduct = 0x4071,
  .bcdDevice = 0x0100,
  .iManufacturer = 1,
  .iProduct = 2,
  .iSerialNumber = 3,
  .bNumConfigurations = 1
};

static const uint8_t configuration_descriptor[] = {
  TUD_CONFIG_DESCRIPTOR(
    1,
    ITF_NUM_TOTAL,
    0,
    TUD_CONFIG_DESC_LEN + TUD_CDC_DESC_LEN,
    TUSB_DESC_CONFIG_ATT_SELF_POWERED,
    100
  ),
  TUD_CDC_DESCRIPTOR(
    ITF_NUM_CDC,
    4,
    EPNUM_CDC_NOTIF,
    8,
    EPNUM_CDC_OUT,
    EPNUM_CDC_IN,
    64
  )
};

uint8_t const * tud_descriptor_device_cb(void) {
  return (uint8_t const *) &device_descriptor;
}

uint8_t const * tud_descriptor_configuration_cb(uint8_t index) {
  (void) index;
  return configuration_descriptor;
}

uint16_t const * tud_descriptor_string_cb(uint8_t index, uint16_t langid) {
  (void) langid;
  static uint16_t descriptor[32];
  static const char * const strings[] = {
    (const char *) 0,
    "STM32",
    "STM32H750 CDC diagnostic",
    "0001",
    "CDC interface"
  };

  if (index == 0) {
    descriptor[0] = (uint16_t)((TUSB_DESC_STRING << 8) | 4);
    descriptor[1] = 0x0409;
    return descriptor;
  }

  if (index >= sizeof(strings) / sizeof(strings[0]) || strings[index] == NULL) {
    return NULL;
  }

  const char *str = strings[index];
  uint8_t length = 0;
  while (str[length] != '\0' && length < 31) {
    descriptor[length + 1] = (uint8_t) str[length];
    length++;
  }
  descriptor[0] = (uint16_t)((TUSB_DESC_STRING << 8) | (2 * length + 2));
  return descriptor;
}

bool stm32_usb_device_init(void) {
  const tusb_rhport_init_t rh_init = {
    .role = TUSB_ROLE_DEVICE,
    .speed = TUSB_SPEED_FULL
  };
  return tud_rhport_init(1, &rh_init);
}

void stm32_usb_device_task(void) {
  tud_task_ext(0, false);

  if (tud_cdc_available()) {
    uint8_t buffer[64];
    uint32_t count = tud_cdc_read(buffer, sizeof(buffer));
    if (count != 0) {
      (void) tud_cdc_write(buffer, count);
      (void) tud_cdc_write_flush();
    }
  }
}

void stm32_usb_device_irq(void) {
  dcd_int_handler(1);
}
