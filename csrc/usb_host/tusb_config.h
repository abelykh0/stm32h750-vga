#ifndef TUSB_CONFIG_H_
#define TUSB_CONFIG_H_

#define CFG_TUSB_MCU OPT_MCU_STM32H7
#define CFG_TUSB_OS OPT_OS_NONE

#if defined(USB_DEVICE_TEST)
// Temporary electrical diagnostic: OTG_HS1 integrated Full-Speed PHY as a CDC device.
// PB14/PB15 remain the data pins; only the USB role and TinyUSB class change.
#define CFG_TUSB_RHPORT1_MODE (OPT_MODE_DEVICE | OPT_MODE_FULL_SPEED)
#define CFG_TUD_ENABLED 1
#define CFG_TUD_CDC 1
#define CFG_TUD_ENDPOINT0_SIZE 64
#define CFG_TUD_CDC_RX_BUFSIZE 128
#define CFG_TUD_CDC_TX_BUFSIZE 128
#define CFG_TUD_DWC2_SLAVE_ENABLE 1
#define CFG_TUD_DWC2_DMA_ENABLE 0
#define CFG_TUD_VBUS_DETECT_HW 0
#else
// Normal configuration: OTG_HS1 integrated Full-Speed PHY as a HID host.
#define CFG_TUSB_RHPORT1_MODE (OPT_MODE_HOST | OPT_MODE_FULL_SPEED)
#define CFG_TUH_HID 1
#define CFG_TUH_HID_SET_PROTOCOL_ON_ENUM 1
#define CFG_TUH_HID_EPIN_BUFSIZE 8
#define CFG_TUH_HID_EPOUT_BUFSIZE 8
#define CFG_TUH_DEVICE_MAX 1
#define CFG_TUH_ENUMERATION_BUFSIZE 256
#define CFG_TUH_HUB 0
#define CFG_TUH_DWC2_SLAVE_ENABLE 1
#define CFG_TUH_DWC2_DMA_ENABLE 0
#endif

#define CFG_TUSB_DEBUG 0
#define CFG_TUH_LOG_LEVEL 0

#endif
