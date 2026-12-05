#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Build an image bank for the vendor bootloader of Saturn SFU boards.

The bank starts with the image tag described in docs/flash-format.md of the
saturn-sfu repository, followed by the device tree and a legacy uImage:

    0x0000  tag, 0x28c bytes
    0x1000  device tree
    0x4000  kernel uImage (at least; further if the device tree is larger)

The CRC is computed; the signature field is left blank (all 0xff). The vendor
bootloader only boots such a bank when its signature check is disabled.

usage: saturn-bank.py --dtb DTB --kernel UIMAGE --name NAME [--user USER]
                      [--date DATE] --out OUT
"""
import argparse
import os
import struct
import sys
import time
import zlib

MAGIC = 0x8D7C90BC
VERSION = 0xFFFF0001
HEADER_LEN = 0x28C
SIG_OFFSET = 0x8C
SIG_LEN = 0x200
TEXT_LEN = 32
DTB_OFFSET = 0x1000
KERNEL_MIN_OFFSET = 0x4000
ALIGN = 0x1000


def align(value, to=ALIGN):
    return (value + to - 1) // to * to


def text(value):
    raw = value.encode("ascii")
    if len(raw) > TEXT_LEN - 1:
        sys.exit("saturn-bank: text field too long: %r" % value)
    return raw + b"\0" + b"\xff" * (TEXT_LEN - 1 - len(raw))


def crc32_uninverted(data):
    # Register preset to all ones, no final inversion.
    return zlib.crc32(data) ^ 0xFFFFFFFF


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--dtb", required=True)
    parser.add_argument("--kernel", required=True)
    parser.add_argument("--name", required=True)
    parser.add_argument("--user", default="openwrt")
    parser.add_argument("--date")
    parser.add_argument("--out", required=True)
    args = parser.parse_args()

    dtb = open(args.dtb, "rb").read()
    kernel = open(args.kernel, "rb").read()
    if dtb[:4] != b"\xd0\x0d\xfe\xed":
        sys.exit("saturn-bank: %s is not a device tree blob" % args.dtb)
    if kernel[:4] != b"\x27\x05\x19\x56":
        sys.exit("saturn-bank: %s is not a legacy uImage" % args.kernel)

    date = args.date
    if date is None:
        epoch = int(os.environ.get("SOURCE_DATE_EPOCH", time.time()))
        date = time.strftime("%d/%m/%Y %H:%M", time.gmtime(epoch))

    kernel_offset = max(KERNEL_MIN_OFFSET, align(DTB_OFFSET + len(dtb)))
    rootfs_offset = align(kernel_offset + len(kernel))
    total = rootfs_offset + ALIGN

    bank = bytearray(b"\xff" * total)
    bank[DTB_OFFSET:DTB_OFFSET + len(dtb)] = dtb
    bank[kernel_offset:kernel_offset + len(kernel)] = kernel

    header = struct.pack(
        ">IIIIIIIIIII", 0, MAGIC, VERSION, total, 0,
        DTB_OFFSET, len(dtb), kernel_offset, len(kernel), rootfs_offset, 0)
    header += text(args.name) + text(args.user) + text(date)
    assert len(header) == SIG_OFFSET
    header += b"\xff" * SIG_LEN
    assert len(header) == HEADER_LEN
    bank[:HEADER_LEN] = header
    bank[:4] = struct.pack(">I", crc32_uninverted(bytes(bank[4:])))

    with open(args.out, "wb") as f:
        f.write(bank)


if __name__ == "__main__":
    main()
