#include <stdbool.h>
#include <stdint.h>

#include "tusb.h"
#include "device/dcd.h"
#include "device/usbd.h"

#if defined(USB_HS_DEVICE_TEST)
#define USB_DEVICE_RHPORT 1
#else
#define USB_DEVICE_RHPORT 0
#endif

uint32_t SystemCoreClock = 480000000UL;

// Temporary bring-up counters: IRQ, bus reset, SETUP packet, transfer complete.
static volatile uint32_t diag_irq_count;
static volatile uint32_t diag_reset_count;
static volatile uint32_t diag_setup_count;
static volatile uint32_t diag_xfer_count;
static volatile bool diag_mounted;
static volatile uint32_t diag_rx_count;
static volatile uint32_t diag_rx_last_status;
static volatile uint32_t diag_core_raw_status;
static volatile uint32_t diag_core_mask;
static volatile uint32_t diag_core_dsts;
static volatile uint32_t diag_irq_last_raw, diag_irq_last_pending, diag_rx_peek;
static volatile uint32_t diag_dcd_irq_count, diag_rxflvl_irq_count;
static volatile uint32_t diag_usbrst_irq_count, diag_enumdne_irq_count;
static volatile uint32_t diag_iepint_irq_count, diag_oepint_irq_count;
static volatile uint32_t diag_rxfsiz, diag_gusbcfg;
static volatile uint32_t diag_gotgctl, diag_dctl, diag_gahbcfg;
static volatile uint32_t diag_doepctl0, diag_doeptsiz0, diag_diepctl0, diag_gccfg;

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
  // This board's VBUS is externally supplied; do not require the DWC2 VBUS
  // sensing input for this data-path diagnostic.
  const tud_configure_param_t cfg = {
    .dwc2 = {
      .bm_double_buffered = 0,
      .vbus_sensing = false
    }
  };
  if (!tud_configure(USB_DEVICE_RHPORT, TUD_CFGID_DWC2, &cfg)) {
    return false;
  }

  const tusb_rhport_init_t rh_init = {
    .role = TUSB_ROLE_DEVICE,
    .speed = TUSB_SPEED_FULL
  };
  return tud_rhport_init(USB_DEVICE_RHPORT, &rh_init);
}

void stm32_usb_device_task(void) {
  tud_task_ext(USB_DEVICE_RHPORT, false);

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
  diag_irq_count++;
  dcd_int_handler(USB_DEVICE_RHPORT);
}


// Called from TinyUSB's DWC2 RX-FIFO handler for every popped RX status word.
void stm32_usb_device_rx_diag(uint32_t status) {
  diag_rx_count++;
  diag_rx_last_status = status;
}

void stm32_usb_device_irq_diag(uint32_t raw_status, uint32_t pending_status, uint32_t rx_status) {
  diag_irq_last_raw = raw_status;
  diag_irq_last_pending = pending_status;
  diag_rx_peek = rx_status;
  diag_dcd_irq_count++;
  if (pending_status & (1u << 4)) diag_rxflvl_irq_count++;
  if (pending_status & (1u << 12)) diag_usbrst_irq_count++;
  if (pending_status & (1u << 13)) diag_enumdne_irq_count++;
  if (pending_status & (1u << 18)) diag_iepint_irq_count++;
  if (pending_status & (1u << 19)) diag_oepint_irq_count++;
}

void stm32_usb_device_irq_status(uint32_t *last_raw, uint32_t *last_pending,
    uint32_t *irq_count, uint32_t *rxflvl_count, uint32_t *reset_count,
    uint32_t *enum_count, uint32_t *iep_count, uint32_t *oep_count) {
  *last_raw = diag_irq_last_raw;
  *last_pending = diag_irq_last_pending;
  *irq_count = diag_dcd_irq_count;
  *rxflvl_count = diag_rxflvl_irq_count;
  *reset_count = diag_usbrst_irq_count;
  *enum_count = diag_enumdne_irq_count;
  *iep_count = diag_iepint_irq_count;
  *oep_count = diag_oepint_irq_count;
}

void stm32_usb_device_rx_status(uint32_t *count, uint32_t *last_status, uint32_t *peek_status) {
  *count = diag_rx_count;
  *last_status = diag_rx_last_status;
  *peek_status = diag_rx_peek;
}

void stm32_usb_device_core_diag(uint32_t raw_status, uint32_t mask, uint32_t dsts,
    uint32_t rxfsiz, uint32_t gusbcfg, uint32_t gotgctl,
    uint32_t dctl, uint32_t gahbcfg, uint32_t doepctl0,
    uint32_t doeptsiz0, uint32_t diepctl0, uint32_t gccfg) {
  diag_core_raw_status |= raw_status;
  diag_core_mask = mask;
  diag_core_dsts = dsts;
  diag_rxfsiz = rxfsiz;
  diag_gusbcfg = gusbcfg;
  diag_gotgctl = gotgctl;
  diag_dctl = dctl;
  diag_gahbcfg = gahbcfg;
  diag_doepctl0 = doepctl0;
  diag_doeptsiz0 = doeptsiz0;
  diag_diepctl0 = diepctl0;
  diag_gccfg = gccfg;
}

void stm32_usb_device_core_status(uint32_t *raw_status, uint32_t *mask, uint32_t *dsts,
    uint32_t *rxfsiz, uint32_t *gusbcfg, uint32_t *gotgctl,
    uint32_t *dctl, uint32_t *gahbcfg, uint32_t *doepctl0,
    uint32_t *doeptsiz0, uint32_t *diepctl0, uint32_t *gccfg) {
  *raw_status = diag_core_raw_status;
  *mask = diag_core_mask;
  *dsts = diag_core_dsts;
  *rxfsiz = diag_rxfsiz;
  *gusbcfg = diag_gusbcfg;
  *gotgctl = diag_gotgctl;
  *dctl = diag_dctl;
  *gahbcfg = diag_gahbcfg;
  *doepctl0 = diag_doepctl0;
  *doeptsiz0 = diag_doeptsiz0;
  *diepctl0 = diag_diepctl0;
  *gccfg = diag_gccfg;
}

// TinyUSB calls this when DCD events are queued from interrupt context.
void tud_event_hook_cb(uint8_t rhport, uint32_t eventid, bool in_isr) {
  (void) rhport;
  (void) in_isr;
  switch (eventid) {
    case DCD_EVENT_BUS_RESET:      diag_reset_count++; break;
    case DCD_EVENT_SETUP_RECEIVED: diag_setup_count++; break;
    case DCD_EVENT_XFER_COMPLETE:  diag_xfer_count++; break;
    default: break;
  }
}

void tud_mount_cb(void) {
  diag_mounted = true;
}

void tud_umount_cb(void) {
  diag_mounted = false;
}

// Packed diagnostic counters: IRQ[7:0], reset[15:8], setup[23:16],
// transfer[30:24], mounted[31].
uint32_t stm32_usb_device_status(void) {
  return (diag_irq_count & 0xffu)
       | ((diag_reset_count & 0xffu) << 8)
       | ((diag_setup_count & 0xffu) << 16)
       | ((diag_xfer_count & 0x7fu) << 24)
       | (diag_mounted ? 0x80000000u : 0u);
}
