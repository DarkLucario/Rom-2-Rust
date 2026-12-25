"""The last step: events are played, a crash stays by itself, a known one is only listed, and what cannot be done is never called passed."""
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from pipeline import events, qa, swarm

# A program that has eight events: 3 crashes, 5 crashes only in round 1, 6 never ends, 7 needs more time.
PLAY = r'''
import sys
if sys.argv[2] == "list":
    for i in range(8): print(i, f"talk Town{i}")
    for i in range(8): print(f"piece P{i}")
    print("missing gLost"); sys.exit()
seed, round_, first, last = map(int, sys.argv[2:6])
for i in range(first, last):
    print("event", i, f"talk Town{i}")
    if i == 3 or i == 5 and round_ == 1:
        print("the game panicked at src/town.rs:%d:5:" % i); print("bad"); sys.exit(1)
    if i == 6 or i == 7 and len(sys.argv) < 7: print(f"stuck {i} itself at P6")
    else: print("ran", f"P{i}")
print("end")
'''


class Qa(unittest.TestCase):
    def setUp(self):
        t = tempfile.TemporaryDirectory()
        self.addCleanup(t.cleanup)
        self.at = Path(t.name)
        (self.at / "play.py").write_text(PLAY, "utf-8")
        self.enterContext(mock.patch.object(events, "_run", lambda exe, *a: subprocess.run(
            [sys.executable, str(self.at / "play.py"), "events", *map(str, a)], capture_output=True, text=True).stdout.replace("\r", "")))
        self.enterContext(mock.patch.object(swarm, "build", lambda p: (self.at / "play.exe", "")))
        self.enterContext(mock.patch.object(swarm, "look", lambda *a, **k: ("3 games of 10 frames: 3 fine.", True)))

    def test_events_go_on_after_a_crash(self):
        _, facts = events.look(self.at, 2, 1, 2, 4)
        self.assertEqual(facts["ran"], 6)  # 5 only in round 0, and 7 only with more time
        self.assertEqual(facts["never ran"], ["P3", "P6"])
        self.assertEqual(sorted((c["event"], c["round"]) for c in facts["crashes"]), [("talk Town3", 0), ("talk Town3", 1), ("talk Town5", 1)])
        self.assertEqual(facts["never ended"], {"6 talk Town6": "itself at P6"})

    def test_the_report(self):
        (self.at / "qa.json").write_text(json.dumps({"rounds": 2, "known": [{"place": "Town3", "why": "no way in"}]}), "utf-8")
        text, fine = qa.look(self.at)
        report = (self.at / "QA.md").read_text("utf-8")
        self.assertFalse(fine)
        self.assertIn("gLost", report)
        self.assertIn("Pictures: not done", report)
        self.assertIn("Random play: passed", report)
        self.assertIn("Every event: NOT passed", report)
        self.assertIn("1 x `town.rs:5", report)
        self.assertIn("2 x no way in", report)
        self.assertIn("- 6 talk Town6: itself at P6", report)
        self.assertNotRegex(report, r"- \d+ x `town.rs:3")

    def test_fewer_same_pictures_is_a_step_back(self):
        for best, ok in ((0, False), (2, True), (3, False)):
            wants = {"rom": "x.gba", "frames": 3, "lag": 1, "same": best}
            (self.at / "x.gba").write_text("")

            def output(cmd, *a):
                self.frames(Path(cmd[cmd.index("--out") + 1]), "zabc")
                return mock.Mock(stdout="")

            def run(cmd, **k):
                self.frames(Path(cmd[1]), "abX")
                return mock.Mock(stdout="")
            with mock.patch.object(qa.leash, "output", output), mock.patch.object(qa.leash, "run", run), mock.patch.dict(qa.common.EMULATORS, {".gba": self.at / "play.py"}):
                passed, said = qa.pictures(self.at, Path("play.exe"), wants)
            self.assertEqual(passed, ok, said)
            self.assertIn("2 of 3 pictures are the same. Different: 3", said)

    def test_the_pictures_of_every_console_are_compared(self):
        for ending, columns in ((".gba", "keys picture"), (".nds", "keys touch top bottom"), (".iso", "keys stick picture"), (".cci", "keys touch stick picture"), (".chd", "keys stick rstick picture")):
            (self.at / ("x" + ending)).write_text("")

            def play(folder, last):
                folder.mkdir(parents=True)
                names = columns.split()
                (folder / "frames.tsv").write_text("\n".join(["frame\t" + "\t".join(names), "1" + "\t0" * len(names), "2" + "\t0" * (len(names) - 1) + "\t" + last, ""]), "utf-8")
                return mock.Mock(stdout="")
            for last, said_same in (("0", 2), ("f", 1)):  # the buttons, touch and stick are always the same
                with self.subTest(ending, last=last), mock.patch.dict(qa.common.EMULATORS, {ending: self.at / "play.py"}), \
                        mock.patch.object(qa.leash, "output", lambda cmd, *a: play(Path(cmd[cmd.index("--out") + 1]), "0")), \
                        mock.patch.object(qa.leash, "run", lambda cmd, **k: play(Path(cmd[1]), last)):
                    self.assertIn(f"{said_same} of 2 pictures are the same", qa.pictures(self.at, Path("play.exe"), {"rom": "x" + ending, "frames": 2})[1])

    def test_a_console_can_get_its_bios(self):
        (self.at / "x.chd").write_text("")
        for more, want in (({}, 0), ({"bios": "b.bin"}, 1)):
            with mock.patch.dict(qa.common.EMULATORS, {".chd": self.at / "play.py"}), mock.patch.object(qa.leash, "output", side_effect=RuntimeError) as output, self.assertRaises(RuntimeError):
                qa.pictures(self.at, Path("play.exe"), {"rom": "x.chd", **more})
            cmd = output.call_args[0][0]
            self.assertEqual(cmd.count("--bios"), want)
            if want:
                self.assertEqual(cmd[cmd.index("--bios") + 1], str(self.at / "b.bin"))

    @staticmethod
    def frames(folder, pictures):
        folder.mkdir(parents=True)
        (folder / "frames.tsv").write_text("n\tx\tpicture\n" + "".join(f"{i}\t0\t{x}\n" for i, x in enumerate(pictures)), "utf-8")


if __name__ == "__main__":
    unittest.main()
