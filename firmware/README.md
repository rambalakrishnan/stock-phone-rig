# hayday-rig firmware (ESP32-S3)

NimBLE HOGP single-touch peripheral (`TouchRig`) plus a concurrent BLE control
service implementing the shared `protocol/` framing. The target board is an
ESP32-S3 N16R8 devkit (16 MB flash, 8 MB octal PSRAM); console logs use UART0
GPIO43/44 at 115200 baud.

## Prebuilt image (no local cargo build)

CI publishes a merged `hayday-rig-firmware-esp32s3.bin` containing the
bootloader, partition table (`firmware/partitions.csv`), and application,
plus `hayday-rig-firmware-esp32s3.elf` for symbol-level debugging:

- GitHub Releases (`v*` tags and the rolling `main-latest` prerelease): look
  for the `.bin`, `.elf`, and `.bin.sha256` assets.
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

## Monitoring and debugging

The firmware logs through ESP-IDF `log` at 115200 baud. UART0 (GPIO43/44) is
the primary console, and the same log output is mirrored to the ESP32-S3
native USB Serial/JTAG controller (`CONFIG_ESP_CONSOLE_SECONDARY_USB_SERIAL_JTAG`).
So after flashing this image:

- Plugging the **native USB** port into the Linux host should create
  `/dev/ttyACM0` (USB Serial/JTAG CDC ACM).
- Plugging the **UART USB** port (if the devkit has a USB-UART bridge) should
  create `/dev/ttyUSB0` or another `/dev/ttyACM*`; both carry the same logs.

A dependency-free logger is included:

```bash
python3 firmware/monitor.py --list
python3 firmware/monitor.py                    # auto-detects a single port
python3 firmware/monitor.py --port /dev/ttyACM0 --log /tmp/firmware.log
```

`tio -b 115200 /dev/ttyACM0` or `picocom -b 115200 /dev/ttyACM0` also works if
installed. If the port is missing, check `lsusb`, `ls /dev/serial/by-id`, and
`dmesg | tail` after plugging the board in. If opening the port fails with
permission denied, add your user to the `dialout` group and log in again.

Useful log lines to watch:

- `HOGP touch firmware started (device name "TouchRig")`
- `NimBLE host synced`, `GATT service registered`, `BLE advertising started`
- `BLE connected` / `BLE link encrypted` / `BLE MTU updated`
- control request/ACK/event and touch notify errors (`warn!`/`error!`)

Deeper debugging: the published `.elf` can be used with OpenOCD/GDB over the
same native USB Serial/JTAG port (`esp_usb_jtag` OpenOCD target, e.g.
`openocd -f board/esp32s3-builtin.cfg` then `gdb-multiarch hayday-rig-firmware-esp32s3.elf`).
That requires `openocd-esp32`/`gdb-multiarch` on the host; serial logging is
the first-line monitor and works without them.

Note: enabling the USB Serial/JTAG secondary console uses the native USB pins
for now. If TinyUSB later takes over GPIO19/20 for a custom USB OTG device,
this setting must be revisited so the two do not fight over the port.

## CI export

`firmware/export-image.sh <firmware-elf> <output.bin>` downloads the pinned
`espflash` release, merges the image with `espflash save-image`, and needs no
attached board.
