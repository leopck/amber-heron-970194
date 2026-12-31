#!/usr/bin/env python3
"""A Windows resource compiler for cross builds from macOS or Linux, for the few statements this app's resources use.

Microsoft's rc.exe exists only on Windows and llvm-rc ships with neither Apple's command line tools nor Rust's
llvm-tools, so xwin.sh points embed-resource at this file (RC_x86_64_pc_windows_msvc). It answers to the command line
embed-resource gives llvm-rc after running the C preprocessor itself:

    rc.py /fo <out.res> /C 65001 /no-preprocess -- <preprocessed.rc>

Supported statements, one per line: `<name> <type> "<file>"` where <type> is a number (RT_MANIFEST is 24 once
preprocessed), RCDATA, or ICON (an .ico file, split into one RT_ICON per image plus an RT_GROUP_ICON as rc.exe does).
Anything else is refused with an error, so a resource never goes missing silently. Builds on Windows use rc.exe.
"""
import shlex
import struct
import sys
from pathlib import Path

RT_ICON, RT_RCDATA, RT_GROUP_ICON = 3, 10, 14
TYPE_KEYWORDS = {"RCDATA": RT_RCDATA}
LANG_EN_US = 0x0409
FLAGS_DATA = 0x0030  # MOVEABLE | PURE, what rc.exe writes for data
FLAGS_ICON = 0x1010  # MOVEABLE | DISCARDABLE, what rc.exe writes for icon images and groups


def fail(message):
    sys.exit(f"rc.py: {message}")


def name_or_id(token):
    """A resource name or type: a number becomes an ordinal, anything else an upper-case name, as in rc.exe."""
    if token.isdigit():
        return int(token)
    return token.upper()


def encode_id(value):
    if isinstance(value, int):
        return b"\xff\xff" + struct.pack("<H", value)
    return (value + "\0").encode("utf-16-le")


def pad4(data):
    return data + b"\0" * (-len(data) % 4)


def entry(type_, name, data, flags):
    names = pad4(encode_id(type_) + encode_id(name))
    tail = struct.pack("<IHHII", 0, flags, LANG_EN_US, 0, 0)
    header_size = 8 + len(names) + len(tail)
    return struct.pack("<II", len(data), header_size) + names + tail + pad4(data)


def icon_entries(name, ico, next_id):
    """RT_ICON images and the RT_GROUP_ICON that lists them, from the bytes of an .ico file."""
    reserved, kind, count = struct.unpack_from("<HHH", ico, 0)
    if reserved != 0 or kind != 1 or count == 0:
        fail("not an .ico file")
    entries, group = [], struct.pack("<HHH", 0, 1, count)
    for index in range(count):
        width, height, colors, _, planes, bits, size, offset = struct.unpack_from("<BBBBHHII", ico, 6 + 16 * index)
        image_id = next_id + index
        entries.append(entry(RT_ICON, image_id, ico[offset:offset + size], FLAGS_ICON))
        group += struct.pack("<BBBBHHIH", width, height, colors, 0, planes, bits, size, image_id)
    entries.append(entry(RT_GROUP_ICON, name, group, FLAGS_ICON))
    return entries, next_id + count


def compile_rc(source, base):
    out = [entry(0, 0, b"", 0)]  # every .res starts with an empty entry
    next_icon_id = 1
    for number, line in enumerate(source.splitlines(), 1):
        line = line.strip()
        if not line or line.startswith("#") or line.startswith("//"):
            continue
        tokens = shlex.split(line, posix=True)
        if len(tokens) != 3:
            fail(f"line {number}: only `<name> <type> \"<file>\"` is supported: {line}")
        name, kind, file = name_or_id(tokens[0]), tokens[1].upper(), base / tokens[2]
        data = file.read_bytes()
        if kind == "ICON":
            icons, next_icon_id = icon_entries(name, data, next_icon_id)
            out += icons
        elif kind.isdigit() or kind in TYPE_KEYWORDS:
            out.append(entry(int(kind) if kind.isdigit() else TYPE_KEYWORDS[kind], name, data, FLAGS_DATA))
        else:
            fail(f"line {number}: resource type {kind} is not supported")
    return b"".join(out)


def main(argv):
    if "/?" in argv:
        print("OVERVIEW: Resource Converter (rc.py, subset for cross builds; input must be preprocessed: /no-preprocess)")
        return
    if "--" not in argv:
        fail("usage: rc.py /fo <out.res> [/C <codepage>] /no-preprocess -- <file.rc>")
    options, inputs = argv[:argv.index("--")], argv[argv.index("--") + 1:]
    if len(inputs) != 1 or "/fo" not in options:
        fail("usage: rc.py /fo <out.res> [/C <codepage>] /no-preprocess -- <file.rc>")
    output = Path(options[options.index("/fo") + 1])
    source = Path(inputs[0])
    # Relative file names are resolved from the working directory, which embed-resource sets to the .rc's own folder.
    output.write_bytes(compile_rc(source.read_text(encoding="utf-8"), Path.cwd()))


if __name__ == "__main__":
    main(sys.argv[1:])
