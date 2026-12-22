#!/usr/bin/env python3
"""Generates `crates/lumen-script/src/regex_unicode/properties.rs`.

The tables back `\\p{General_Category=...}` and the binary properties that
ECMAScript regular expressions accept (`\\p{Alphabetic}`, `\\p{Sentence_Terminal}`,
...). They are derived from the Unicode Character Database (Unicode License V3,
see `crates/lumen-script/src/LICENSE-unicode`).

Usage:
    python tools/unicode/gen_regex_properties.py <ucd-dir> <output.rs>

`<ucd-dir>` must hold, from https://www.unicode.org/Public/<version>/ucd/:
`PropList.txt`, `DerivedCoreProperties.txt`, `DerivedNormalizationProps.txt`,
`PropertyAliases.txt`, `PropertyValueAliases.txt`,
`extracted/DerivedGeneralCategory.txt`, `extracted/DerivedBinaryProperties.txt`
and `emoji/emoji-data.txt`, all flattened into the one directory.
"""

import re
import sys
from pathlib import Path

# ECMAScript's table of binary Unicode properties, without `Any`, `ASCII` and
# `Assigned`, which the engine computes; each with the file that defines it.
BINARY = {
    "ASCII_Hex_Digit": "PropList.txt",
    "Alphabetic": "DerivedCoreProperties.txt",
    "Bidi_Control": "PropList.txt",
    "Bidi_Mirrored": "DerivedBinaryProperties.txt",
    "Case_Ignorable": "DerivedCoreProperties.txt",
    "Cased": "DerivedCoreProperties.txt",
    "Changes_When_Casefolded": "DerivedCoreProperties.txt",
    "Changes_When_Casemapped": "DerivedCoreProperties.txt",
    "Changes_When_Lowercased": "DerivedCoreProperties.txt",
    "Changes_When_NFKC_Casefolded": "DerivedNormalizationProps.txt",
    "Changes_When_Titlecased": "DerivedCoreProperties.txt",
    "Changes_When_Uppercased": "DerivedCoreProperties.txt",
    "Dash": "PropList.txt",
    "Default_Ignorable_Code_Point": "DerivedCoreProperties.txt",
    "Deprecated": "PropList.txt",
    "Diacritic": "PropList.txt",
    "Emoji": "emoji-data.txt",
    "Emoji_Component": "emoji-data.txt",
    "Emoji_Modifier": "emoji-data.txt",
    "Emoji_Modifier_Base": "emoji-data.txt",
    "Emoji_Presentation": "emoji-data.txt",
    "Extended_Pictographic": "emoji-data.txt",
    "Extender": "PropList.txt",
    "Grapheme_Base": "DerivedCoreProperties.txt",
    "Grapheme_Extend": "DerivedCoreProperties.txt",
    "Hex_Digit": "PropList.txt",
    "IDS_Binary_Operator": "PropList.txt",
    "IDS_Trinary_Operator": "PropList.txt",
    "ID_Continue": "DerivedCoreProperties.txt",
    "ID_Start": "DerivedCoreProperties.txt",
    "Ideographic": "PropList.txt",
    "Join_Control": "PropList.txt",
    "Logical_Order_Exception": "PropList.txt",
    "Lowercase": "DerivedCoreProperties.txt",
    "Math": "DerivedCoreProperties.txt",
    "Noncharacter_Code_Point": "PropList.txt",
    "Pattern_Syntax": "PropList.txt",
    "Pattern_White_Space": "PropList.txt",
    "Quotation_Mark": "PropList.txt",
    "Radical": "PropList.txt",
    "Regional_Indicator": "PropList.txt",
    "Sentence_Terminal": "PropList.txt",
    "Soft_Dotted": "PropList.txt",
    "Terminal_Punctuation": "PropList.txt",
    "Unified_Ideograph": "PropList.txt",
    "Uppercase": "DerivedCoreProperties.txt",
    "Variation_Selector": "PropList.txt",
    "White_Space": "PropList.txt",
    "XID_Continue": "DerivedCoreProperties.txt",
    "XID_Start": "DerivedCoreProperties.txt",
}

# General category groups and the categories they join.
GROUPS = {
    "LC": ["Lu", "Ll", "Lt"],
    "L": ["Lu", "Ll", "Lt", "Lm", "Lo"],
    "M": ["Mn", "Mc", "Me"],
    "N": ["Nd", "Nl", "No"],
    "P": ["Pc", "Pd", "Ps", "Pe", "Pi", "Pf", "Po"],
    "S": ["Sm", "Sc", "Sk", "So"],
    "Z": ["Zs", "Zl", "Zp"],
    "C": ["Cc", "Cf", "Cs", "Co", "Cn"],
}


def data_lines(path):
    """Yields (lo, hi, fields after the code points) from a UCD data file."""
    for raw in path.read_text(encoding="utf-8").splitlines():
        line = raw.split("#", 1)[0].strip()
        if not line:
            continue
        parts = [part.strip() for part in line.split(";")]
        lo, _, hi = parts[0].partition("..")
        yield int(lo, 16), int(hi or lo, 16), parts[1:]


def version_of(path):
    first = path.read_text(encoding="utf-8").splitlines()[0]
    match = re.search(r"-(\d+\.\d+\.\d+)\.txt", first)
    if not match:
        sys.exit(f"cannot read the Unicode version from {path}")
    return match.group(1)


def merge(ranges):
    out = []
    for lo, hi in sorted(ranges):
        if out and lo <= out[-1][1] + 1:
            out[-1][1] = max(out[-1][1], hi)
        else:
            out.append([lo, hi])
    return [tuple(r) for r in out]


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    ucd, output = Path(sys.argv[1]), Path(sys.argv[2])
    version = version_of(ucd / "DerivedGeneralCategory.txt")

    # Every alias of a binary property, short name first.
    property_aliases = {}
    for raw in (ucd / "PropertyAliases.txt").read_text(encoding="utf-8").splitlines():
        fields = [f.strip() for f in raw.split("#", 1)[0].split(";")]
        if len(fields) >= 2 and fields[1] in BINARY:
            property_aliases[fields[1]] = [fields[0], fields[1]] + fields[2:]
    missing = set(BINARY) - set(property_aliases)
    if missing:
        sys.exit(f"no aliases for {sorted(missing)}")

    # Every alias of a general category value, short name first.
    gc_aliases = {}
    for raw in (ucd / "PropertyValueAliases.txt").read_text(encoding="utf-8").splitlines():
        fields = [f.strip() for f in raw.split("#", 1)[0].split(";")]
        if len(fields) >= 3 and fields[0] == "gc":
            gc_aliases[fields[1]] = fields[1:]

    gc = {}
    for lo, hi, fields in data_lines(ucd / "DerivedGeneralCategory.txt"):
        gc.setdefault(fields[0], []).append((lo, hi))
    gc = {name: merge(r) for name, r in gc.items()}
    if set(gc) | set(GROUPS) != set(gc_aliases):
        sys.exit(f"general categories differ: {set(gc) ^ set(gc_aliases)}")

    binary = {name: [] for name in BINARY}
    for path in sorted(set(BINARY.values())):
        for lo, hi, fields in data_lines(ucd / path):
            if fields and fields[0] in binary and BINARY[fields[0]] == path:
                binary[fields[0]].append((lo, hi))
    binary = {name: merge(r) for name, r in binary.items()}
    empty = [name for name, r in binary.items() if not r]
    if empty:
        sys.exit(f"no code points for {empty}")

    out = [
        "//! General category and binary property tables.",
        "//!",
        f"//! Generated by `tools/unicode/gen_regex_properties.py` from the Unicode Character Database {version}",
        "//! (Unicode License V3, see `../LICENSE-unicode`). Do not edit by hand.",
        "",
        "use super::scripts::Flat;",
        "",
        "/// A property value: its names, then its code points, as the union of the flat ranges.",
        "pub(super) struct PropertyTable {",
        "    pub(super) names: &'static [&'static str],",
        "    pub(super) ranges: &'static [Flat],",
        "}",
        "",
    ]

    def emit_flat(const, ranges):
        nums = ", ".join(f"0x{n:X}" for r in ranges for n in r)
        out.append(f"const {const}: Flat = &[{nums}];")

    def emit_table(title, entries):
        out.append("")
        out.append(title)
        out.extend(entries)
        out.append("];")

    gc_entries = []
    for short in sorted(gc):
        emit_flat(f"GC_{short.upper()}", gc[short])
    # A group is the union of its categories' tables, not a copy of them.
    for short in sorted(set(gc) | set(GROUPS)):
        members = ", ".join(f"GC_{m.upper()}" for m in GROUPS.get(short, [short]))
        quoted = ", ".join(f'"{n}"' for n in dict.fromkeys(gc_aliases[short]))
        gc_entries.append(f"    PropertyTable {{ names: &[{quoted}], ranges: &[{members}] }},")
    binary_entries = []
    for name in sorted(binary):
        const = re.sub(r"[^A-Za-z0-9]", "_", name).upper()
        emit_flat(const, binary[name])
        quoted = ", ".join(f'"{n}"' for n in dict.fromkeys(property_aliases[name]))
        binary_entries.append(f"    PropertyTable {{ names: &[{quoted}], ranges: &[{const}] }},")
    emit_table(
        "/// Every general category value and group, sorted by short name.\n"
        "pub(super) const GENERAL_CATEGORIES: &[PropertyTable] = &[",
        gc_entries,
    )
    emit_table(
        "/// The binary properties of ECMAScript regular expressions, sorted by long name.\n"
        "pub(super) const BINARY_PROPERTIES: &[PropertyTable] = &[",
        binary_entries,
    )
    output.write_text("\n".join(out) + "\n", encoding="utf-8", newline="\n")
    print(
        f"wrote {len(gc_entries)} general categories and {len(binary_entries)} binary "
        f"properties from Unicode {version} to {output}"
    )


if __name__ == "__main__":
    main()
