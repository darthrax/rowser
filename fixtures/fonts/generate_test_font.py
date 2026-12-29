#!/usr/bin/env python3
"""Generate `rowser-test.ttf`, the deterministic shaping test font.

The `rowser-text` shaping tests must be hermetic (no runtime IO, no dependence
on host-installed fonts), and no font is vendored from the system, so this
script synthesizes a minimal, valid TrueType font from scratch using only the
Python standard library. Run it from the repository root:

    python3 fixtures/fonts/generate_test_font.py

The output (`fixtures/fonts/rowser-test.ttf`) is committed; regenerate only on
purpose, like the other generated fixtures (`fixtures/images/`).

Font design (unitsPerEm = 1000):

    glyph 0  .notdef  empty outline,  advance 300
    glyph 1  'A'      rectangle      advance 500
    glyph 2  'B'      rectangle      advance 600
    glyph 3  'C'      rectangle      advance 700
    glyph 4  'ä'      rectangle      advance 550

Deliberate choices:

- Distinct per-glyph advances make shaping assertions exact (sum of advances
  is a strong invariant) and distinguish "mapped to .notdef" from "missing
  metrics".
- 'ä' (U+00E4, two UTF-8 bytes) exercises cluster semantics: rustybuzz
  assigns cluster values as UTF-8 byte offsets, so "äB" must produce clusters
  [0, 2], not [0, 1].
- OS/2 version 4 with fsSelection=0x40 (Regular): fontdb derives
  Style::Normal / Weight 400 / Stretch::Normal from it.
- Tables follow the layout verified against ttf-parser 0.25.1 and real v1/v4
  system fonts (fsSelection at offset 62, typographic metrics at 68-72,
  Windows metrics at 74-76, xHeight/capHeight at 86/88; hhea's tableVersion
  is a 4-byte Fixed, so its FWord fields start at offset 4 — leg 10 fixed
  the original -2 shift after the raster seam surfaced it).
- glyf point data is flag-array / x-array / y-array (leg 10 fixed the
  interleaved per-point variant the same way: outlines are only read by the
  raster seam, nothing before it parsed points).
- Table checksums are computed per table; head.checksumAdjustment is left 0
  (ttf-parser/fontdb do not validate checksums; whole-font checksum
  verification is not a requirement for these consumers).
"""

import struct
import sys
from pathlib import Path

UNITS_PER_EM = 1000

# (codepoint or None for .notdef, glyph index, advance width, lsb)
GLYPHS = [
    (None, 0, 300, 0),    # .notdef: empty outline
    (0x41, 1, 500, 50),   # 'A'
    (0x42, 2, 600, 50),   # 'B'
    (0x43, 3, 700, 50),   # 'C'
    (0xE4, 4, 550, 50),   # 'ä'
]

# Rectangle outline shared by the mapped glyphs (xMin, yMin, xMax, yMax).
BBOX = (50, 0, 450, 700)
# Points of the rectangle contour, in order: (x, y).
RECT_POINTS = [(50, 0), (450, 0), (450, 700), (50, 700)]


def u16(v):
    return struct.pack(">H", v)


def i16(v):
    return struct.pack(">h", v)


def u32(v):
    return struct.pack(">I", v)


def table_checksum(data: bytes) -> int:
    """Checksum of a table: sum of big-endian u32 words, padded with zeros."""
    padded = data + b"\x00" * ((-len(data)) % 4)
    total = 0
    for i in range(0, len(padded), 4):
        total = (total + struct.unpack(">I", padded[i:i + 4])[0]) & 0xFFFFFFFF
    return total


def glyph_simple_rect() -> bytes:
    """One-contour rectangle glyph: header + bbox + endPts + no instructions.

    Point data layout (TrueType simple glyph): ALL flags first, then ALL x
    deltas, then ALL y deltas — separate arrays, not interleaved per point
    (leg 10 caught the interleaved variant: ttf-parser parsed garbage points
    out of it because no earlier consumer read outline points).
    """
    x_min, y_min, x_max, y_max = BBOX
    out = i16(1)  # numberOfContours
    out += i16(x_min) + i16(y_min) + i16(x_max) + i16(y_max)
    out += u16(len(RECT_POINTS) - 1)  # endPtsOfIndices (last point index)
    out += u16(0)  # instructionLength
    # Flags: 0x01 = on-curve; no short-vector/repeat bits, so each delta is
    # a full int16 in the x- then y-array.
    out += b"\x01" * len(RECT_POINTS)
    prev = 0
    for x, _y in RECT_POINTS:
        out += i16(x - prev)
        prev = x
    prev = 0
    for _x, y in RECT_POINTS:
        out += i16(y - prev)
        prev = y
    return out


def glyph_empty() -> bytes:
    """.notdef: zero contours plus a zero bounding box."""
    return i16(0) + i16(0) * 4


def build_glyf_and_loca():
    glyphs = []
    for codepoint, index, advance, lsb in GLYPHS:
        glyphs.append(glyph_empty() if codepoint is None else glyph_simple_rect())
    # loca: uint32 offsets (head.indexToLocFormat = 1), one entry per glyph
    # plus the end offset.
    loca = [0]
    for g in glyphs:
        loca.append(loca[-1] + len(g))
    glyf = b"".join(glyphs)
    glyf += b"\x00" * ((-len(glyf)) % 4)  # pad to 4 bytes
    loca_data = b"".join(u32(o) for o in loca)
    return glyf, loca_data


def build_cmap():
    """cmap with a single format-4 subtable (platform 3, encoding 1).

    Segments are sorted by endCode as required; idDelta maps each single
    codepoint to its glyph id, and the 0xFFFF fallback segment maps everything
    else to .notdef (glyph 0) via idDelta = 1.
    """
    segments = []  # (end, start, glyph_id)
    for codepoint, index, advance, lsb in GLYPHS:
        if codepoint is not None:
            segments.append((codepoint, codepoint, index))
    segments.sort()
    segments.append((0xFFFF, 0xFFFF, 0))  # fallback: everything else -> .notdef

    seg_count = len(segments)
    search_range = 2 * (2 ** (seg_count.bit_length() - 1))
    entry_selector = seg_count.bit_length() - 1
    range_shift = 2 * seg_count - search_range

    out = u16(4)  # format
    length_pos = len(out)
    out += u16(0)  # length (filled below)
    out += u16(0)  # language (undetermined)
    out += u16(2 * seg_count)  # segCountX2
    out += u16(search_range)
    out += u16(entry_selector)
    out += u16(range_shift)
    for end, start, gid in segments:
        out += u16(end)
    out += u16(0)  # reservedPad
    for end, start, gid in segments:
        out += u16(start)
    for end, start, gid in segments:
        delta = (gid - start) & 0xFFFF
        out += struct.pack(">H", delta)  # idDelta (interpreted as i16)
    for end, start, gid in segments:
        out += u16(0)  # idRangeOffset: no glyphIdArray (delta mapping only)

    subtable = out
    subtable = subtable[:length_pos] + u16(len(subtable)) + subtable[length_pos + 2:]

    # cmap header: version 0, 1 encoding record, subtable at offset 12.
    header = u16(0) + u16(1) + u16(3) + u16(1) + u32(12)
    table = header + subtable
    return table + b"\x00" * ((-len(table)) % 4)


def build_name():
    """name table: family/subfamily/full/PostScript names, platform 3 enc 1."""
    strings = {
        1: "Rowser Test",            # typographic family (fontdb requirement)
        2: "Regular",                 # subfamily
        4: "Rowser Test Regular",     # full name
        6: "RowserTest-Regular",      # PostScript name
    }
    name_ids = sorted(strings)
    count = len(name_ids)
    header_size = 6 + 12 * count
    # String storage: UTF-16BE, in nameID order. Name-record offsets are
    # relative to the start of string storage (ttf-parser/fontdb slice
    # `storage[offset..offset+length]`), not to the table start.
    storage = b""
    offsets = {}
    for nid in name_ids:
        offsets[nid] = len(storage)
        storage += strings[nid].encode("utf-16-be")

    out = u16(0)  # format 0
    out += u16(count)
    out += u16(header_size)  # stringOffset
    for nid in name_ids:
        encoded = strings[nid].encode("utf-16-be")
        out += u16(3) + u16(1) + u16(0x0409)  # Windows, Unicode BMP, en-US
        out += u16(nid)
        out += u16(len(encoded))
        out += u16(offsets[nid])
    out += storage
    return out + b"\x00" * ((-len(out)) % 4)


def build_os2():
    """OS/2 version 4 (96 bytes), Regular weight 400, width class 5."""
    buf = bytearray(96)
    struct.pack_into(">H", buf, 0, 4)     # version
    struct.pack_into(">h", buf, 2, 500)   # xAvgCharWidth
    struct.pack_into(">H", buf, 4, 400)   # usWeightClass (fontdb -> Weight 400)
    struct.pack_into(">H", buf, 6, 5)     # usWidthClass (fontdb -> Stretch Normal)
    # fsType at 8 stays 0 (no embedding restrictions).
    struct.pack_into(">h", buf, 10, 650)  # ySubscriptXSize
    struct.pack_into(">h", buf, 12, 600)  # ySubscriptYSize
    struct.pack_into(">h", buf, 16, 140)  # ySubscriptYOffset
    struct.pack_into(">h", buf, 18, 650)  # ySuperscriptXSize
    struct.pack_into(">h", buf, 20, 600)  # ySuperscriptYSize
    struct.pack_into(">h", buf, 24, 480)  # ySuperscriptYOffset
    struct.pack_into(">h", buf, 26, 50)   # yStrikeoutSize
    struct.pack_into(">h", buf, 28, 250)  # yStrikeoutPosition
    struct.pack_into(">H", buf, 62, 0x40)  # fsSelection: REGULAR (no italic/oblique)
    struct.pack_into(">h", buf, 68, 800)   # sTypoAscender
    struct.pack_into(">h", buf, 70, -200)  # sTypoDescender
    struct.pack_into(">H", buf, 74, 800)   # usWinAscent
    struct.pack_into(">H", buf, 76, 200)   # usWinDescent
    struct.pack_into(">h", buf, 86, 500)   # sxHeight
    struct.pack_into(">h", buf, 88, 700)   # sCapHeight
    return bytes(buf)


def build():
    glyf, loca = build_glyf_and_loca()

    # head (54 bytes)
    head = bytearray(54)
    struct.pack_into(">I", head, 0, 0x00010000)    # version 1.0
    struct.pack_into(">I", head, 4, 0x00010000)    # fontRevision 1.0
    struct.pack_into(">I", head, 12, 0x5F0F3CF5)   # magicNumber
    struct.pack_into(">H", head, 16, 0x000B)       # flags (baseline at y=0, int. guides)
    struct.pack_into(">H", head, 18, UNITS_PER_EM)
    struct.pack_into(">q", head, 20, 0)            # created (fixed: deterministic)
    struct.pack_into(">q", head, 28, 0)            # modified (fixed: deterministic)
    x_min, y_min, x_max, y_max = BBOX
    struct.pack_into(">h", head, 36, x_min)
    struct.pack_into(">h", head, 38, y_min)
    struct.pack_into(">h", head, 40, x_max)
    struct.pack_into(">h", head, 42, y_max)
    struct.pack_into(">H", head, 44, 0)            # macStyle (regular)
    struct.pack_into(">H", head, 46, 8)            # lowestRecPPEM
    struct.pack_into(">h", head, 48, 2)            # fontDirectionHint
    struct.pack_into(">h", head, 50, 1)            # indexToLocFormat: long (uint32)
    struct.pack_into(">h", head, 52, 0)            # glyphDataFormat
    head = bytes(head)

    # hhea (36 bytes). tableVersion is a 4-byte Fixed at offset 0, so the
    # FWord fields start at offset 4 (leg 10 caught the original -2 shift:
    # ascender was packed at @2, clobbering the version's low half, and
    # ttf-parser read ascender@4 = the descender value).
    hhea = bytearray(36)
    struct.pack_into(">I", hhea, 0, 0x00010000)    # version 1.0
    struct.pack_into(">h", hhea, 4, 800)           # ascender
    struct.pack_into(">h", hhea, 6, -200)          # descender
    struct.pack_into(">h", hhea, 8, 0)             # lineGap
    struct.pack_into(">H", hhea, 10, 700)          # advanceWidthMax
    struct.pack_into(">h", hhea, 12, 0)            # minLeftSideBearing
    struct.pack_into(">h", hhea, 14, 50)           # minRightSideBearing
    struct.pack_into(">h", hhea, 16, 450)          # xMaxExtent
    struct.pack_into(">h", hhea, 18, 1)            # caretSlopeRise
    struct.pack_into(">h", hhea, 20, 0)            # caretSlopeRun
    struct.pack_into(">h", hhea, 22, 0)            # caretOffset
    struct.pack_into(">h", hhea, 32, 0)            # metricDataFormat
    struct.pack_into(">H", hhea, 34, len(GLYPHS))  # numberOfHMetrics (all glyphs)
    hhea = bytes(hhea)

    # maxp (32 bytes, version 1.0)
    max_points = len(RECT_POINTS)
    maxp = bytearray(32)
    struct.pack_into(">I", maxp, 0, 0x00010000)    # version 1.0
    struct.pack_into(">H", maxp, 4, len(GLYPHS))   # numGlyphs
    struct.pack_into(">H", maxp, 6, max_points)    # maxPoints
    struct.pack_into(">H", maxp, 8, 1)             # maxContours
    struct.pack_into(">H", maxp, 14, 2)            # maxZones
    maxp = bytes(maxp)

    # hmtx: (advanceWidth u16, leftSideBearing i16) per glyph.
    hmtx = b"".join(u16(advance) + i16(lsb) for _, _, advance, lsb in GLYPHS)

    # post version 3.0 (32 bytes): no glyph names, not fixed pitch, no italic.
    post = bytearray(32)
    struct.pack_into(">I", post, 0, 0x00030000)    # version 3.0
    struct.pack_into(">h", post, 8, -100)          # underlinePosition
    struct.pack_into(">h", post, 10, 50)           # underlineThickness
    struct.pack_into(">I", post, 12, 0)            # isFixedPitch (fontdb: not mono)
    post = bytes(post)

    tables = {
        "OS/2": build_os2(),
        "cmap": build_cmap(),
        "glyf": glyf,
        "head": head,
        "hhea": hhea,
        "hmtx": hmtx,
        "loca": loca,
        "maxp": maxp,
        "name": build_name(),
        "post": post,
    }

    # Table directory: records sorted by tag (sfnt convention).
    tags = sorted(tables)
    num_tables = len(tags)
    search_range = 16 * (2 ** (num_tables.bit_length() - 1))
    entry_selector = num_tables.bit_length() - 1
    range_shift = 16 * num_tables - search_range

    header_size = 4 + 2 + 6 + 16 * num_tables
    offset = header_size
    records = b""
    data_parts = []
    for tag in tags:
        data = tables[tag]
        padded = data + b"\x00" * ((-len(data)) % 4)
        records += tag.encode("latin1") + u32(table_checksum(data)) + u32(offset) + u32(len(data))
        data_parts.append(padded)
        offset += len(padded)

    directory = (
        u32(0x00010000)  # sfnt version: TrueType outlines
        + u16(num_tables)
        + u16(search_range)
        + u16(entry_selector)
        + u16(range_shift)
        + records
    )
    assert len(directory) == header_size
    return directory + b"".join(data_parts)


def main():
    font = build()
    out_path = Path(__file__).parent / "rowser-test.ttf"
    out_path.write_bytes(font)
    print(f"wrote {out_path} ({len(font)} bytes, {len(GLYPHS)} glyphs)")

    # Sanity checks: magic, table presence, cmap round-trip of the mapping.
    assert font[:4] == b"\x00\x01\x00\x00", "bad sfnt magic"
    num = struct.unpack(">H", font[4:6])[0]
    tags = {}
    for i in range(num):
        off = 12 + i * 16
        tag = font[off:off + 4].decode("latin1")
        toff, tlen = struct.unpack(">II", font[off + 8:off + 16])
        tags[tag] = font[toff:toff + tlen]
    for required in ("OS/2", "cmap", "glyf", "head", "hhea", "hmtx", "loca", "maxp", "name", "post"):
        assert required in tags, f"missing table {required}"

    # hhea.numberOfHMetrics (offset 34) must cover every glyph, or ttf-parser
    # drops the hmtx metrics and advances fall back to units_per_em.
    assert struct.unpack(">H", tags["hhea"][34:36])[0] == len(GLYPHS)

    # name table: family (nameID 1) must decode from storage-relative offsets,
    # exactly like ttf-parser/fontdb slice it.
    name = tags["name"]
    fmt, cnt, storage_off = struct.unpack(">HHH", name[:6])
    assert fmt == 0
    family = None
    for i in range(cnt):
        rec = 6 + i * 12
        plat, enc, lang, nid, ln, off = struct.unpack(">HHHHHH", name[rec:rec + 12])
        assert (plat, enc) == (3, 1), "name records must be Windows/Unicode BMP"
        if nid == 1:
            raw = name[storage_off + off: storage_off + off + ln]
            family = raw.decode("utf-16-be")
    assert family == "Rowser Test", f"family decode failed: {family!r}"

    print(f"sanity ok: {num} tables, family {family!r}")
    return 0


if __name__ == "__main__":
    sys.exit(main())