"""List lexical KubeJS call candidates without evaluating scripts."""

import argparse
import re
from collections import Counter
from pathlib import Path


FOLDERS = ("startup_scripts", "server_scripts", "client_scripts")
LIMIT = 40
SKIP = re.compile(
    r"//[^\n]*|/\*[\s\S]*?(?:\*/|\Z)|"
    r"""'(?:\\[\s\S]|[^'\\\n])*'|"(?:\\[\s\S]|[^"\\\n])*"|"""
    r"`(?:\\[\s\S]|[^`\\])*`"
)
IDENT = r"[a-zA-Z_$][\w$]*"
CALL = re.compile(rf"({IDENT}(?:\s*\??\.\s*{IDENT})*)\s*(?:\?\.)?\(")
STAGE = re.compile(r"(?:add|remove|has|get|set|clear|is)\w*Stages?$")
CORE_EVENTS = set(
    "Block Client Entity Fluid Item Level Native Network Player RecipeViewer "
    "Server Startup Worldgen".split()
)


def categories(name):
    *owners, method = name.split(".")
    owner = owners[-1] if owners else ""
    if owner.endswith("Events") or method == "onEvent":
        yield "event"
    if owner == "Java" or method == "java":
        yield "java"
    if method in {"schedule", "scheduleInTicks", "scheduleRepeatingInTicks", "scheduleInMillis"}:
        yield "schedule"
    if owner.lower() in {"stage", "stages"} or STAGE.fullmatch(method):
        yield "stage"
    if (owner.endswith("JS") or "recipes" in owners[:-1]
            or (owner.endswith("Events") and owner[:-6] not in CORE_EVENTS)):
        yield "addon"


def calls(path, *, include_dotted=False):
    source = path.read_text(encoding="utf-8-sig")
    code = SKIP.sub(lambda m: " " + "\n" * m[0].count("\n"), source)
    line, start = 1, 0
    for match in CALL.finditer(code):
        line += code.count("\n", start, match.start())
        start = match.start()
        name = re.sub(r"[\s?]", "", match[1])
        kinds = tuple(categories(name))
        if kinds or (include_dotted and "." in name):
            yield line, name, kinds


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("--focus", help="case-insensitive call name substring")
    args = parser.parse_args()
    if not any((args.root / folder).is_dir() for folder in FOLDERS):
        parser.error("expected a KubeJS root containing script folders")

    print("Candidates only; categories overlap. Addons inferred from *JS, non-core "
          "*Events and recipes.<namespace>. No alias or dynamic resolution. "
          "Regex literals and templates may cause false hits or misses.")
    hits = 0
    for folder in FOLDERS:
        files = sorted(p for p in (args.root / folder).rglob("*.js") if p.is_file())
        counts = Counter()
        names = Counter()
        for path in files:
            for line, name, kinds in calls(path, include_dotted=bool(args.focus)):
                if args.focus:
                    if args.focus.casefold() in name.casefold():
                        hits += 1
                        if hits <= LIMIT:
                            print(f"{path.relative_to(args.root).as_posix()}:{line} {name}")
                else:
                    counts.update(kinds)
                    names[name] += 1
        if not args.focus:
            totals = " ".join(f"{k}={counts[k]}" for k in "event java schedule stage addon".split())
            print(f"{folder} js={len(files)} {totals}")
            if names:
                print("  " + ", ".join(f"{n} x{c}" for n, c in names.most_common(5)))
    if args.focus:
        print(f"matches={hits} shown={min(LIMIT, hits)}")


if __name__ == "__main__":
    main()
