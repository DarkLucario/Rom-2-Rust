"""No ROM, disc, save or archive may be among the files that Git gets. Their content tells, so another name does not help."""
import subprocess
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
ENDINGS = set(".gba .agb .mb .gb .gbc .nds .srl .dsi .3ds .cci .cxi .cia .3dsx .iso .cso .chd .pbp .gcm .rvz .wbfs .nsp .xci .nro .nes .smc .sfc .gen .smd .n64 .z64 .v64 .rom .sav .zip .7z .rar .elf .zso .ps2 .nvm .mec .rom0 .rom1 .rom2 .erom".split())
LOGO = bytes.fromhex("24ffae51699aa2213d84820a84e409ad")  # how the picture at the start of every GBA and DS cartridge begins
LOGO_GB = bytes.fromhex("ceed6666cc0d000b03730083000c000d")


def what(data: bytes) -> str:
    """The kind of game file, or nothing."""
    marks = ((4, LOGO, "GBA"), (0xC0, LOGO, "DS"), (0x104, LOGO_GB, "Game Boy"), (0x100, b"NCSD", "3DS"), (0x100, b"NCCH", "3DS"), (0, b"3DSX", "3DS"), (0, b"NES\x1a", "NES"),
             (0x100, b"SEGA", "Genesis"), (0, b"\x80\x37\x12\x40", "N64"), (0, b"\x37\x80\x40\x12", "N64"), (0x8001, b"CD001", "disc"), (0, b"CISO", "disc"), (0, b"MComprHD", "disc"),
             (0, b"\0PBP", "PSP"), (0x1C, b"\xc2\x33\x9f\x3d", "GameCube"), (0x18, b"\x5d\x1c\x9e\xa3", "Wii"), (0, b"PK\3\4", "zip"), (0, b"7z\xbc\xaf", "7z"), (0, b"Rar!", "rar"), (0, b"\x1f\x8b", "gzip"))
    if b"RESET\0\0\0\0\0" in data and b"ROMDIR\0\0\0\0" in data and not data.startswith(b"MZ"):
        return "PlayStation 2 BIOS"
    if len(data) >= 0x840000 and data.startswith(b"Sony PS2 Memory Card Format"):
        return "memory card"
    return next((name for at, mark, name in marks if data[at:at + len(mark)] == mark), "") or ("GBA" if LOGO in data and not data.startswith(b"MZ") else "")


class NoRoms(unittest.TestCase):
    def test_none_goes_to_git(self):
        done = subprocess.run(["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"], cwd=ROOT, capture_output=True)
        if done.returncode:
            self.skipTest("not a Git repository")
        found = []
        for name in filter(None, done.stdout.decode("utf-8").split("\0")):
            path = ROOT / name
            if path.is_file() and (path.suffix.lower() in ENDINGS or what(path.read_bytes())):
                found.append(name)
        self.assertEqual(found, [])

    def test_it_knows_them(self):
        self.assertEqual([what(bytes(4) + LOGO), what(bytes(0xC0) + LOGO), what(bytes(0x104) + LOGO_GB), what(bytes(0x100) + b"NCSD"), what(b"a text"), what(bytes(64) + b"RESET".ljust(16, b"\0") + b"ROMDIR".ljust(16, b"\0"))],
                         ["GBA", "DS", "Game Boy", "3DS", "", "PlayStation 2 BIOS"])


if __name__ == "__main__":
    unittest.main()
