"""Keep a Mac program's code signature out of its code.

Apple's codesign adds a load command to a program that has none. A linker that
leaves no room after the load commands gets that command written over the first
bytes of the program's code, and codesign still reports success: it seals the
damaged program. Signed Intel builds of Locker Desktop shipped that way through
0.2.21 and stopped as they opened.

Checks a program before signing for the room, and after signing for the damage.
"""
import struct
import sys

SEGMENT, SIGNATURE = 0x19, 0x1D
SIGNATURE_SIZE = 16
ZEROFILL = {0x1, 0xC, 0x12}


def layout(blob):
    """Where the load commands end, where the first section's bytes start, and
    whether a code signature command is among the commands."""
    if struct.unpack_from('<I', blob)[0] != 0xFEEDFACF:
        raise ValueError('not a 64-bit Mac program')
    count, size = struct.unpack_from('<II', blob, 16)
    offset, first, signed = 32, None, False
    for _ in range(count):
        cmd, length = struct.unpack_from('<II', blob, offset)
        if cmd == SEGMENT:
            for index in range(struct.unpack_from('<I', blob, offset + 64)[0]):
                section = offset + 72 + 80 * index
                extent, start = struct.unpack_from('<QI', blob, section + 40)
                kind = struct.unpack_from('<I', blob, section + 64)[0] & 0xFF
                if extent and start and kind not in ZEROFILL:
                    first = start if first is None else min(first, start)
        signed |= cmd == SIGNATURE
        offset += length
    if first is None:
        raise ValueError('a Mac program without code')
    return 32 + size, first, signed


def problem(blob, signed):
    """What is wrong with the program's header, or nothing."""
    end, first, has = layout(blob)
    if end > first:
        return f'its load commands end at {end:#x}, past the start of its code at {first:#x}'
    if signed and not has:
        return 'it has no code signature'
    if not has and first - end < SIGNATURE_SIZE:
        return f'it has {first - end} bytes for a code signature that needs {SIGNATURE_SIZE}'
    return None


if __name__ == '__main__':
    signed = sys.argv[1:2] == ['--signed']
    paths = sys.argv[2:] if signed else sys.argv[1:]
    if not paths:
        raise SystemExit('Usage: mac_header.py [--signed] PROGRAM...')
    for path in paths:
        with open(path, 'rb') as file:
            found = problem(file.read(), signed)
        if found:
            raise SystemExit(f'{path}: {found}')
        print(path, 'has its code signature clear of its code' if signed else 'has room for a code signature')
