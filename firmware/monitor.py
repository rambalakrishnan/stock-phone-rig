#!/usr/bin/env python3
"""Read ESP32-S3 firmware logs from a USB serial port using only stdlib.

Examples:
  python3 firmware/monitor.py --list
  python3 firmware/monitor.py
  python3 firmware/monitor.py --port /dev/ttyACM0 --log /tmp/firmware.log
"""

import argparse
import glob
import os
import select
import sys
import termios
import time


def candidate_ports():
    ports = []
    for pattern in ("/dev/ttyACM*", "/dev/ttyUSB*"):
        ports.extend(glob.glob(pattern))
    return sorted(ports)


def configure_raw(fd, baud):
    baud_const = getattr(termios, f"B{baud}", None)
    if baud_const is None:
        raise SystemExit(f"unsupported baud rate: {baud}")
    attrs = termios.tcgetattr(fd)
    attrs[0] = 0  # iflag
    attrs[1] = 0  # oflag
    attrs[2] = termios.CS8 | termios.CREAD | termios.CLOCAL  # cflag
    attrs[3] = 0  # lflag
    attrs[4] = baud_const  # ispeed
    attrs[5] = baud_const  # ospeed
    attrs[6][termios.VMIN] = 0
    attrs[6][termios.VTIME] = 0
    termios.tcsetattr(fd, termios.TCSANOW, attrs)


def main():
    parser = argparse.ArgumentParser(description="Monitor ESP32-S3 firmware serial logs")
    parser.add_argument("--port", help="serial device (default: auto-detect ttyACM/ttyUSB)")
    parser.add_argument("--baud", type=int, default=115200)
    parser.add_argument("--log", help="also append raw log bytes to this file")
    parser.add_argument("--duration", type=float, help="stop after N seconds")
    parser.add_argument("--raw", action="store_true", help="do not prepend timestamps")
    parser.add_argument("--list", action="store_true", help="list candidate serial devices and exit")
    args = parser.parse_args()

    ports = candidate_ports()
    if args.list:
        if ports:
            print("\n".join(ports))
        else:
            print("no /dev/ttyACM* or /dev/ttyUSB* devices found")
        return 0

    port = args.port
    if not port:
        if len(ports) == 1:
            port = ports[0]
        elif not ports:
            print("No serial device found. Plug the ESP32-S3 into the native USB or UART USB port and retry.", file=sys.stderr)
            print("Check `lsusb`, `ls /dev/serial/by-id`, and `dmesg | tail` after plugging it in.", file=sys.stderr)
            return 1
        else:
            print(f"Multiple serial devices found: {', '.join(ports)}; pass --port", file=sys.stderr)
            return 2

    try:
        fd = os.open(port, os.O_RDWR | os.O_NOCTTY | os.O_NONBLOCK)
    except OSError as err:
        print(f"cannot open {port}: {err}", file=sys.stderr)
        if err.errno in (13,):
            print("Permission denied: add your user to the dialout group, then log out/in.", file=sys.stderr)
        return 1

    configure_raw(fd, args.baud)
    log_file = open(args.log, "ab") if args.log else None
    print(f"monitoring {port} at {args.baud} baud (Ctrl-C to stop)", file=sys.stderr)

    started = time.monotonic()
    pending = bytearray()
    try:
        while True:
            if args.duration is not None and time.monotonic() - started >= args.duration:
                break
            ready, _, _ = select.select([fd], [], [], 0.2)
            if not ready:
                continue
            try:
                chunk = os.read(fd, 4096)
            except BlockingIOError:
                continue
            if not chunk:
                continue
            if log_file:
                log_file.write(chunk)
                log_file.flush()
            pending.extend(chunk)
            while True:
                cut = pending.find(b"\n")
                if cut < 0:
                    break
                line = bytes(pending[:cut]).rstrip(b"\r")
                del pending[: cut + 1]
                text = line.decode("utf-8", "replace")
                if args.raw:
                    print(text, flush=True)
                else:
                    stamp = time.strftime("%H:%M:%S", time.localtime())
                    ms = int((time.time() % 1) * 1000)
                    print(f"[{stamp}.{ms:03d}] {text}", flush=True)
        if pending:
            print(pending.decode("utf-8", "replace"), end="", flush=True)
    except KeyboardInterrupt:
        print("\nstopped", file=sys.stderr)
    finally:
        if log_file:
            log_file.close()
        os.close(fd)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
