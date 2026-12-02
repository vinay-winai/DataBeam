"""Tests for AppImage ELF64 .upd_info update-information embedding."""
from pathlib import Path
import struct
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from bundle_appimage_runtime import embed_update_information


def make_synthetic_elf64(sections: list[tuple[bytes, bytes]]) -> bytes:
    """Build a minimal little-endian ELF64 with section headers and a shstrtab."""
    strtab = bytearray(b'\x00')
    name_offsets = []
    for name, _ in sections:
        name_offsets.append(len(strtab))
        strtab.extend(name + b'\x00')
    strtab_idx = len(sections)
    shstr_name_off = len(strtab)
    strtab.extend(b'.shstrtab\x00')

    body = bytearray(b'\x00' * 64)
    sec_meta = []
    for (_, data), noff in zip(sections, name_offsets):
        off = len(body)
        body.extend(data)
        sec_meta.append((noff, off, len(data)))

    shstr_off = len(body)
    body.extend(strtab)
    sec_meta.append((shstr_name_off, shstr_off, len(strtab)))

    shoff = len(body)
    shentsize = 64
    shnum = len(sec_meta) + 1
    # Null section 0 + data sections + .shstrtab
    body.extend(b'\x00' * shentsize)
    for noff, off, size in sec_meta:
        hdr = bytearray(shentsize)
        struct.pack_into('<IIQQQQ', hdr, 0, noff, 1, 0, 0, off, size)
        body.extend(hdr)

    # ELF64 header
    struct.pack_into('<4sBBBB', body, 0, b'\x7fELF', 2, 1, 1, 0)
    struct.pack_into('<H', body, 18, 62)
    struct.pack_into('<Q', body, 40, shoff)
    struct.pack_into('<HHH', body, 58, shentsize, shnum, strtab_idx + 1)
    return bytes(body)


class UpdateInfoTests(unittest.TestCase):
    def test_embeds_and_nul_pads_gh_releases_zsync(self):
        runtime = make_synthetic_elf64([
            (b'.text', b'\x90' * 16),
            (b'.upd_info', b'\xaa' * 1024),
        ])
        info = 'gh-releases-zsync|vinay-winai|DataBeam|latest|DataBeam-x86_64.AppImage.zsync'
        patched = embed_update_information(runtime, info)
        self.assertEqual(len(patched), len(runtime))
        # .upd_info starts at 64 + 16 = 80
        field = patched[80 : 80 + 1024]
        self.assertTrue(field.startswith(info.encode('utf-8') + b'\x00'))
        self.assertEqual(field.rstrip(b'\x00'), info.encode('utf-8'))

    def test_rejects_oversized_or_unsupported_update_info(self):
        runtime = make_synthetic_elf64([(b'.upd_info', b'\x00' * 32)])
        with self.assertRaises(ValueError):
            embed_update_information(runtime, 'http://example.com/bad')
        with self.assertRaises(RuntimeError):
            embed_update_information(runtime, 'gh-releases-zsync|' + 'x' * 32)


if __name__ == '__main__':
    unittest.main()
