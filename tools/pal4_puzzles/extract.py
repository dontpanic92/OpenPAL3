"""Extract PAL4 board descriptors from a local unpacked retail executable."""

import argparse
import json
import struct
from pathlib import Path

import pefile
from unicorn import Uc, UcError, UC_ARCH_X86, UC_HOOK_CODE, UC_MODE_32
from unicorn.x86_const import UC_X86_REG_EAX, UC_X86_REG_ECX, UC_X86_REG_EIP, UC_X86_REG_ESP


INITIALIZERS = (
    0x5AC260, 0x5AC760, 0x5ACC60, 0x5AD160, 0x5AD700, 0x5ADBE0,
    0x5AE190, 0x5AE620, 0x5AEBD0, 0x5AF0C0, 0x5AF770, 0x5AFDC0,
    0x5B0490, 0x5B0B60, 0x5B1340, 0x5B1CC0, 0x5B2460, 0x5B2C50,
)
WORK = 0x200000
BOARD, GOAL, EMPTY, RETURN, STACK = range(WORK, WORK + 0x5000, 0x1000)


def extract(image, variant):
    uc = Uc(UC_ARCH_X86, UC_MODE_32)
    base = image.OPTIONAL_HEADER.ImageBase
    uc.mem_map(base, (image.OPTIONAL_HEADER.SizeOfImage + 0xFFF) & ~0xFFF)
    uc.mem_write(base, image.get_memory_mapped_image())
    uc.mem_map(0, 0x1000)  # FS:[0], the exception-handler chain.
    uc.mem_map(WORK, 0x10000)
    stubs = {}
    record = {"pieces": [], "cells": [], "goals": [], "flash": []}

    def read(addr):
        return struct.unpack("<I", uc.mem_read(addr, 4))[0]

    def write(addr, value):
        uc.mem_write(addr, struct.pack("<I", value))

    def this():
        return uc.reg_read(UC_X86_REG_ECX)

    def text(addr):
        return bytes(uc.mem_read(addr, 40)).split(b"\0", 1)[0].decode("ascii")

    def grid(w, h):
        record["size"] = [w, h]

    def cell(x, y, value):
        record["cells"].append([x, y, struct.unpack("<i", struct.pack("<I", value))[0]])

    def glyph(count, value):
        if count != 1:
            raise ValueError("expected one puzzle tile glyph")
        write(this() + 0x14, value)

    def piece(id, x, y, w, h, string):
        record["pieces"].append([id, x, y, w, h, read(string + 0x14)])

    def image_piece(id, x, y, name):
        record["pieces"].append([id, x, y, 1, 1, text(name)])

    def goal(_pos, count, src):
        if count != 1:
            raise ValueError("expected one jigsaw goal at a time")
        record["goals"].append([read(src + i * 4) for i in range(3)])

    def intro(id):
        record["intro_string"] = id
        return EMPTY

    for slot, count, fn in (
        (0x8421C4, 1, None), (0x842124, 2, None), (0x842284, 1, None),
        (0x842350, 0, None), (0x84224C, 0, None), (0x8421F4, 2, None),
        (0x842288, 2, glyph), (0x8421D0, 1, None),
        (0x8420C0, 2, lambda _, name: name), (0x842138, 0, this), (0x8420E8, 0, this),
    ):
        entry = RETURN + 16 + 16 * len(stubs)
        stubs[entry] = count, fn, False
        write(slot, entry)
    write(0x8421C8, EMPTY)
    write(EMPTY + 4, EMPTY + 8)
    for addr, count, fn, cdecl in (
        (0x5A98F0, 2, grid, False), (0x5A9A50, 3, cell, False),
        (0x5B38B0, 3, None, True), (0x5B3550, 2, None, False),
        (0x50C310, 0, None, False), (0x500690, 1, intro, False),
        (0x411CE0, 1, lambda _: EMPTY, True), (0x5AA570, 6, piece, False),
        (0x5AABE0, 4, image_piece, False), (0x402440, 1, lambda _: GOAL, True),
        (0x402C90, 1, None, True), (0x5B3580, 3, goal, False),
        (0x5ABA00, 4, lambda *args: record["flash"].append(args), False),
        (0x5ABA40, 4, lambda *args: record["flash"].append(args), False),
    ):
        stubs[addr] = count, fn, cdecl

    def intercept(_uc, addr, _size, _data):
        if addr not in stubs:
            return
        count, fn, cdecl = stubs[addr]
        sp = uc.reg_read(UC_X86_REG_ESP)
        if fn is not None:
            value = fn(*(read(sp + 4 + i * 4) for i in range(count)))
        else:
            value = 0
        uc.reg_write(UC_X86_REG_EAX, value or 0)
        uc.reg_write(UC_X86_REG_ESP, sp + 4 + (0 if cdecl else count * 4))
        uc.reg_write(UC_X86_REG_EIP, read(sp))

    uc.hook_add(UC_HOOK_CODE, intercept)
    write(BOARD + 0x3C, EMPTY)
    for i, addr in enumerate(INITIALIZERS):
        write(BOARD + 0x50 + i * 4, addr)
    write(STACK, RETURN)
    write(STACK + 4, variant)
    uc.reg_write(UC_X86_REG_ESP, STACK)
    uc.reg_write(UC_X86_REG_ECX, BOARD)
    uc.emu_start(0x5AA540, RETURN, count=6000)
    if uc.reg_read(UC_X86_REG_EIP) != RETURN or read(BOARD + 0x3C) != GOAL:
        raise ValueError(f"initializer {variant} did not install a strategy")
    record["focus"] = read(BOARD + 0x44)
    record["limit"] = read(BOARD + 0x48)
    record["move_limited"] = bool(read(BOARD + 0x4C) & 0xFF)
    record["tile_offset"] = struct.unpack("<2f", uc.mem_read(BOARD + 0x28, 8))
    record["tile_size"] = struct.unpack("<2f", uc.mem_read(BOARD + 0x30, 8))
    if read(GOAL) != (0x84A3F4 if variant < 6 else 0x84A400):
        raise ValueError(f"unexpected goal strategy for initializer {variant}")
    if variant < 6:
        record["goals"] = [read(GOAL + i * 4) for i in range(1, 6)]
    return record


def read_catalog(path):
    with pefile.PE(str(path), fast_load=True) as image:
        base = image.OPTIONAL_HEADER.ImageBase
        # Confirm the dispatcher's native table bindings before interpreting arguments.
        table = image.get_data(0x5AA49D - base, 0x90)
        cursor = 0
        for index, addr in enumerate(INITIALIZERS):
            offset = 0x50 + index * 4
            if index == 0:
                op = b"\xc7\x02"
            elif offset < 0x80:
                op = b"\xc7\x46" + bytes([offset])
            else:
                op = b"\xc7\x86" + struct.pack("<I", offset)
            instruction = op + struct.pack("<I", addr)
            if not table.startswith(instruction, cursor):
                raise ValueError("unsupported unpacked PAL4 executable (initializer table mismatch)")
            cursor += len(instruction)
        return [extract(image, index) for index in range(len(INITIALIZERS))]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("executable", type=Path)
    parser.add_argument("--compare", type=Path, help="verify an optional second retail build")
    parser.add_argument("--output", required=True, type=Path, help="new pal4-puzzles.json file")
    args = parser.parse_args()
    try:
        boards = read_catalog(args.executable)
        if args.compare and boards != read_catalog(args.compare):
            raise ValueError("board descriptors differ between the supplied executables")
        with args.output.open("x", encoding="utf-8") as output:
            json.dump(boards, output, indent=2)
            output.write("\n")
    except (OSError, pefile.PEFormatError, UcError, ValueError) as error:
        parser.exit(1, f"PAL4 board import: {error}\n")


if __name__ == "__main__":
    main()
