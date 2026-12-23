#!/usr/bin/env python3
"""Build Violet's 12px color-emoji atlas from pinned Mona and Unicode inputs.

This developer-only tool requires fonttools. See apps/lib/violet/fonts/emoji/README.md.
"""
import argparse
import hashlib
import re
import struct
import xml.etree.ElementTree as ET
from pathlib import Path

from fontTools.ttLib import TTFont


HASHES = {
    "Mona12ColorEmoji.ttf": "d79463a156d25edf69881a91872d1cfaa0dbdeb2191f1d75b7772c0ee9758f9a",
    "emoji-test.txt": "1d8a944f88d7952f7ef7c5167fef3c67995bcae24543949710231b03a201acda",
    "annotations-en.xml": "8511aadd046fdba2f0ffe590266ced8bbf48175ad139b2675d85d7141057b235",
    "annotations-derived-en.xml": "d76bd041c8c9e7b00b716aff8b7d9dbf509877010e191d5efd068be2553e066e",
}
GROUPS = ["Smileys & Emotion", "People & Body", "Animals & Nature", "Food & Drink",
          "Travel & Places", "Activities", "Objects", "Symbols", "Flags"]


def checked_inputs(directory):
    for name, digest in HASHES.items():
        if hashlib.sha256((directory / name).read_bytes()).hexdigest() != digest:
            raise ValueError(f"Unexpected input: {name}")


def pixel_mask(glyph, glyf):
    """The pinned font's COLR layers have only aligned, straight pixel outlines."""
    coords, ends, flags = glyph.getCoordinates(glyf)
    assert all(flag & 1 and x % 100 == 0 and y % 100 == 0
               for (x, y), flag in zip(coords, flags))
    edges = []
    start = 0
    for end in ends:
        points = list(coords[start:end + 1])
        start = end + 1
        for (x0, y0), (x1, y1) in zip(points, points[1:] + points[:1]):
            assert x0 == x1 or y0 == y1
            if x0 == x1 and y0 != y1:
                edges.append((x0, min(y0, y1), max(y0, y1), 1 if y1 > y0 else -1))
    return [bool(sum(w for edge, low, high, w in edges if x < edge and low <= y < high))
            for y in range(1050, -51, -100) for x in range(50, 1151, 100)]


def bitmap(font, glyph, masks):
    pixels = [None] * 144
    for layer in font["COLR"].ColorLayers[glyph]:
        if layer.name not in masks:
            masks[layer.name] = pixel_mask(font["glyf"][layer.name], font["glyf"])
        color = font["CPAL"].palettes[0][layer.colorID]
        assert color.alpha == 255
        for i, present in enumerate(masks[layer.name]):
            if present:
                pixels[i] = (color.red, color.green, color.blue)
    palette = list(dict.fromkeys(p for p in pixels if p is not None))
    indices = {color: i + 1 for i, color in enumerate(palette)}
    assert palette and len(palette) < 256
    return bytes([len(palette)]) + bytes(c for rgb in palette for c in rgb) + bytes(indices.get(p, 0) for p in pixels)


def annotations(directory):
    result = {}
    for name in ["annotations-en.xml", "annotations-derived-en.xml"]:
        for item in ET.parse(directory / name).iter("annotation"):
            if item.get("type") == "tts" or not item.text:
                continue
            result.setdefault(item.get("cp"), set()).update(re.findall(r"\w+", item.text.lower()))
    return result


def build(directory):
    checked_inputs(directory)
    font = TTFont(directory / "Mona12ColorEmoji.ttf")
    assert font["head"].unitsPerEm == 1200 and font["hhea"].ascent == 1100
    assert font["COLR"].version == 0
    cmap = font.getBestCmap()
    ligatures = {tuple([first] + lig.Component): lig.LigGlyph
                 for lookup in font["GSUB"].table.LookupList.Lookup
                 for subtable in lookup.SubTable for first, items in subtable.ligatures.items()
                 for lig in items}
    terms = annotations(directory)
    metadata, glyph_ids, bitmaps, masks = [], {}, [], {}
    group = ""
    for line in (directory / "emoji-test.txt").read_text().splitlines():
        if line.startswith("# group: "):
            group = line[9:]
        if not line or line.startswith("#"):
            continue
        sequence, comment = line.split("#", 1)
        codepoints, qualification = sequence.split(";")
        text = "".join(chr(int(c, 16)) for c in codepoints.split())
        qualification = qualification.strip()
        # Text-default characters such as © retain their regular font unless
        # explicitly requested as emoji. Multi-character aliases are useful on input.
        if qualification == "unqualified" and len(text) == 1:
            continue
        plain = text.replace("\ufe0f", "")
        names = tuple(cmap[ord(c)] for c in plain)
        glyph = names[0] if len(names) == 1 else ligatures[names]
        if glyph not in glyph_ids:
            glyph_ids[glyph] = len(bitmaps)
            bitmaps.append(bitmap(font, glyph, masks))
        visible = qualification == "fully-qualified" and group in GROUPS
        name = comment.strip().split(" ", 2)[2].lower() if visible else ""
        keywords = " ".join(sorted(terms.get(plain, set()) - set(re.findall(r"\w+", name.lower())))) if visible else ""
        key, label, words = (part.encode("utf-8") for part in (text, name, keywords))
        metadata.append(struct.pack("<HBBHH", glyph_ids[glyph], GROUPS.index(group) if visible else 255,
                                    len(key), len(label), len(words)) + key + label + words)
    records = b"".join(metadata)
    offsets = [0]
    for image in bitmaps:
        offsets.append(offsets[-1] + len(image))
    return (struct.pack("<4sHHI", b"VEM1", len(metadata), len(bitmaps), len(records)) + records +
            struct.pack(f"<{len(offsets)}I", *offsets) + b"".join(bitmaps))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("inputs", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    data = build(args.inputs)
    args.output.write_bytes(data)
    print(f"{len(data)} bytes; SHA-256 {hashlib.sha256(data).hexdigest()}")
