import struct
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import mac_header


def program(spare, signature):
    """A Mac program header with one section, and `spare` bytes after its load
    commands."""
    commands = [struct.pack('<II16sQQQQIIII', 0x19, 72 + 80, b'__TEXT', 0, 0, 0, 0, 7, 5, 1, 0)]
    if signature:
        commands.append(struct.pack('<IIII', 0x1D, 16, 0x4000, 64))
    size = sum(map(len, commands)) + 80
    start = 32 + size + spare
    section = struct.pack('<16s16sQQIIIIIIII', b'__text', b'__TEXT', 0x100000000 + start, 64, start,
                          4, 0, 0, 0x80000400, 0, 0, 0)
    head = struct.pack('<IiiIIIII', 0xFEEDFACF, 0x1000007, 3, 2, len(commands), size, 0, 0)
    return (head + commands[0] + section + b''.join(commands[1:])).ljust(start + 64, b'\x90')


class MacHeader(unittest.TestCase):
    def test_room_before_signing(self):
        self.assertIsNone(mac_header.problem(program(16, False), False))
        self.assertIsNone(mac_header.problem(program(0, True), False))
        self.assertIn('0 bytes', mac_header.problem(program(0, False), False))
        self.assertIn('15 bytes', mac_header.problem(program(15, False), False))

    def test_damage_after_signing(self):
        self.assertIsNone(mac_header.problem(program(0, True), True))
        self.assertIn('no code signature', mac_header.problem(program(64, False), True))
        # What codesign leaves when it had no room: the command count and size
        # grow, and the new command lies over the first section.
        blob = bytearray(program(0, False))
        count, size = struct.unpack_from('<II', blob, 16)
        struct.pack_into('<II', blob, 16, count + 1, size + 16)
        struct.pack_into('<IIII', blob, 32 + size, 0x1D, 16, 0x4000, 64)
        for signed in (False, True):
            self.assertIn('past the start of its code', mac_header.problem(bytes(blob), signed))

    def test_other_files(self):
        with self.assertRaises(ValueError):
            mac_header.layout(b'\x7fELF' + bytes(64))


if __name__ == '__main__':
    unittest.main()
