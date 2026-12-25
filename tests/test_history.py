"""Snapshots: nothing gets lost, and only the pipeline's own folders are touched."""
import os, subprocess, sys, tempfile, unittest
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from pipeline import history


class History(unittest.TestCase):
    def setUp(self):
        t = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.addCleanup(t.cleanup)
        self.top = Path(t.name).resolve() / "game"
        (self.top / "port/src").mkdir(parents=True)
        (self.top / "source").mkdir()
        (self.top / "port/src/a.rs").write_bytes(b"one\r\ntwo\n")
        (self.top / "source/a.c").write_bytes(b"int a;\r\n")
        (self.top / "notes.md").write_bytes(b"mine\n")

    def test_a_failed_try_is_taken_back_and_kept(self):
        history.enable(self.top)
        (self.top / "port/src/a.rs").write_bytes(b"broken")
        (self.top / "port/src/new.rs").write_bytes(b"new")
        (self.top / "source/a.c").unlink()
        (self.top / "notes.md").write_bytes(b"changed by a person\n")
        self.assertEqual(sorted(history.take_back(self.top / "port", "src-a-c-001", ["port", "source"])), ["port/src/a.rs", "port/src/new.rs", "source/a.c"])
        self.assertEqual((self.top / "port/src/a.rs").read_bytes(), b"one\r\ntwo\n")  # every byte, line ends too
        self.assertEqual((self.top / "source/a.c").read_bytes(), b"int a;\r\n")
        self.assertFalse((self.top / "port/src/new.rs").exists())
        self.assertEqual((self.top / "notes.md").read_bytes(), b"changed by a person\n")
        self.assertEqual(history._git(self.top, "show", "refs/tries/src-a-c-001/1:port/src/new.rs"), "new")
        self.assertEqual(history.take_back(self.top, "x", ["port"]), [])

    def test_snapshots(self):
        history.enable(self.top)
        self.assertIsNone(history.snapshot(self.top, "nothing new"))
        (self.top / "port/src/a.rs").write_bytes(b"better")
        self.assertTrue(history.snapshot(self.top / "port", 'Done: "a"\nand more'))
        self.assertIn('Done: "a"', history.show(self.top))
        self.assertIn("already", history.enable(self.top))

    def test_a_start_that_was_interrupted(self):
        history._git(self.top, "init", "-q")
        history._git(self.top, "config", "--local", history.MARK, "true")
        lock = self.top / ".git/index.lock"
        lock.touch()
        os.utime(lock, (1, 1))
        self.assertIn("Start of the history", history.enable(self.top))

    def test_never_in_a_repository_of_somebody_else(self):
        subprocess.run(["git", "init", "-q", str(self.top)], check=True)
        with self.assertRaises(ValueError):
            history.enable(self.top)
        self.assertIsNone(history.snapshot(self.top, "no"))
        with self.assertRaises(ValueError):
            history.enable(self.top / "port")
        self.assertFalse((self.top / ".gitignore").exists())


if __name__ == "__main__":
    unittest.main()
