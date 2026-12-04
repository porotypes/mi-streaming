"""Create a temporary test-only receiver overlay, failing if its source base drifted."""
from pathlib import Path
import sys

src, out = map(Path, sys.argv[1:])
out.mkdir(exist_ok=True, parents=True)


def build(name, replacements):
    text = (src / name).read_text()
    for old, new in replacements:
        if text.count(old) != 1:
            raise ValueError(f"baseline no longer matches {name}: {old!r}")
        text = text.replace(old, new)
    (out / name).write_text(text)


build("Wire.java", [
    ("boolean oddParity()", "boolean weightedParity() { return parity() && index == count + 2; }\n        boolean oddParity()"),
    ("boolean odd = count >= 2 && index == count + 1;",
     "boolean odd = count >= 2 && (index == count + 1 || index == count + 2);"),
])
build("VideoAssembler.java", [
    ("final byte[][] parities = new byte[2][];", "final byte[][] parities = new byte[3][];"),
    ("int stripe = p.oddParity() ? 1 : 0;", "int stripe = p.weightedParity() ? 2 : p.oddParity() ? 1 : 0;"),
    ("if (a.received == a.seen.length - 1) recover(a, 0);",
     """if (a.received == a.seen.length - 1) recover(a, 0);
            if (a.parities[2] != null && a.received < a.seen.length) {
                int restored = WeightedParity.repair(a.data, a.seen, a.parities[0], a.parities[2]);
                a.received += restored;
                if (restored != 0) a.repaired = true;
            }"""),
])
