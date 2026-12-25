"""Makes a new game project, tests it, and builds its APK. Nothing is installed on a device."""
import re
import subprocess
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from pipeline import game


class Game(unittest.TestCase):
    def test_a_folder_with_files_is_left_alone(self):
        with tempfile.TemporaryDirectory() as t:
            (Path(t) / "mine.txt").write_text("x")
            with self.assertRaises(ValueError):
                game.create(Path(t))
            self.assertEqual([p.name for p in Path(t).iterdir()], ["mine.txt"])

    def test_names_that_android_refuses(self):
        with tempfile.TemporaryDirectory() as t:
            for name in ("2048", "---"):
                with self.assertRaises(ValueError):
                    game.create(Path(t) / name)

    def test_a_new_project_passes_its_tests_and_builds(self):
        with tempfile.TemporaryDirectory() as t:
            project = Path(t) / "My Test Game"
            game.create(project)
            manifest = (project / "android/AndroidManifest.xml").read_text("utf-8")
            self.assertIn('package="com.rom2rust.mytestgame"', manifest)
            self.assertIn('android:label="My Test Game"', manifest)
            jobs = [subprocess.Popen(c, cwd=project, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, encoding="utf-8", errors="replace")
                    for c in (["cargo", "test", "--locked"], ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "build.ps1"])]
            for job in jobs:
                out = job.communicate(timeout=300)[0]
                self.assertEqual(job.returncode, 0, out[-3000:])
                self.assertIsNone(re.search(r"^warning: (?!.*generated)", out, re.M), out[-3000:])
            with zipfile.ZipFile(project / "out/my_test_game.apk") as apk:
                library = apk.getinfo("lib/arm64-v8a/libmy_test_game.so")
                self.assertEqual(library.compress_type, zipfile.ZIP_STORED, "Android refuses a compressed library")
                self.assertIn("classes.dex", apk.namelist())
            self.assertTrue((project / "src/wide.rs").is_file())


if __name__ == "__main__":
    unittest.main()
