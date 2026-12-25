"""What clang lists of a file, without the values of long tables: every line and file must stay as it was, wherever the pieces are cut."""
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from pipeline import common, compare

HEAD = """#define WIDE(n) ((n) > 7 ? 4 : (n) > 3 ? 3 : 2)
struct Pack { unsigned a:WIDE(9); unsigned b:WIDE(5); unsigned c:WIDE(1); int plain[WIDE(9)]; };
"""
TABLE = '#include "values.h"\nstatic const int sEnd = 5;\n'
VALUES = "static const struct { int a; short b[2]; } sLong[] = {\n" + "".join(f"  [{i}] = {{ .a = WIDE({i}), .b = {{{i}, 2}} }},\n" for i in range(60)) + "};\n"
MAIN = '#include "head.h"\n#include "table.h"\nint gAfter;\nint Use(int i) { return sLong[i].a + sEnd + gAfter; }\nstatic int sShort[2] = {1, 2};\nint Last(struct Pack *p) { return p->b + sShort[1]; }\n'


class Listing(unittest.TestCase):
    def test_places_and_types_stay_the_same(self):
        top = Path(self.enterContext(tempfile.TemporaryDirectory()))
        for name, text in (("head.h", HEAD), ("table.h", TABLE), ("values.h", VALUES), ("main.c", MAIN)):
            (top / name).write_text(text, "utf-8", newline="\n")
        cmd = [str(common.clang()), "--target=x86_64-pc-windows-gnu", "-fsyntax-only", "-Xclang", "-ast-dump=json", str(top / "main.c")]
        for source in ("main.c", "main.i"):  # a file that was prepared first says its places in another way
            if source == "main.i":
                subprocess.run([cmd[0], cmd[1], "-E", str(top / "main.c"), "-o", str(top / source)], check=True)
            whole = subprocess.run([*cmd[:-1], str(top / source)], capture_output=True, check=True).stdout
            blocks = lambda n: (whole[i:i + n] for i in range(0, len(whole), n))
            self.assertEqual(b"".join(compare.lean(blocks(1 << 20))).count(b"LeftOut"), 0 if len(whole) < compare.LONG_TABLE else 4)
            with mock.patch.object(compare, "LONG_TABLE", 1500):
                short = {b"".join(compare.lean(blocks(n))) for n in (1 << 22, 100_003, 9_001, 1_777, 613)}
            self.assertEqual(len(short), 1, "the size of the pieces makes a difference")
            text = short.pop()
            self.assertLess(len(text), len(whole) / 3)
            a, b = (compare.Source(json.loads(x), top / "main.c", top) for x in (whole, text))
            for what in ("bodies", "protos", "globals", "named", "typedefs", "records"):
                self.assertEqual(list(getattr(a, what)), list(getattr(b, what)), what)
            self.assertEqual(list(a.unnamed), list(b.unnamed))
            for name in a.named:
                self.assertEqual([compare._at(x) for x in a.named[name]], [compare._at(x) for x in b.named[name]], name)
            for name in a.bodies:
                self.assertEqual(a.bodies[name], b.bodies[name], name)
                self.assertTrue(b.here(name))

    def test_errors_are_shown(self):
        top = Path(self.enterContext(tempfile.TemporaryDirectory()))
        (top / "bad.c").write_text("int f(void) { return nothing; }\n", "utf-8")
        with self.assertRaisesRegex(RuntimeError, "undeclared identifier 'nothing'"):
            compare.listing([common.clang(), "-fsyntax-only", "-Xclang", "-ast-dump=json", top / "bad.c"], top, top)


if __name__ == "__main__":
    unittest.main()
