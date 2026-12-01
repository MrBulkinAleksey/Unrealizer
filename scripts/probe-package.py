#!/usr/bin/env python3
"""Dump Unreal package header/tables from raw bytes.

Independent of unrealizer-core. Use this when `unrealizer info`/`list` fail:
those commands share the parser you are debugging.

    python3 scripts/probe-package.py test-assets/CH_Krall_Cine.upk
    python3 scripts/probe-package.py path.upk --names 20 --exports 20
"""
from __future__ import annotations

import argparse
import struct
import sys
from pathlib import Path

TAG = 0x9E2A83C1


class Cursor:
    def __init__(self, data: bytes, endian: str = "<") -> None:
        self.data = data
        self.endian = endian
        self.off = 0

    def remaining(self) -> int:
        return len(self.data) - self.off

    def at(self, off: int) -> None:
        if off < 0 or off > len(self.data):
            raise ValueError(f"seek {off} outside 0..{len(self.data)}")
        self.off = off

    def _fmt(self, code: str) -> str:
        return self.endian + code

    def u16(self) -> int:
        v, = struct.unpack_from(self._fmt("H"), self.data, self.off)
        self.off += 2
        return v

    def i16(self) -> int:
        v, = struct.unpack_from(self._fmt("h"), self.data, self.off)
        self.off += 2
        return v

    def u32(self) -> int:
        v, = struct.unpack_from(self._fmt("I"), self.data, self.off)
        self.off += 4
        return v

    def i32(self) -> int:
        v, = struct.unpack_from(self._fmt("i"), self.data, self.off)
        self.off += 4
        return v

    def i64(self) -> int:
        v, = struct.unpack_from(self._fmt("q"), self.data, self.off)
        self.off += 8
        return v

    def bytes(self, n: int) -> bytes:
        if n < 0 or self.off + n > len(self.data):
            raise ValueError(
                f"need {n} bytes at {self.off}, have {self.remaining()}"
            )
        b = self.data[self.off : self.off + n]
        self.off += n
        return b

    def fstring_i32(self) -> str:
        count = self.i32()
        if count == 0:
            return ""
        if count > 0:
            raw = self.bytes(count)
            return raw.split(b"\x00", 1)[0].decode("latin1", "replace")
        units = -count
        raw = self.bytes(units * 2)
        return raw.decode("utf-16-le" if self.endian == "<" else "utf-16-be", "replace").rstrip("\x00")


def detect(data: bytes) -> tuple[str, Cursor]:
    if len(data) < 8:
        raise SystemExit("file too small to be a package")
    tag, = struct.unpack_from("<I", data, 0)
    endian = "<"
    swapped = int.from_bytes(tag.to_bytes(4, "little"), "big")
    if swapped == TAG:
        endian = ">"
        tag = swapped
    elif tag != TAG:
        raise SystemExit(f"bad tag 0x{tag:08X}, expected 0x{TAG:08X}")
    c = Cursor(data, endian)
    c.off = 4
    probe = c.i32()
    c.off = 4
    return endian, c, probe  # type: ignore[return-value]


def dump_ue4(c: Cursor, probe: int, names_n: int, exports_n: int) -> None:
    legacy = probe
    c.i32()  # consume legacy
    if legacy != -4:
        print(f"legacy_ue3_version: {c.i32()}")
    file_ue4 = c.i32()
    file_ue5 = c.i32() if legacy <= -8 else 0
    licensee = c.i32()
    custom_count = c.i32()
    print(f"generation: {'UE5' if legacy <= -8 and file_ue5 else 'UE4'}")
    print(f"legacy_file_version: {legacy}")
    print(f"file_version_ue4: {file_ue4}")
    print(f"file_version_ue5: {file_ue5}")
    print(f"licensee: {licensee}")
    print(f"custom_versions: {custom_count}")
    for _ in range(max(0, min(custom_count, 4096))):
        if legacy == -2:
            c.u32()
            c.i32()
        elif -5 <= legacy <= -3:
            c.bytes(16)
            c.i32()
            c.fstring_i32()
        else:
            c.bytes(16)
            c.i32()
    print(f"total_header_size: {c.i32()}")
    print(f"folder: {c.fstring_i32()!r}")
    print(f"package_flags: 0x{c.u32():08X}")
    name_count, name_offset = c.i32(), c.i32()
    export_count, export_offset = c.i32(), c.i32()
    import_count, import_offset = c.i32(), c.i32()
    print(f"names: {name_count} at {name_offset}")
    print(f"exports: {export_count} at {export_offset}")
    print(f"imports: {import_count} at {import_offset}")
    dump_ue4_names(c, name_offset, name_count, names_n)
    dump_ue4_exports(c, export_offset, export_count, exports_n)


def dump_ue4_names(c: Cursor, offset: int, count: int, limit: int) -> None:
    if limit <= 0 or count <= 0:
        return
    c.at(offset)
    print("name_table:")
    for i in range(min(count, limit)):
        name = c.fstring_i32()
        h1, h2 = struct.unpack_from(c._fmt("HH"), c.data, c.off)
        c.off += 4
        print(f"  [{i}] {name!r} hashes={h1:04x}/{h2:04x}")


def dump_ue4_exports(c: Cursor, offset: int, count: int, limit: int) -> None:
    if limit <= 0 or count <= 0:
        return
    c.at(offset)
    print("export_table (44-byte prefix):")
    for i in range(min(count, limit)):
        class_i, super_i, arch, outer = c.i32(), c.i32(), c.i32(), c.i32()
        name_i, name_n = c.i32(), c.i32()
        flags = c.u32()
        size, serial = c.i64(), c.i64()
        print(
            f"  [{i}] name_idx={name_i} class={class_i} size={size} serial={serial} flags=0x{flags:x}"
        )
        _ = (super_i, arch, outer, name_n)


def dump_ue3(c: Cursor, version: int, names_n: int, exports_n: int) -> None:
    print("generation: UE3")
    print(f"version: {version}")
    if version >= 249:
        print(f"headers_size: {c.i32()}")
    folder = c.fstring_i32() if version >= 269 else ""
    print(f"folder: {folder!r}")
    print(f"package_flags: 0x{c.u32():08X}")
    name_count, name_offset = c.i32(), c.i32()
    export_count, export_offset = c.i32(), c.i32()
    import_count, import_offset = c.i32(), c.i32()
    print(f"names: {name_count} at {name_offset}")
    print(f"exports: {export_count} at {export_offset}")
    print(f"imports: {import_count} at {import_offset}")
    names = load_ue3_names(c, name_offset, name_count, version)
    if names_n > 0:
        print("name_table:")
        for i, name in enumerate(names[:names_n]):
            print(f"  [{i}] {name!r}")
    imports = load_ue3_imports(c, import_offset, import_count)
    dump_ue3_exports(c, export_offset, export_count, exports_n, version, names, imports)


def load_ue3_names(c: Cursor, offset: int, count: int, version: int) -> list[str]:
    c.at(offset)
    names = []
    width = 8 if version >= 322 else 4
    for _ in range(max(0, count)):
        names.append(c.fstring_i32())
        c.off += width
    return names


def load_ue3_imports(c: Cursor, offset: int, count: int) -> list[tuple[str, str]]:
    """(class_name, object_name) per import. Indices resolved later."""
    c.at(offset)
    raw = []
    for _ in range(max(0, count)):
        _pkg_i, _pkg_n = c.i32(), c.i32()
        cls_i, _cls_n = c.i32(), c.i32()
        _outer = c.i32()
        obj_i, _obj_n = c.i32(), c.i32()
        raw.append((cls_i, obj_i))
    return raw


def dump_ue3_exports(
    c: Cursor,
    offset: int,
    count: int,
    limit: int,
    version: int,
    names: list[str],
    imports: list[tuple[int, int]],
) -> None:
    if limit <= 0 or count <= 0:
        return

    def nm(idx: int) -> str:
        if 0 <= idx < len(names):
            return names[idx]
        return f"?{idx}"

    def cls(class_i: int) -> str:
        if class_i < 0:
            imp = -class_i - 1
            if 0 <= imp < len(imports):
                return nm(imports[imp][1])
            return f"import{imp}"
        return nm(class_i)

    c.at(offset)
    print("export_table:")
    for i in range(min(count, limit)):
        class_i, super_i, outer = c.i32(), c.i32(), c.i32()
        name_i, name_n = c.i32(), c.i32()
        if version >= 220:
            c.i32()  # archetype
        if version >= 195:
            c.off += 8
        else:
            c.off += 4
        size = c.i32()
        serial = c.i32() if size or version >= 249 else 0
        if version < 543:
            cmap = c.i32()
            if not (0 <= cmap <= 64):
                print(f"  [{i}] {nm(name_i)} DESYNC component_map={cmap} at {c.off}")
                return
            c.off += cmap * 12
        if version >= 247:
            c.off += 4
        if version >= 322:
            net = c.i32()
            if not (0 <= net <= 1024):
                print(f"  [{i}] {nm(name_i)} DESYNC net_object_count={net} at {c.off}")
                return
            c.off += net * 4 + 16
        if version >= 475:
            c.off += 4
        print(
            f"  [{i}] {nm(name_i)}  class={cls(class_i)}  size={size}  serial={serial}"
        )
        _ = (super_i, outer, name_n)


def dump_ue1_2(c: Cursor, version: int, names_n: int) -> None:
    gen = "UE2" if version >= 100 else "UE1"
    print(f"generation: {gen}")
    print(f"version: {version}")
    print(f"package_flags: 0x{c.u32():08X}")
    name_count, name_offset = c.i32(), c.i32()
    export_count, export_offset = c.i32(), c.i32()
    import_count, import_offset = c.i32(), c.i32()
    print(f"names: {name_count} at {name_offset}")
    print(f"exports: {export_count} at {export_offset}")
    print(f"imports: {import_count} at {import_offset}")
    if names_n > 0 and name_count > 0:
        print(f"(name dump for UE1/2 uses compact-index FStrings; skipped — use `unrealizer list`)")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("package")
    ap.add_argument("--names", type=int, default=12)
    ap.add_argument("--exports", type=int, default=12)
    args = ap.parse_args()
    path = Path(args.package)
    data = path.read_bytes()
    print(f"file: {path}")
    print(f"size: {len(data)}")
    endian, c, probe = detect(data)
    print(f"endian: {'big' if endian == '>' else 'little'}")
    try:
        if probe < 0:
            dump_ue4(c, probe, args.names, args.exports)
        else:
            # version is stored as u16+u16 after the tag; `probe` was the i32 view.
            c.off = 4
            version = c.u16()
            licensee = c.u16()
            print(f"licensee: {licensee}")
            if version >= 241:
                dump_ue3(c, version, args.names, args.exports)
            else:
                dump_ue1_2(c, version, args.names)
    except (ValueError, struct.error) as e:
        print(f"probe stopped at offset {c.off}: {e}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
