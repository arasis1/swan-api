"""Read tab-indented FTB Quests SNBT. Report declared dependencies, not playability."""
from collections import Counter
from pathlib import Path
import re
import argparse
from graphlib import TopologicalSorter

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("chapters", type=Path)
parser.add_argument("--focus", action="append", default=[], metavar="QUEST_ID")
mode = parser.add_mutually_exclusive_group()
mode.add_argument("--edges", action="store_true")
mode.add_argument("--nodes", action="store_true")
args = parser.parse_args()
root = args.chapters
chap, deps, rule, minimum, flags = {}, {}, {}, {}, {}
for path in sorted(root.glob("*.snbt")):
    text = path.read_text(encoding="utf-8")
    body = text.split("\n\tquests: [\n")[1].split("\n\t]")[0]
    blocks = re.findall(r"(?ms)^\t\t\{\n(.*?)^\t\t\}$", body)
    assert len(blocks) == len(re.findall(r"(?m)^\t{3}id: ", body)) > 0, path
    for block in blocks:
        def field(name, default=""):
            values = re.findall(r"(?m)^\t{3}" + name + r": (.*)$", block)
            assert len(values) <= 1
            return values[0].strip('"') if values else default

        q = field("id")
        assert re.fullmatch("[A-F0-9]{16}", q) and q not in chap
        chap[q] = path.stem
        arrays = re.findall(r"(?m)^\t{3}dependencies: \[([^\]]*)\]", block)
        assert len(arrays) == int(bool(field("dependencies")))
        ids = arrays[0] if arrays else ""
        deps[q] = re.findall(r'"([A-F0-9]{16})"', ids)
        assert not re.sub(r'"[A-F0-9]{16}"|\s', "", ids)
        assert len(set(deps[q])) == len(deps[q])
        rule[q] = field("dependency_requirement", "all_completed")
        minimum[q] = int(field("min_required_dependencies", "0"))
        flags[q] = [k for k in ("optional", "can_repeat") if field(k) == "true"]
        if field("progression_mode") == "linear":
            flags[q].append("linear")

edges = [(p, q) for q in chap for p in deps[q]]
cross = Counter((chap.get(p, "?"), chap[q]) for p, q in edges if chap.get(p) != chap[q])
assert set(deps) == set(chap) and all(p in chap for p, q in edges)
if not chap:
    parser.error("No matching chapter files")
# Conservative completed prerequisites. Started-only conditions do not imply completion.
ancestors, required = {}, {}
for q in TopologicalSorter(deps).static_order():
    parents = deps[q]
    ancestors[q] = set(parents).union(*(ancestors[p] for p in parents))
    k = minimum[q] or (1 if rule[q].startswith("one_") else len(parents))
    required[q] = set()
    if parents and rule[q].endswith("_completed"):
        assert 1 <= k <= len(parents)
        hits = Counter(a for p in parents for a in required[p] | {p})
        required[q] = {a for a, n in hits.items() if n > len(parents) - k}

if __name__ == "__main__":
    if args.nodes:
        print("chapter", "id", "flags", "ancestors", "required_count", sep="\t")
        for q in chap:
            print(chap[q], q, ",".join(flags[q]), len(ancestors[q]), len(required[q]), sep="\t")
    elif args.edges:
        print("from_chapter", "from_id", "to_chapter", "to_id", "rule", "minimum", sep="\t")
        for p, q in edges:
            print(chap.get(p, "?"), p, chap[q], q, rule[q], minimum[q], sep="\t")
    else:
        print("chapters", len(set(chap.values())), "quests", len(chap), "edges", len(edges),
              "chapter_pairs", len(cross), "cross_edges", sum(cross.values()))
        for q in args.focus:
            if q not in chap:
                parser.error(f"Unknown quest ID {q}")
            print(q, len(ancestors[q]), len(required[q]), Counter(chap[p] for p in required[q]))
        for c in sorted(set(chap.values())):
            qs = [q for q in chap if chap[q] == c]
            print(c, len(qs), sum(not deps[q] for q in qs),
                  sum(len(deps[q]) for q in qs), sum("optional" in flags[q] for q in qs),
                  [(a,n) for (a,b),n in cross.items() if b == c])
