# hayday-rig firmware (ESP32-S3)

NimBLE HOGP single-touch peripheral (`TouchRig`) plus a concurrent BLE control
service implementing the shared `protocol/` framing. The target board is an
ESP32-S3 N16R8 devkit (16 MB flash, 8 MB octal PSRAM); console logs use UART0
GPIO43/44 at 115200 baud.

## Prebuilt image (no local cargo build)

CI publishes a merged `hayday-rig-firmware-esp32s3.bin` containing the
bootloader, partition table (`firmware/partitions.csv`), and application):

- GitHub Releases (`v*` tags and the rolling `main-latest` prerelease): look
  for `hayday-rig-firmware-esp32s3.bin` and its `.sha256`.
- GitHub Actions artifacts from the Build workflow.

The image is meant to be written at flash offset `0x0`.

## Flashing

With `esptool` installed (erase first if the board has old bonds or layout):

```bash
python -m esptool --chip esp32s3 erase_flash
python -m esptool --chip esp32s3 write_flash 0x0 hayday-rig-firmware-esp32s3.bin
```

With `espflash`:

```bash
espflash write-bin --chip esp32s3 0x0 hayday-rig-firmware-esp32s3.bin
```

After reboot, pair the phone's Bluetooth settings with `TouchRig` (Just Works
bonding); the phone should add a single-touch HID digitizer. The Mac/host can
connect to the separate control GATT service concurrently. Keep Shadow mode
enabled until perception validation on the phone is complete.

## CI export

`firmware/export-image.sh <firmware-elf> <output.bin>` downloads the pinned
`espflash` release, merges the image with `espflash save-image`, and needs no
attached board.
