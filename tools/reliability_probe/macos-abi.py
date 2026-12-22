#!/usr/bin/env python3
"""Check both thin macOS release executables and their linker signatures on Linux."""
import hashlib
from pathlib import Path
import struct
import sys


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def format_version(n):
    return f'{n >> 16}.{n >> 8 & 255}' + (f'.{n & 255}' if n & 255 else '')


def check_signature(data, offset, size):
    # Mach-O is little endian, but the embedded signature and its index are big endian.
    require(offset + size == len(data), 'signature must end at EOF')
    blob = data[offset:]
    magic, length, count = struct.unpack_from('>3I', blob)
    require(magic == 0xfade0cc0 and 12 + count * 8 <= length <= size, 'bad signature index')
    entries = struct.iter_unpack('>2I', blob[12:12 + count * 8])
    directories = [pos for slot, pos in entries if slot == 0]
    require(len(directories) == 1, 'expected one primary CodeDirectory')
    start = directories[0]
    require(12 + count * 8 <= start < length, 'bad CodeDirectory offset')
    directory = blob[start:length]
    (magic, length, _, flags, hashes, _, special, slots, limit,
     digest_size, kind, _, page_shift) = struct.unpack_from('>9I4B', directory)
    require(magic == 0xfade0c02 and flags & 2, 'expected an ad-hoc CodeDirectory')
    require((kind, digest_size) == (2, 32), 'expected SHA-256 code hashes')
    require(limit == offset and 0 < page_shift < 32, 'bad signed range or page size')
    page = 1 << page_shift
    require(slots == (limit + page - 1) // page, 'signature does not cover every page')
    require(44 + special * 32 <= hashes and hashes + slots * 32 <= length <= len(directory),
            'invalid code hash table')
    for i in range(slots):
        chunk = data[i * page:min((i + 1) * page, limit)]
        pos = hashes + i * 32
        require(hashlib.sha256(chunk).digest() == directory[pos:pos + 32],
                f'signature mismatch on code page {i}')


def check(data, cpu, subtype, minimum):
    magic, arch, sub, kind, count, size, _, _ = struct.unpack_from('<8I', data)
    require(magic == 0xfeedfacf and kind == 2, 'expected a thin 64-bit Mach-O executable')
    require((arch, sub & 0xffffff) == (cpu, subtype), 'wrong CPU or CPU subtype')
    pos, end = 32, 32 + size
    require(end <= len(data), 'truncated load commands')
    versions, libraries, loaders = [], set(), []
    signed = False
    for _ in range(count):
        cmd, size = struct.unpack_from('<2I', data, pos)
        require(size >= 8 and size % 8 == 0 and pos + size <= end, 'invalid load command size')
        command = data[pos:pos + size]
        pos += size
        if cmd == 0x32:  # LC_BUILD_VERSION
            platform, version, _, _ = struct.unpack_from('<4I', command, 8)
            require(platform == 1, 'expected the macOS platform')
            versions.append(version)
        elif cmd == 0x24:  # LC_VERSION_MIN_MACOSX on older deployment targets
            version, _ = struct.unpack_from('<2I', command, 8)
            versions.append(version)
        elif cmd in (0x25, 0x2f, 0x30):
            raise ValueError('unexpected iOS, tvOS or watchOS deployment target')
        elif cmd in (0xc, 0xe, 0x80000018, 0x8000001f, 0x20, 0x80000023):
            # Dynamic loader and all load, weak, re-export, lazy and upward dylib commands.
            start, = struct.unpack_from('<I', command, 8)
            require((12 if cmd == 0xe else 24) <= start < size, 'bad dependency offset')
            name = command[start:command.index(b'\0', start)].decode('ascii')
            if cmd == 0xe:
                loaders.append(name)
            else:
                require(name in ('/usr/lib/libSystem.B.dylib', '/usr/lib/libiconv.2.dylib',
                                 '/usr/lib/libcharset.1.dylib'), f'unexpected dependency {name!r}')
                libraries.add(name)
        elif cmd == 0x1d:  # LC_CODE_SIGNATURE
            offset, length = struct.unpack_from('<2I', command, 8)
            require(not signed and offset >= end, 'duplicate or overlapping signature')
            check_signature(data, offset, length)
            signed = True
    require(pos == end, 'load command count does not match header')
    require(loaders == ['/usr/lib/dyld'] and '/usr/lib/libSystem.B.dylib' in libraries,
            'expected the system loader and libSystem')
    found = ', '.join(map(format_version, versions)) or 'none'
    require(versions == [minimum], f'expected macOS target {format_version(minimum)}, got {found}')
    require(signed or cpu != 0x0100000c, 'missing ARM64 signature')
    return signed


if len(sys.argv) != 3:
    raise SystemExit('usage: macos-abi.py <darwin-arm64> <darwin-x64>')
for path, label, cpu, subtype, minimum in (
    (sys.argv[1], 'arm64', 0x0100000c, 0, 0x0b0000),
    (sys.argv[2], 'x64', 0x01000007, 3, 0x0a0c00),
):
    try:
        signed = check(Path(path).read_bytes(), cpu, subtype, minimum)
    except (OSError, ValueError, struct.error) as error:
        raise SystemExit(f'{path}: {error}') from None
    print(f'PASS {path}: macOS {format_version(minimum)} {label}, system libraries, '
          f'{"verified ad-hoc signature" if signed else "unsigned"}')
