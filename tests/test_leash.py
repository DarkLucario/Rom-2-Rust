"""Nothing that the pipeline starts may stay behind, however it ends."""
import os, re, subprocess, sys, tempfile, time, unittest
from pathlib import Path
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from pipeline import leash

BUSY = "import os,sys\nopen(sys.argv[1],'a').write(str(os.getpid())+'\\n')\nwhile 1: pass"
FAMILY = f"import subprocess,sys,time\nsubprocess.Popen([sys.executable,'-I','-c',{BUSY!r},sys.argv[1]],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)\nwhile not open(sys.argv[1],'a+').tell(): time.sleep(.05)\n"


def runs(pid: int) -> bool:
    return f'"{pid}"' in subprocess.run(["tasklist", "/FO", "CSV", "/NH", "/FI", f"PID eq {pid}"], capture_output=True, text=True).stdout


class Leash(unittest.TestCase):
    def setUp(self):
        self.t = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.note = Path(self.t.name, "pids")
        self.addCleanup(self.t.cleanup)

    def all_gone(self):
        pids = [int(x) for x in self.note.read_text().split()]
        self.assertTrue(pids)
        end = time.monotonic() + 5
        while (left := [p for p in pids if runs(p)]) and time.monotonic() < end:
            time.sleep(.1)
        for p in left:
            subprocess.run(["taskkill", "/F", "/PID", str(p)], capture_output=True)
        self.assertEqual(left, [])

    def test_too_slow(self):
        with self.assertRaises(subprocess.TimeoutExpired):
            leash.run([sys.executable, "-I", "-c", FAMILY + "while 1: pass", self.note], timeout=3, capture_output=True)
        self.all_gone()

    def test_a_program_that_leaves_something_running(self):
        self.assertEqual(leash.run([sys.executable, "-I", "-c", FAMILY + "print('ready')", self.note], timeout=30, capture_output=True, text=True).stdout.strip(), "ready")
        self.all_gone()

    def test_the_pipeline_itself_is_killed(self):
        boss = subprocess.Popen([sys.executable, "-B", "-c", f"import sys; sys.path.insert(0,{str(HERE.parent)!r})\nfrom pipeline import leash\nleash.run([sys.executable,'-I','-c',{FAMILY + 'while 1: pass'!r},sys.argv[1]])", str(self.note)])
        end = time.monotonic() + 20
        while not (self.note.is_file() and self.note.read_text().strip()) and time.monotonic() < end:
            time.sleep(.05)
        boss.kill()  # as hard as it gets: no code of the pipeline runs after this
        boss.wait()
        self.all_gone()

    @unittest.skipUnless(os.name == "nt", "Windows only")
    def test_a_program_that_hangs_while_it_ends(self):
        # ExitProcess ends the other thread while it holds the lock that the next clean-up step wants
        hang = """import ctypes,os,sys
open(sys.argv[1],'a').write(str(os.getpid())+'\\n')
k=ctypes.WinDLL('kernel32'); n=ctypes.WinDLL('ntdll'); n.NtTerminateProcess.argtypes=[ctypes.c_void_p,ctypes.c_uint]
n.NtTerminateProcess(None,3)
while 1: pass"""
        start = time.monotonic()
        with self.assertRaises(subprocess.TimeoutExpired):
            leash.run([sys.executable, "-I", "-c", hang, self.note], timeout=3, capture_output=True)
        self.assertLess(time.monotonic() - start, 10)
        self.all_gone()

    def test_every_part_uses_it(self):
        for file in [*(HERE.parent / "pipeline").glob("*.py"), HERE.parent / "rom2rust.py"]:
            if file.name == "leash.py":
                continue
            for line in file.read_text("utf-8").splitlines():
                if re.search(r"subprocess\.(run|Popen|call|check_\w+)\(", line):
                    self.assertRegex(line, r"start-router\.ps1|oc_step\.py", f"{file.name} starts a program without the leash")

    def test_like_subprocess(self):
        p = leash.run([sys.executable, "-I", "-c", "import sys; print(sys.stdin.read().upper()); sys.exit(4)"], input="hi", capture_output=True, text=True)
        self.assertEqual((p.stdout.strip(), p.returncode), ("HI", 4))
        with self.assertRaises(subprocess.CalledProcessError):
            leash.run([sys.executable, "-I", "-c", "raise SystemExit(1)"], check=True)
        with self.assertRaises(FileNotFoundError):
            leash.run(["no-such-program-here"])

    def test_a_locked_file_gets_another_try_and_other_errors_do_not(self):
        with tempfile.TemporaryDirectory() as t:
            seen = Path(t) / "seen"
            for text, times in (("LINK : fatal error LNK1104: cannot open file 'C:/x/a.exe'", 2), ("LINK : fatal error LNK1104: cannot open file 'no.lib'", 1), ("error[E0308]", 1)):
                seen.write_text("", "utf-8")
                code = "import sys; p = sys.argv[1]; n = len(open(p).read()); open(p, 'a').write('x'); print(sys.argv[2]) if not n else None; sys.exit(not n)"
                done = leash.run([sys.executable, "-I", "-c", code, str(seen), text], capture_output=True, encoding="utf8")
                self.assertEqual((len(seen.read_text("utf-8")), done.returncode), (times, 0 if times == 2 else 1), text)


@unittest.skipUnless(os.name == "nt", "the lock is tested on Windows")
class Lock(unittest.TestCase):
    def test_another_build_does_not_stop_the_checks(self):
        top = Path(self.enterContext(tempfile.TemporaryDirectory(ignore_cleanup_errors=True)))
        home, project = top / "home", top / "p"
        home.mkdir()
        subprocess.run(["cargo", "new", "--lib", "--vcs", "none", str(project)], check=True, capture_output=True)
        (home / ".package-cache").touch()
        holder = subprocess.Popen([sys.executable, "-I", "-c", "import ctypes,msvcrt,sys,time\nf=open(sys.argv[1],'r+b')\nmsvcrt.locking(f.fileno(),msvcrt.LK_NBLCK,1)\nprint('held',flush=True)\ntime.sleep(60)", str(home / ".package-cache")], stdout=subprocess.PIPE)
        self.addCleanup(holder.stdout.close)
        self.addCleanup(holder.wait)
        self.addCleanup(holder.kill)
        holder.stdout.readline()
        env = os.environ | {"CARGO_HOME": str(home)}
        with self.assertRaises(subprocess.TimeoutExpired):  # without the way out it waits
            with leash.Popen(["cargo", "check", "--offline"], cwd=project, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as p:
                p.wait(5)
        done = leash.run(["cargo", "check", "--offline"], cwd=project, env=env, capture_output=True, encoding="utf8", timeout=40)
        self.assertEqual(done.returncode, 0, done.stderr)


if __name__ == "__main__":
    unittest.main()
