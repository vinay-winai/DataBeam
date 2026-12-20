"""Include the dynamically loaded XWayland libraries in a cargo-bundle AppImage."""
import argparse
import os
from pathlib import Path
import platform
import shutil
import struct
import subprocess
import tempfile

LIBRARIES = {
    'libxkbcommon-x11.so.0': 'libxkbcommon-x11-0',
    'libxkbcommon.so.0': 'libxkbcommon0',
    'libxcb-xkb.so.1': 'libxcb-xkb1',
}


def embed_update_information(runtime: bytes, update_info: str) -> bytes:
    """Write an AppImage update information string into the ELF64 .upd_info section."""
    if not update_info or not update_info.startswith(('gh-releases-zsync|', 'zsync|')):
        raise ValueError(f'Unsupported AppImage update information string: {update_info!r}')
    if len(runtime) < 64 or runtime[:4] != b'\x7fELF' or runtime[4] != 2 or runtime[5] != 1:
        raise RuntimeError('Expected little-endian ELF64 AppImage runtime')
    e_shoff = struct.unpack_from('<Q', runtime, 40)[0]
    e_shentsize, e_shnum, e_shstrndx = struct.unpack_from('<HHH', runtime, 58)
    if e_shoff == 0 or e_shnum == 0 or e_shstrndx >= e_shnum:
        raise RuntimeError('AppImage runtime is missing valid ELF section headers')
    if e_shoff + e_shnum * e_shentsize > len(runtime):
        raise RuntimeError('AppImage runtime section headers extend past runtime boundary')

    shstr_base = e_shoff + e_shstrndx * e_shentsize
    shstr_off, shstr_size = struct.unpack_from('<QQ', runtime, shstr_base + 24)
    if shstr_off + shstr_size > len(runtime):
        raise RuntimeError('Invalid ELF section string table')
    strtab = runtime[shstr_off : shstr_off + shstr_size]

    upd_section = None
    for index in range(e_shnum):
        entry_base = e_shoff + index * e_shentsize
        sh_name, _type, _flags, _addr, sh_offset, sh_size = struct.unpack_from(
            '<IIQQQQ', runtime, entry_base
        )
        if sh_name >= len(strtab):
            continue
        name = strtab[sh_name:].split(b'\x00', 1)[0].decode('ascii', 'replace')
        if name == '.upd_info':
            upd_section = (sh_offset, sh_size)
            break

    if upd_section is None:
        raise RuntimeError('AppImage runtime does not contain a .upd_info section')
    sh_offset, sh_size = upd_section
    if sh_offset + sh_size > len(runtime):
        raise RuntimeError('.upd_info section extends past runtime boundary')

    encoded = update_info.encode('utf-8')
    if len(encoded) >= sh_size:
        raise RuntimeError(
            f'Update information ({len(encoded)} bytes) exceeds .upd_info section ({sh_size} bytes)'
        )

    patched = bytearray(runtime)
    patched[sh_offset : sh_offset + sh_size] = encoded + b'\x00' * (sh_size - len(encoded))
    return bytes(patched)


def bundle(image: Path, update_info: str | None = None):
    if platform.system() != 'Linux':
        raise RuntimeError('AppImage runtime packaging requires native Linux')
    image = image.resolve(strict=True)
    appdir = image.with_suffix('') / 'AppDir'
    executable = appdir / 'usr/bin/databeam'
    if not executable.is_file():
        raise RuntimeError(f'Expected cargo-bundle staging directory: {appdir}')
    with image.open('rb') as header_file:
        header = header_file.read(20)
    machine = struct.unpack('<H', header[18:20])[0]
    if header[:4] != b'\x7fELF' or machine not in (62, 183):
        raise RuntimeError('Expected x64 or ARM64 ELF AppImage')
    offset = int(subprocess.check_output([str(image), '--appimage-offset'], text=True).strip())
    with image.open('rb') as original:
        runtime = original.read(offset)
        if offset < 65536 or len(runtime) != offset or original.read(4) != b'hsqs':
            raise RuntimeError('Invalid AppImage runtime/SquashFS boundary')

    cache = subprocess.check_output(['ldconfig', '-p'], text=True)
    library_dir = appdir / 'usr/lib'
    library_dir.mkdir(parents=True, exist_ok=True)
    for soname, package in LIBRARIES.items():
        matches = [Path(line.split('=>', 1)[1].strip()) for line in cache.splitlines()
                   if '=>' in line and line.split()[0] == soname]
        def _matches_machine(path: Path) -> bool:
            with path.open('rb') as f:
                return struct.unpack('<H', f.read(20)[18:20])[0] == machine
        source = next((path for path in matches if _matches_machine(path)), None)
        if source is None:
            raise RuntimeError(f'Missing native {soname}; install {package} before packaging')
        shutil.copy2(source, library_dir / soname)
        copyright_file = Path('/usr/share/doc') / package / 'copyright'
        license_dir = appdir / 'usr/share/licenses/databeam'
        license_dir.mkdir(parents=True, exist_ok=True)
        shutil.copy2(copyright_file, license_dir / f'{package}-copyright')

    # Probe the same library search path the AppRun wrapper exports. The map
    # check prevents a build machine's installed library from hiding a gap.
    probe = """import ctypes, pathlib, sys
ctypes.CDLL('libxkbcommon-x11.so.0')
maps = pathlib.Path('/proc/self/maps').read_text()
for soname in sys.argv[2:]:
    assert str(pathlib.Path(sys.argv[1], soname).resolve()) in maps, soname
"""
    environment = os.environ.copy()
    environment['LD_LIBRARY_PATH'] = str(library_dir)
    subprocess.run(['python3', '-c', probe, str(library_dir), *LIBRARIES],
                   env=environment, check=True)
    apprun = appdir / 'AppRun'
    if apprun.is_symlink():
        apprun.unlink()
    apprun.write_text('''#!/bin/sh
set -eu
appdir="${APPDIR:-$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)}"
export LD_LIBRARY_PATH="$appdir/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
exec "$appdir/usr/bin/databeam" "$@"
''', encoding='utf-8')
    apprun.chmod(0o755)
    subprocess.run(['sh', '-n', str(apprun)], check=True)

    # Keep the verified runtime from cargo-bundle; rebuild only its filesystem.
    with tempfile.TemporaryDirectory(prefix='appimage-runtime-', dir=image.parent) as temporary:
        temporary = Path(temporary)
        filesystem = temporary / 'payload.squashfs'
        subprocess.run(['mksquashfs', str(appdir), str(filesystem), '-noappend',
                        '-comp', 'gzip', '-all-root', '-no-xattrs', '-no-progress',
                        '-processors', '2'], check=True)
        listing = subprocess.check_output(['unsquashfs', '-ll', str(filesystem)], text=True)
        for soname in LIBRARIES:
            if f'/usr/lib/{soname}' not in listing:
                raise RuntimeError(f'Packaged filesystem is missing {soname}')
        if update_info:
            runtime = embed_update_information(runtime, update_info)
        result = temporary / 'DataBeam.AppImage'
        with result.open('wb') as output, filesystem.open('rb') as payload:
            output.write(runtime)
            shutil.copyfileobj(payload, output)
        result.chmod(0o755)
        if int(subprocess.check_output([str(result), '--appimage-offset'], text=True)) != offset:
            raise RuntimeError('AppImage runtime changed during repackaging')
        if update_info:
            reported = subprocess.check_output(
                [str(result), '--appimage-updateinformation'], text=True
            ).strip()
            if reported != update_info:
                raise RuntimeError(
                    f'Embedded update information mismatch: expected {update_info!r}, got {reported!r}'
                )
        # Exercise the final wrapper and ELF without a display or FUSE before
        # replacing `image`. The helper mode must report the missing plan.
        environment = os.environ.copy()
        environment['APPIMAGE_EXTRACT_AND_RUN'] = '1'
        environment.pop('DISPLAY', None)
        environment.pop('WAYLAND_DISPLAY', None)
        smoke = subprocess.run([str(result), '--databeam-apply-update', str(temporary / 'missing.json')],
                               env=environment, capture_output=True, text=True, timeout=60)
        if smoke.returncode != 0 or 'DataBeam update:' not in smoke.stderr:
            raise RuntimeError(f'Packaged updater helper failed to start: {smoke.stderr}')
        os.replace(result, image)
    print(f'Bundled and checked XWayland runtime libraries: {image.name}')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('image', type=Path)
    parser.add_argument('--update-info', default=None)
    args = parser.parse_args()
    bundle(args.image, update_info=args.update_info)
