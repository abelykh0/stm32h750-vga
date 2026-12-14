# DVK-3 emulator

Embedded SIMH PDP-11 emulator for the DVK-3 platform, with a text terminal and SD-card disk images.

## Supported

- PDP-11 CPU with 56 KB guest RAM and MC1201.02 monitor ROM loading.
- KMD floppy images: four configurable MY0–MY3 drives; 80 tracks, 2 sides, 10 sectors per track, 512 bytes per sector.
- DW hard disk: optional FAT image, 4 heads, 16 sectors per track, 512-byte sectors; image size determines the cylinder count.
- Boot from a configured KMD drive or DW.
- PS/2 keyboard input, including cursor keys, STOP, RUS/LAT switching, and host settings access.
- 80×24 green-phosphor terminal with VT52 and native DVK/15IE escape handling.
- Editable `dvk3.ini` configuration for disk image names, boot device, terminal baud rate (50–19200), and guest CPU pacing (100,000–8,000,000 Hz).

## Disk images and configuration

Place disk images and optional `dvk3.ini` in the SD card's FAT root. Defaults are used when the configuration file is absent. Set a disk image's FAT READ_ONLY attribute to attach it read-only.

Press **F2** to edit `dvk3.ini`; **F10** saves and restarts the guest, while **Esc** discards edits and returns.

The default configuration uses `MY80_System.DSK` as MY0, `MIX_SC_KCGD_MY.DSK` as MY1, and `rt11-dw.dsk` as DW. MY2 and MY3 default to `MY2.DSK` and `MY3.DSK`.
