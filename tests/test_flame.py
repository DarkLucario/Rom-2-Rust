"""The flame graphs: the widths are real time, what several programs move is counted once, and measuring never changes what a command does."""
import json
import os
import sys
import tempfile
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from unittest import mock

BASE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(BASE))
from pipeline import common, flame, leash

WRITER = "import sys,time\nopen(sys.argv[1],'wb').write(bytes(30<<20))\ntime.sleep(1)"
PART = f"import sys,time; sys.path.insert(0,{str(BASE)!r})\nfrom pathlib import Path\nfrom pipeline import common\nend=time.time()+1.5\nwhile time.time()<end: common.digest(Path(sys.argv[1]))"


@unittest.skipUnless(os.name == "nt", "only measured on Windows")
class Flame(unittest.TestCase):
    def setUp(self):
        t = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.addCleanup(t.cleanup)
        self.t = Path(t.name)
        self.work = self.t / "cards"
        (self.work / ".rom2rust").mkdir(parents=True)

    def measured(self, main, folder=None):
        code = flame.command(main, "work", [str(folder or self.work)], self.t / "output")
        store = self.work / ".rom2rust/flame"
        self.assertEqual(sorted(p.name for p in store.iterdir() if p.name.startswith("now-")), [])
        self.assertIsNone(leash.RECORDER)
        total = json.loads((store / "total.json").read_text("utf-8"))
        return code, *({tuple(k): v for k, v in total[x]} for x in ("time", "moved")), json.loads((store / "flame.js").read_text("utf-8")[6:-2])

    def test_a_command_with_helpers_and_programs(self):
        def main(action, args):
            with ThreadPoolExecutor(2) as pool:
                list(pool.map(lambda i: leash.run([sys.executable, "-I", "-c", WRITER, str(self.t / str(i))]), range(2)))
            leash.run([sys.executable, "-I", "-c", PART, str(self.t / "0")])
            return 7
        began = time.monotonic()
        code, seconds, moved, page = self.measured(main)
        took = time.monotonic() - began
        self.assertEqual(code, 7)
        self.assertAlmostEqual(sum(seconds.values()), took, delta=.8)  # two at the same time do not count twice
        self.assertGreater(sum(v for k, v in seconds.items() if k[-1].startswith("python")), .4, seconds)  # what waits in this file, not in the pipeline's, has a share too
        inside = [k for k in seconds if "common: digest" in k]
        self.assertTrue(inside, seconds)  # the other process told what it did itself
        self.assertEqual(inside[0][0], "rom2rust work")
        self.assertGreaterEqual(sum(v[1] for v in moved.values()), 60 << 20)
        self.assertLess(sum(v[1] for v in moved.values()), 70 << 20)
        self.assertGreater(sum(v[0] for k, v in moved.items() if "common: digest" in k), 30 << 20)
        self.assertEqual(page["commands"], 1)
        self.assertAlmostEqual(page["time"][2], sum(seconds.values()), delta=.1)
        self.assertEqual((self.work / ".rom2rust/flame/.gitignore").read_text(), "*\n")

    def test_sums_go_on_and_an_error_stays_an_error(self):
        def wrong(action, args):
            time.sleep(.3)
            raise ValueError("as before")
        with self.assertRaisesRegex(ValueError, "as before"):
            self.measured(wrong)
        _, seconds, _, page = self.measured(lambda *a: time.sleep(.3))
        self.assertEqual(page["commands"], 2)
        self.assertGreater(sum(seconds.values()), .4)

    def test_what_a_closed_command_left_still_counts(self):
        left = self.work / ".rom2rust/flame/now-1-1"
        left.mkdir(parents=True)
        (left / "0.log").write_text("")
        (left / "sums.json").write_text(json.dumps({"since": "2026-01-01", "commands": 1, "time": [[["rom2rust run"], 5]], "moved": []}))
        _, seconds, _, page = self.measured(lambda *a: 0)
        self.assertEqual((seconds[("rom2rust run",)], page["commands"], page["since"]), (5, 2, "2026-01-01"))

    def test_when_measuring_fails_the_command_still_runs(self):
        with mock.patch.object(flame, "Recorder", side_effect=OSError):
            self.assertEqual(flame.command(lambda *a: 3, "work", [str(self.work)], self.t / "output"), 3)

    def test_the_numbers_go_to_the_project_next_door(self):
        port = self.t / "port"
        port.mkdir()
        (port / "Cargo.toml").write_text("")
        (self.work / ".rom2rust/cards.json").write_text(json.dumps({"root": str(self.t / "source")}))
        store, places = flame._project([str(port)], self.t / "output")
        self.assertEqual(store, self.work.resolve() / ".rom2rust/flame")
        self.assertIn(port.resolve(), places)
        self.assertEqual(flame._project(["5"], self.t / "output")[0], self.t / "output/flame")


class Sums(unittest.TestCase):
    def test_every_moment_is_shared(self):
        with tempfile.TemporaryDirectory() as t:
            r = flame.RATE
            a = [{"s": ["a"]}, {"s": ["a", "x"]}, {"s": ["a", "y"]}, [0, [0], []], [r, [0, 1], []], [2 * r, [1, 2], []], [3 * r, [], [0]], [4 * r, None, None]]
            b = [{"s": ["a", "y", "z"]}, [2 * r, [0], []], [3 * r, None, None]]
            for name, lines in (("0", a), ("0-1", b)):
                Path(t, name + ".log").write_text("".join(json.dumps(x) + "\n" for x in lines))
            s = flame.Sums(Path(t))
            s.add(True)
        self.assertEqual(s.time, {("a",): 1, ("a", "x"): 1.5, ("a", "y", "z"): .5, ("a", flame.WAIT): 1})  # who waits for another gets nothing

    def test_the_hours_that_the_pc_slept_do_not_count(self):
        with tempfile.TemporaryDirectory() as t:
            Path(t, "0.log").write_text('{"s":["a"]}\n[0,[0],[]]\n[720000,[0],[]]\n[720020,null,null]\n')
            s = flame.Sums(Path(t))
            s.add(True)
        self.assertAlmostEqual(s.time[("a",)], flame.ALIVE / flame.RATE + 1)

    def test_too_many_places_are_put_together(self):
        with mock.patch.object(flame, "KEEP", 8):
            sums = flame._fewer({("a", str(i)): i for i in range(1, 21)}, lambda v: v)
        self.assertLessEqual(len(sums), 8)
        self.assertEqual(sum(sums.values()), 210)

    def test_the_graph(self):
        tree = flame.tree({("rom2rust run", "batch: build", "cargo test", "rustc port"): 90.0, ("rom2rust run", "batch: build", "cargo test", "rustc port", "link"): 10.0, ("rom2rust run", "tiny"): .001}, flame._kind)
        run = tree[3][0]
        self.assertEqual((tree[2], run[0], run[1], len(run[3])), (100, "rom2rust run", "p", 1))
        cargo = run[3][0][3][0]
        self.assertEqual((cargo[0], cargo[1], cargo[3][0][3][0][:3]), ("cargo test", "b", ["link", "b", 10]))
        self.assertEqual(flame._builds({("x", "cargo test", "rustc a"): 1, ("y", "z", "cargo test", "rustc a"): 2, ("x",): 4}), {("cargo test", "rustc a"): 3})


class Drive(unittest.TestCase):
    def test_files_of_cargo_go_by_their_crate(self):
        with tempfile.TemporaryDirectory() as t:
            deps = Path(t, "port/target/debug/deps")
            deps.mkdir(parents=True)
            Path(t, "port/target/CACHEDIR.TAG").write_bytes(b"")
            Path(t, "port/a.txt").write_bytes(bytes(10))
            (deps / "libserde-0123456789abcdef.rlib").write_bytes(bytes(100))
            (deps / "original_src_a_001-0123456789abcdef.exe").write_bytes(bytes(3 << 20))
            os.link(deps / "original_src_a_001-0123456789abcdef.exe", deps.parent / "port.exe")
            sizes = flame.disk([Path(t, "port"), deps])
        self.assertEqual(sum(sizes.values()), (3 << 20) + 110)  # two names of one file, and a folder inside another, count once
        self.assertEqual({k[1:]: v for k, v in sizes.items()}[("target", "debug", "deps", "serde", ".rlib")], 100)

    def test_names_of_programs(self):
        for image, command, name in ((r"C:\x\rustc.exe", 'rustc --crate-name port --edition=2021', "rustc port"), (r"C:\x\rustc.exe", "rustc --crate-name original_src_a", "rustc card tests"),
                                     (r"C:\x\cargo.exe", r'"C:\x\cargo.exe" test --no-run', "cargo test"), (r"C:\p\target\debug\deps\original_a-0123456789abcdef.exe", "", "run card tests"),
                                     (r"C:\p\target\play\examples\swarm.exe", "", "run swarm"), (r"C:\x\clang.exe", "", "clang")):
            self.assertEqual(flame.program(image, command), name)

    def test_the_steps_of_the_compiler(self):
        said = "time:   2.000; rss:  1MB ->  2MB ( +1MB)\ttype_check_crate\ntime:   1.000; rss:  1MB ->  2MB ( +1MB)\tmisc_checking_1\ntime:   5.000; rss: 1MB -> 2MB ( +1MB)\ttotal\ntime:   1.000; rss: 1MB -> 2MB ( +1MB)\trun_linker\n"
        self.assertEqual(flame.steps(said), {"checking types": .75})
        self.assertEqual(flame.steps("nothing"), {})

    def test_every_page_with_progress_has_the_graphs(self):
        self.assertIn(b"<!--FLAME-->", (BASE / "pipeline/progress.html").read_bytes())
        self.assertIn(b"window.flame", flame.page())
        self.assertNotIn(b"</script", (BASE / "pipeline/flame_draw.js").read_bytes())


if __name__ == "__main__":
    unittest.main()
