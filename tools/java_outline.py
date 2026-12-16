#!/usr/bin/env python3
"""Token-saving Java JAR / .class inspector for Horizon mod porting.

Uses a zero-JVM pure-Python `.class` parser for `--list` and `--outline` (~5ms),
and auto-discovers `javap.exe` for `--method` single-method bytecode slicing (<=120 lines).

Usage:
    python.exe -B tools/java_outline.py --jar serverpack/mods/<file>.jar --list [pattern]
    python.exe -B tools/java_outline.py --jar serverpack/mods/<file>.jar --outline <ClassNameOrPattern>
    python.exe -B tools/java_outline.py --jar serverpack/mods/<file>.jar --method <ClassName> <methodName>
"""

from __future__ import annotations

import argparse
import fnmatch
import os
import re
import shutil
import struct
import subprocess
import sys
import zipfile
from pathlib import Path
from typing import Any

MAX_METHOD_LINES = 120
MAX_STRINGS_PER_CLASS = 40
MAX_OUTLINE_CLASSES = 10

# Constant pool tags
CP_UTF8 = 1
CP_INTEGER = 3
CP_FLOAT = 4
CP_LONG = 5
CP_DOUBLE = 6
CP_CLASS = 7
CP_STRING = 8
CP_FIELDREF = 9
CP_METHODREF = 10
CP_INTERFACE_METHODREF = 11
CP_NAME_AND_TYPE = 12
CP_METHOD_HANDLE = 15
CP_METHOD_TYPE = 16
CP_DYNAMIC = 17
CP_INVOKE_DYNAMIC = 18
CP_MODULE = 19
CP_PACKAGE = 20

# Access flags
ACC_PUBLIC = 0x0001
ACC_PRIVATE = 0x0002
ACC_PROTECTED = 0x0004
ACC_STATIC = 0x0008
ACC_FINAL = 0x0010
ACC_SUPER_OR_SYNC = 0x0020
ACC_VOLATILE_OR_BRIDGE = 0x0040
ACC_TRANSIENT_OR_VARARGS = 0x0080
ACC_NATIVE = 0x0100
ACC_INTERFACE = 0x0200
ACC_ABSTRACT = 0x0400
ACC_SYNTHETIC = 0x1000
ACC_ANNOTATION = 0x2000
ACC_ENUM = 0x4000
ACC_RECORD = 0x10000  # synthetic marker from Record attribute

PRIMITIVE_MAP = {
    "B": "byte",
    "C": "char",
    "D": "double",
    "F": "float",
    "I": "int",
    "J": "long",
    "S": "short",
    "Z": "boolean",
    "V": "void",
}


def short_type(internal_name: str) -> str:
    """Shorten internal JVM class name `a/b/Foo` -> `Foo` (preserving outer$inner)."""
    if "/" in internal_name:
        return internal_name.rsplit("/", 1)[1]
    return internal_name


def decode_type(desc: str, pos: int = 0) -> tuple[str, int]:
    arrays = 0
    while pos < len(desc) and desc[pos] == "[":
        arrays += 1
        pos += 1
    if pos >= len(desc):
        return "?", pos
    ch = desc[pos]
    if ch in PRIMITIVE_MAP:
        base = PRIMITIVE_MAP[ch]
        pos += 1
    elif ch == "L":
        end = desc.find(";", pos + 1)
        if end == -1:
            return desc[pos:], len(desc)
        base = short_type(desc[pos + 1 : end])
        pos = end + 1
    else:
        base = ch
        pos += 1
    return base + ("[]" * arrays), pos


def decode_method_desc(desc: str) -> tuple[list[str], str]:
    if not desc.startswith("("):
        return [], desc
    pos = 1
    params: list[str] = []
    while pos < len(desc) and desc[pos] != ")":
        t, pos = decode_type(desc, pos)
        params.append(t)
    pos += 1  # skip ')'
    ret, _ = decode_type(desc, pos)
    return params, ret


def vis_prefix(flags: int) -> str:
    if flags & ACC_PUBLIC:
        return "+"
    if flags & ACC_PROTECTED:
        return "#"
    if flags & ACC_PRIVATE:
        return "-"
    return "~"


def mod_tokens(flags: int, is_field: bool = False) -> str:
    toks: list[str] = []
    if flags & ACC_STATIC:
        toks.append("static")
    if flags & ACC_FINAL:
        toks.append("final")
    if not is_field and (flags & ACC_ABSTRACT):
        toks.append("abstract")
    if not is_field and (flags & ACC_NATIVE):
        toks.append("native")
    return (" ".join(toks) + " ") if toks else ""


class ClassReader:
    """Zero-dependency pure-Python JVM `.class` binary parser."""

    def __init__(self, data: bytes) -> None:
        self.data = data
        self.pos = 0
        self.cp: list[Any] = [None]

    def u1(self) -> int:
        v = self.data[self.pos]
        self.pos += 1
        return v

    def u2(self) -> int:
        v = struct.unpack_from(">H", self.data, self.pos)[0]
        self.pos += 2
        return v

    def u4(self) -> int:
        v = struct.unpack_from(">I", self.data, self.pos)[0]
        self.pos += 4
        return v

    def skip(self, n: int) -> None:
        self.pos += n

    def cp_utf8(self, idx: int) -> str:
        if 0 < idx < len(self.cp):
            ent = self.cp[idx]
            if ent and ent[0] == CP_UTF8:
                return ent[1]
        return ""

    def cp_class(self, idx: int) -> str:
        if 0 < idx < len(self.cp):
            ent = self.cp[idx]
            if ent and ent[0] == CP_CLASS:
                return self.cp_utf8(ent[1])
        return ""

    def cp_const_value(self, idx: int) -> str | None:
        if not (0 < idx < len(self.cp)):
            return None
        ent = self.cp[idx]
        if not ent:
            return None
        tag = ent[0]
        if tag == CP_STRING:
            return repr(self.cp_utf8(ent[1]))
        if tag in (CP_INTEGER, CP_LONG):
            return str(ent[1])
        if tag in (CP_FLOAT, CP_DOUBLE):
            return f"{ent[1]:g}"
        return None

    def parse(self) -> dict[str, Any]:
        magic = self.u4()
        if magic != 0xCAFEBABE:
            raise ValueError(f"Not a JVM class file (magic={magic:#x})")
        minor = self.u2()
        major = self.u2()
        cp_count = self.u2()

        i = 1
        while i < cp_count:
            tag = self.u1()
            if tag == CP_UTF8:
                length = self.u2()
                raw = self.data[self.pos : self.pos + length]
                self.pos += length
                self.cp.append((tag, raw.decode("utf-8", errors="replace")))
            elif tag == CP_INTEGER:
                val = struct.unpack_from(">i", self.data, self.pos)[0]
                self.pos += 4
                self.cp.append((tag, val))
            elif tag == CP_FLOAT:
                val = struct.unpack_from(">f", self.data, self.pos)[0]
                self.pos += 4
                self.cp.append((tag, val))
            elif tag == CP_LONG:
                val = struct.unpack_from(">q", self.data, self.pos)[0]
                self.pos += 8
                self.cp.append((tag, val))
                self.cp.append(None)
                i += 1
            elif tag == CP_DOUBLE:
                val = struct.unpack_from(">d", self.data, self.pos)[0]
                self.pos += 8
                self.cp.append((tag, val))
                self.cp.append(None)
                i += 1
            elif tag in (CP_CLASS, CP_STRING, CP_METHOD_TYPE, CP_MODULE, CP_PACKAGE):
                self.cp.append((tag, self.u2()))
            elif tag in (CP_FIELDREF, CP_METHODREF, CP_INTERFACE_METHODREF, CP_NAME_AND_TYPE, CP_DYNAMIC, CP_INVOKE_DYNAMIC):
                self.cp.append((tag, self.u2(), self.u2()))
            elif tag == CP_METHOD_HANDLE:
                self.cp.append((tag, self.u1(), self.u2()))
            else:
                raise ValueError(f"Unknown constant pool tag {tag} at cp[{i}]")
            i += 1

        access_flags = self.u2()
        this_class = self.cp_class(self.u2())
        super_class = self.cp_class(self.u2())

        iface_count = self.u2()
        interfaces = [self.cp_class(self.u2()) for _ in range(iface_count)]

        fields_count = self.u2()
        fields = []
        for _ in range(fields_count):
            f_flags = self.u2()
            f_name = self.cp_utf8(self.u2())
            f_desc = self.cp_utf8(self.u2())
            attrs = self._read_attrs()
            const_val = None
            if "ConstantValue" in attrs and len(attrs["ConstantValue"]) == 2:
                cv_idx = struct.unpack(">H", attrs["ConstantValue"])[0]
                const_val = self.cp_const_value(cv_idx)
            fields.append(
                {
                    "flags": f_flags,
                    "name": f_name,
                    "desc": f_desc,
                    "const": const_val,
                }
            )

        methods_count = self.u2()
        methods = []
        for _ in range(methods_count):
            m_flags = self.u2()
            m_name = self.cp_utf8(self.u2())
            m_desc = self.cp_utf8(self.u2())
            attrs = self._read_attrs()
            methods.append(
                {
                    "flags": m_flags,
                    "name": m_name,
                    "desc": m_desc,
                    "has_code": "Code" in attrs,
                    "code_len": len(attrs["Code"]) if "Code" in attrs else 0,
                }
            )

        class_attrs = self._read_attrs()
        is_record = "Record" in class_attrs

        # Extract deduplicated string constants from CP_STRING entries
        strings: list[str] = []
        seen_str: set[str] = set()
        for ent in self.cp:
            if ent and ent[0] == CP_STRING:
                s = self.cp_utf8(ent[1])
                if s and s not in seen_str:
                    seen_str.add(s)
                    strings.append(s)

        return {
            "major": major,
            "minor": minor,
            "flags": access_flags | (ACC_RECORD if is_record else 0),
            "this": this_class,
            "super": super_class,
            "interfaces": interfaces,
            "fields": fields,
            "methods": methods,
            "strings": strings,
        }

    def _read_attrs(self) -> dict[str, bytes]:
        count = self.u2()
        out: dict[str, bytes] = {}
        for _ in range(count):
            name = self.cp_utf8(self.u2())
            length = self.u4()
            payload = self.data[self.pos : self.pos + length]
            self.pos += length
            out[name] = payload
        return out


def format_outline(info: dict[str, Any], include_synthetic: bool = False) -> str:
    flags = info["flags"]
    if flags & ACC_ANNOTATION:
        kind = "@interface"
    elif flags & ACC_INTERFACE:
        kind = "interface"
    elif flags & ACC_ENUM:
        kind = "enum"
    elif flags & ACC_RECORD:
        kind = "record"
    else:
        kind = "abstract class" if (flags & ACC_ABSTRACT) else "class"

    fqcn = info["this"].replace("/", ".")
    header = f"{kind} {fqcn}"
    sup = info["super"]
    if sup and sup not in ("java/lang/Object", "java/lang/Enum", "java/lang/Record"):
        header += f" extends {short_type(sup)}"
    if info["interfaces"]:
        ifaces = ", ".join(short_type(x) for x in info["interfaces"])
        header += f" implements {ifaces}"

    lines = [header]

    # Fields
    field_lines: list[str] = []
    for f in info["fields"]:
        if not include_synthetic and ((f["flags"] & ACC_SYNTHETIC) or f["name"].startswith("$")):
            continue
        fty, _ = decode_type(f["desc"])
        const_part = f" = {f['const']}" if f["const"] is not None else ""
        field_lines.append(f"  {vis_prefix(f['flags'])} {mod_tokens(f['flags'], True)}{fty} {f['name']}{const_part}")
    if field_lines:
        lines.append("  // fields")
        lines.extend(field_lines)

    # Methods
    method_lines: list[str] = []
    for m in info["methods"]:
        mname = m["name"]
        mflags = m["flags"]
        if not include_synthetic:
            if (mflags & ACC_SYNTHETIC) or (mflags & ACC_VOLATILE_OR_BRIDGE):
                continue
            if mname.startswith(("lambda$", "access$", "$")):
                continue
        params, ret = decode_method_desc(m["desc"])
        pstr = ", ".join(params)
        if mname == "<init>":
            sig = f"<init>({pstr})"
        elif mname == "<clinit>":
            sig = "<clinit>()"
        else:
            sig = f"{mname}({pstr}) -> {ret}"
        method_lines.append(f"  {vis_prefix(mflags)} {mod_tokens(mflags, False)}{sig}")
    if method_lines:
        lines.append("  // methods")
        lines.extend(method_lines)

    # Referenced string constants
    strs = info["strings"]
    if strs:
        shown = strs[:MAX_STRINGS_PER_CLASS]
        compact_strs = ", ".join(repr(s if len(s) <= 60 else s[:57] + "...") for s in shown)
        suffix = f" (+{len(strs) - len(shown)} more)" if len(strs) > len(shown) else ""
        lines.append(f"  // strings ({len(strs)}): {compact_strs}{suffix}")

    return "\n".join(lines)


def list_jar_classes(zf: zipfile.ZipFile) -> list[str]:
    classes = []
    for name in zf.namelist():
        if name.endswith(".class") and not name.endswith("module-info.class") and not name.endswith("package-info.class"):
            classes.append(name[:-6].replace("/", "."))
    classes.sort()
    return classes


def match_classes(all_classes: list[str], query: str, exact_first: bool = True) -> list[str]:
    if not query:
        return all_classes
    norm = query.removesuffix(".class").replace("/", ".")
    if exact_first:
        # 1. Exact FQCN match
        for c in all_classes:
            if c == norm:
                return [c]
        # 2. Exact simple name match
        simple_exact = [c for c in all_classes if c.rsplit(".", 1)[-1] == norm]
        if simple_exact:
            return simple_exact
    # 3. Glob match if wildcard present
    if any(ch in norm for ch in "*?[]"):
        low = norm.lower()
        return [c for c in all_classes if fnmatch.fnmatch(c.lower(), low) or fnmatch.fnmatch(c.rsplit(".", 1)[-1].lower(), low)]
    # 4. Case-insensitive substring match
    low = norm.lower()
    return [c for c in all_classes if low in c.lower()]


def find_javap() -> str | None:
    on_path = shutil.which("javap")
    if on_path:
        return on_path
    candidates: list[Path] = []
    java_home = os.environ.get("JAVA_HOME")
    if java_home:
        candidates.append(Path(java_home) / "bin" / "javap.exe")
    for root in (
        Path(r"C:\Program Files\Java"),
        Path(r"C:\Program Files\Eclipse Adoptium"),
        Path(r"C:\Program Files\Microsoft"),
        Path(r"C:\Program Files\Zulu"),
        Path("serverpack/jre"),
    ):
        if root.is_dir():
            for p in root.rglob("javap.exe"):
                candidates.append(p)

    # Prefer JDK 21+ (MC 1.21.1 targets Java 21)
    def score(p: Path) -> tuple[int, str]:
        s = str(p).lower()
        m = re.search(r"jdk[-_]?(\d+)", s)
        ver = int(m.group(1)) if m else 0
        return (ver, s)

    valid = [p for p in candidates if p.is_file()]
    if not valid:
        return None
    valid.sort(key=score, reverse=True)
    return str(valid[0])


def slice_method_javap(jar_path: Path, fqcn: str, method_name: str) -> str:
    javap = find_javap()
    if not javap:
        return f"[error] javap.exe not found on PATH or standard JDK directories; cannot disassemble {fqcn}#{method_name}"

    proc = subprocess.run(
        [javap, "-p", "-c", "-cp", str(jar_path), fqcn],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=30,
    )
    if proc.returncode != 0:
        err = (proc.stderr or proc.stdout).strip()
        return f"[error] javap failed ({proc.returncode}): {err}"

    raw_lines = proc.stdout.splitlines()
    # Split into blocks by top-level 2-space indented member headers
    blocks: list[list[str]] = []
    cur: list[str] = []
    for line in raw_lines:
        if line.startswith("  ") and not line.startswith("    ") and line.strip():
            if cur:
                blocks.append(cur)
            cur = [line]
        elif cur:
            if line == "}":
                blocks.append(cur)
                cur = []
            else:
                cur.append(line)
    if cur:
        blocks.append(cur)

    simple_cls = fqcn.rsplit(".", 1)[-1]
    target_names = {method_name}
    if method_name == "<init>":
        target_names.add(simple_cls)
        target_names.add(fqcn)

    matched: list[list[str]] = []
    for blk in blocks:
        hdr = blk[0]
        # Match ` methodName(` or ` ClassName(` for constructor, or `static {};` for <clinit>
        if method_name == "<clinit>" and hdr.strip().startswith("static {"):
            matched.append(blk)
            continue
        for tn in target_names:
            if re.search(rf"(?:^|[\s.]){re.escape(tn)}\s*\(", hdr):
                matched.append(blk)
                break

    if not matched:
        avail = [b[0].strip() for b in blocks if "(" in b[0] or b[0].strip().startswith("static {")]
        sample = "; ".join(avail[:12])
        return f"[not found] {fqcn}#{method_name} (available: {sample})"

    out_lines: list[str] = [f"// {fqcn}#{method_name} ({len(matched)} overload(s))"]
    for blk in matched:
        # Strip trailing empty lines in block
        while blk and not blk[-1].strip():
            blk.pop()
        out_lines.extend(blk)

    if len(out_lines) > MAX_METHOD_LINES:
        extra = len(out_lines) - MAX_METHOD_LINES
        out_lines = out_lines[:MAX_METHOD_LINES]
        out_lines.append(f"... (truncated at {MAX_METHOD_LINES} lines; +{extra} more lines)")

    return "\n".join(out_lines)


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(
        description="Token-saving Java JAR inspector (--list / --outline / --method)."
    )
    parser.add_argument("--jar", required=True, help="Path to target .jar file")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--list", nargs="?", const="", metavar="PATTERN", help="List matching class names")
    mode.add_argument("--outline", metavar="CLASS_OR_PATTERN", help="Pure-Python concise class outline")
    mode.add_argument("--method", nargs=2, metavar=("CLASS", "METHOD"), help="Slice single method bytecode (<=120 lines)")
    parser.add_argument("--include-synthetic", action="store_true", help="Include synthetic/lambda members in --outline")
    args = parser.parse_args(argv)

    jar_path = Path(args.jar)
    if not jar_path.is_file():
        print(f"java_outline: JAR not found: {jar_path}", file=sys.stderr)
        return 2

    try:
        zf = zipfile.ZipFile(jar_path, "r")
    except zipfile.BadZipFile as exc:
        print(f"java_outline: invalid JAR {jar_path}: {exc}", file=sys.stderr)
        return 2

    with zf:
        all_classes = list_jar_classes(zf)

        if args.list is not None:
            matched = match_classes(all_classes, args.list, exact_first=False)
            print(f"# {jar_path.name}: {len(matched)}/{len(all_classes)} classes" + (f" matching '{args.list}'" if args.list else ""))
            for c in matched:
                print(c)
            return 0

        if args.outline is not None:
            matched = match_classes(all_classes, args.outline)
            if not matched:
                print(f"java_outline: no class matching '{args.outline}' in {jar_path.name}", file=sys.stderr)
                return 1
            shown = matched[:MAX_OUTLINE_CLASSES]
            for idx, fqcn in enumerate(shown):
                if idx > 0:
                    print()
                entry = fqcn.replace(".", "/") + ".class"
                info = ClassReader(zf.read(entry)).parse()
                print(format_outline(info, include_synthetic=args.include_synthetic))
            if len(matched) > len(shown):
                print(f"\n# ... ({len(matched) - len(shown)} more classes matched '{args.outline}'; narrow pattern)")
            return 0

        if args.method is not None:
            cls_query, method_name = args.method
            matched = match_classes(all_classes, cls_query)
            if not matched:
                print(f"java_outline: no class matching '{cls_query}' in {jar_path.name}", file=sys.stderr)
                return 1
            if len(matched) > 1:
                print(f"# matched {len(matched)} classes for '{cls_query}', using first: {matched[0]}")
            print(slice_method_javap(jar_path, matched[0], method_name))
            return 0

    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
