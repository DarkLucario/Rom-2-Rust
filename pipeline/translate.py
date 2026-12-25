"""rom2rust translate: one file in any language in, one checked Rust project out. Uses the local models. Never changes the original."""
from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from urllib.request import Request, urlopen

from pipeline import common, leash

ROUTER = os.environ.get("ROM2RUST_MODELS", "http://127.0.0.1:9931")  # a llama.cpp server, or another one with the same interface as OpenAI's
FIRST = "Swift-Qwen4-35B-A3B-Q4_K_XL"
SECOND = "Muse-Glimmer-1.5-30B-Uncensored-Q4_K_M"  # takes over when the first is stuck
ROUNDS = (5, 3)  # attempts for the first and second model
LIMIT = 60_000  # characters of source; larger programs belong in `rom2rust split`
RUN_SECONDS = 10
TEMPERATURE = 0.3  # models.ini uses 1.0; exact translation went better with less variation
MAX_OUTPUT = 1_000_000

# Only these crates may be used, so a made-up or look-alike name is never downloaded.
CRATES = {
    "regex": '"1"', "serde": '{ version = "1", features = ["derive"] }', "serde_json": '{ version = "1", features = ["preserve_order"] }',
    "rand": '"0.8"', "chrono": '"0.4"', "num-bigint": '"0.4"', "num-traits": '"0.2"', "num-rational": '"0.4"', "indexmap": '"2"',
    "itertools": '"0.13"', "sha2": '"0.10"', "sha1": '"0.10"', "md-5": '"0.10"', "base64": '"0.22"', "hex": '"0.4"',
    "csv": '"1"', "unicode-segmentation": '"1"', "unicode-normalization": '"0.1"', "rayon": '"1"', "ryu": '"1"', "libm": '"0.2"',
}

LANGUAGES = {
    ".py": "Python", ".js": "JavaScript", ".mjs": "JavaScript", ".cjs": "JavaScript", ".ts": "TypeScript", ".mts": "TypeScript", ".java": "Java",
    ".c": "C", ".cpp": "C++", ".cc": "C++", ".cxx": "C++", ".cs": "C#", ".ps1": "PowerShell", ".pl": "Perl", ".rb": "Ruby", ".php": "PHP",
    ".go": "Go", ".lua": "Lua", ".kt": "Kotlin", ".swift": "Swift", ".hs": "Haskell", ".scala": "Scala", ".r": "R", ".jl": "Julia", ".dart": "Dart",
    ".ex": "Elixir", ".exs": "Elixir", ".erl": "Erlang", ".ml": "OCaml", ".fs": "F#", ".vb": "Visual Basic", ".pas": "Pascal", ".f90": "Fortran",
    ".bas": "BASIC", ".cob": "COBOL", ".lisp": "Common Lisp", ".clj": "Clojure", ".sh": "shell script", ".zig": "Zig", ".nim": "Nim", ".d": "D",
}
# Languages whose original can be run here: file name to use, and the command before and after the file.
RUNNERS = {
    "Python": ("main.py", [sys.executable, "-X", "utf8"], []), "JavaScript": ("main.js", ["node"], []), "TypeScript": ("main.ts", ["node"], []),
    "Java": ("Main.java", ["java", "-Dstdout.encoding=UTF-8", "-Dstdin.encoding=UTF-8"], []), "C#": ("main.cs", ["dotnet", "run"], ["--"]),
    "PowerShell": ("main.ps1", ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File"], []), "Perl": ("main.pl", ["perl"], []),
    "Ruby": ("main.rb", ["ruby"], []), "PHP": ("main.php", ["php"], []), "Lua": ("main.lua", ["lua"], []), "Go": ("main.go", ["go", "run"], []),
}
CAN_ADD_CALLER = {"Python", "JavaScript", "TypeScript", "PowerShell", "Perl", "Ruby", "PHP", "Lua", "C", "C++"}
STARTS_PROGRAMS = re.compile(r"subprocess|child_process|os\.system|popen|\bexec|\bsystem\s*\(|ProcessBuilder|Process\.Start|Start-Process|getRuntime", re.I)

SYSTEM = """You translate programs to Rust. The Rust program must behave exactly like the original: same standard output byte for byte, same exit code,
same handling of arguments and standard input. Keep the original's bugs and odd cases. Do not add messages, prompts or features.
Rules:
- Answer with the complete src/main.rs in one ```rust block. No other text is needed.
- Prefer the standard library. If you need a crate, make the first line `// deps: name, name`. Allowed crates: """ + ", ".join(CRATES) + """.
- Watch for: integer size and overflow, integer division and remainder of negative numbers, how floating-point numbers are printed, rounding,
  text length in bytes or characters, map ordering, sort stability, and line endings.
- An error the original does not catch prints to standard error and exits with the same code as the original (1 for Python, Node and Java).
- Never start other programs, never use unsafe unless there is no other way, and never write in answers for particular inputs."""

# What each language does differently from Rust. Sent with every request for that language.
HINTS = {
    "Python": """- `//` and `%` round down: use div_euclid/rem_euclid only for a positive divisor, otherwise write the floor yourself. `/` always gives a float.
- print() of a float shows `3.0`, not `3`: Rust `{:?}` of an f64 does that, `{}` does not. round(x, 2) gives a float printed the same way, never padded with zeros.
- round() and format() round exact halves to even. Integers never overflow. len() and slices count characters, not bytes.
- dict and Counter keep insertion order; most_common and sorted are stable, so equal items stay in first-seen order. max/min return the first of equals.
- Lists and dicts print as [1, 'a'] and {'k': 1}; True, False and None are capitalised.""",
    "JavaScript": """- All numbers are f64: 5.0 prints as `5` (Rust `{}` of an f64), NaN, Infinity and -0 (as `0`) need care. From 1e21 up and below 1e-6 it prints like 1e+21.
- `|`, `&`, `^`, `~`, `<<`, `>>` work on wrapped i32 and `>>>` on u32. % keeps the sign of the left side. parseInt/parseFloat accept trailing text.
- Object keys that look like whole numbers come first in ascending order, then the others in insertion order. Map keeps insertion order.
- sort() without a function compares as text. String length counts UTF-16 units. undefined and null print as words inside templates.""",
    "Java": """- int is i32 and long is i64, and both wrap on overflow: use wrapping_add, wrapping_mul and so on. Division truncates. >>> is unsigned.
- A double prints as `3.0` (Rust `{:?}`), and like 1.0E7 from 10 million up or below 0.001. char arithmetic gives an int. String.format rounds half up.
- HashMap order follows the hash codes: reproduce it when it is printed. String.length counts UTF-16 units.""",
    "C": """- Unsigned types wrap: use wrapping_* operations. Conversions to a smaller type cut off bits: use `as`. char is signed. Small types become int in arithmetic.
- Integer division and % truncate toward zero, as in Rust. `%-10s`, `%08x` and `%g` need the same padding in Rust; `{:>8}` and `{:<10}` count characters.
- Command line text is bytes. Turn pointer structures into indexes into a Vec, or Option<Box<T>>.""",
    "C#": """- int is i32 and wraps on overflow outside `checked`: use wrapping_*. Division truncates. A double 3.0 prints as `3`. Math.Round rounds halves to even.
- Dictionary usually lists items in insertion order. string.Length counts UTF-16 units.""",
    "PowerShell": """- Comparisons and hashtable keys ignore case. `/` gives a fraction when needed, and [int] rounds halves to even. @{} has no fixed order, [ordered] has.""",
}
HINTS["TypeScript"] = HINTS["JavaScript"]
HINTS["C++"] = HINTS["C"] + "\n- std::map is sorted (BTreeMap). cout prints a double with 6 significant digits, without trailing zeros."


class Stop(Exception):
    """Something the user has to sort out. The message is shown as it is."""


class CutOff(ValueError):
    """The model kept writing until it hit the limit. `text` is what it had written."""
    def __init__(self, text: str):
        super().__init__("the answer was cut off because it was too long")
        self.text = text


# --- the model ---------------------------------------------------------------

def _api(path: str, payload: dict | None = None, base: str = ROUTER, timeout: int = 15):
    data = None if payload is None else json.dumps(payload).encode()
    with urlopen(Request(base + path, data=data, headers={"Content-Type": "application/json"}), timeout=timeout) as reply:
        return json.loads(reply.read())


def _models() -> list[dict]:
    try:
        return _api("/v1/models")["data"]
    except OSError:
        if not (common.TOOLS / "start-router.ps1").is_file():
            raise Stop(f"No local model server answers at {ROUTER}. Start one, or name its address in ROM2RUST_MODELS.")
        print("Starting the local model server...", flush=True)
        # Output is not captured: the server inherits the handles and would keep a pipe open.
        # Not on the leash: the local AI stays on after this.
        p = subprocess.run([*common.POWERSHELL, str(common.TOOLS / "start-router.ps1")], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=120)
        if p.returncode:
            raise Stop(f"The local model server did not start. Run {common.TOOLS / 'start-router.ps1'} to see why.")
        return _api("/v1/models")["data"]


def _refuse_if_busy(models: list[dict]) -> None:
    for m in models:
        status = m.get("status", {})
        if status.get("value") == "loading":
            raise Stop(f"{m['id']} is still loading. Try again in a minute.")
        if status.get("value") == "loaded" and "--port" in status.get("args", []):
            port = status["args"][status["args"].index("--port") + 1]
            if any(slot.get("is_processing") for slot in _api("/slots", base=f"http://127.0.0.1:{port}")):
                raise Stop(f"{m['id']} is busy with another job. Try again when it has finished.")


def choose_models(models: list[dict], wanted: str | None) -> list[str]:
    ids = [m["id"] for m in models]
    if wanted:
        if wanted not in ids:
            raise Stop(f"No model called {wanted}. Available:\n  " + "\n  ".join(ids))
        return [wanted]
    found = [m for m in (FIRST, SECOND) if m in ids]
    if not found:
        raise Stop("Neither of the usual models is set up on the model server. Name one with --model:\n  " + "\n  ".join(ids))
    return found


def request(model: str, prompt: str, limit: int, temperature: float, system: str, timeout: int) -> tuple[str, bool]:
    """The answer, and whether it was cut off. Raises Stop when the model is missing or busy."""
    known = _models()
    if not (mine := next((m for m in known if m["id"] == model), None)):
        raise Stop(f"The model server has no model called {model}.")
    _refuse_if_busy(known)
    body = {"model": model, "max_tokens": limit, "temperature": temperature, "messages": [{"role": "system", "content": system}, {"role": "user", "content": prompt}]}
    args = (mine.get("status") or {}).get("args") or []
    given = dict(zip(args, args[1:]))
    if "--reasoning-effort" in given and given.get("--reasoning") != "off":  # its thoughts count as part of the answer: leave room
        body |= {"max_tokens": limit + max(0, int(given.get("--reasoning-budget", 4096))) + 100, "reasoning_effort": "medium"}
    choice = _api("/v1/chat/completions", body, timeout=timeout)["choices"][0]
    return choice["message"].get("content") or "", choice.get("finish_reason") == "length"


def ask_local(model: str, prompt: str, limit: int = 8000) -> str:
    try:
        said, cut = request(model, prompt, limit, TEMPERATURE, SYSTEM, 1500)
    except OSError as problem:
        raise Stop(f"{model} did not answer: {problem}")
    if cut:
        raise CutOff(said)
    return said


# --- running programs --------------------------------------------------------

def _environment() -> dict:
    """Enough for compilers and runtimes to work, without the user's keys and tokens."""
    keep = {"PATH", "PATHEXT", "SYSTEMROOT", "SYSTEMDRIVE", "WINDIR", "COMSPEC", "TEMP", "TMP", "USERPROFILE", "HOMEDRIVE", "HOMEPATH", "LOCALAPPDATA", "APPDATA",
            "PROGRAMDATA", "PROGRAMFILES", "PROGRAMFILES(X86)", "PROGRAMW6432", "COMMONPROGRAMFILES", "NUMBER_OF_PROCESSORS", "PROCESSOR_ARCHITECTURE", "OS",
            "CARGO_HOME", "RUSTUP_HOME", "JAVA_HOME", "DOTNET_ROOT"}
    return {k: v for k, v in os.environ.items() if k.upper() in keep} | {"DOTNET_NOLOGO": "1", "DOTNET_CLI_TELEMETRY_OPTOUT": "1", "NO_COLOR": "1"}


def run_case(command: list[str], case: dict, cwd: Path, seconds: int = RUN_SECONDS) -> dict | None:
    """Output and exit code, or None when it ran too long or printed far too much."""
    p = leash.Popen([*command, *case.get("args", [])], cwd=cwd, env=_environment(), stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        out, err = p.communicate(case.get("stdin", "").encode(), timeout=seconds)
    except subprocess.TimeoutExpired:
        p.end()  # the program and what it started
        p.communicate()
        return None
    p.end()
    if len(out) > MAX_OUTPUT:
        return None
    text = lambda raw: raw.decode("utf8", "replace").replace("\r\n", "\n")
    return {"stdout": text(out), "exit": p.returncode, "stderr": text(err)[-1500:]}


def _build_c(source: Path, language: str, folder: Path) -> list[str]:
    from pipeline import cards, compare
    clang, flags = common.clang(), cards._c_headers()
    if len(flags) < 4:
        raise ValueError("Visual Studio's C++ tools were not found.")
    obj, exe, linker = folder / "original.obj", folder / "original.exe", compare._linker(flags)
    if language == "C++":  # Visual Studio's C++ library only accepts its own compiler or a very new clang
        headers = [x.replace("-isystem", "/I") for x in compare._windows(flags)]
        p = leash.output([Path(linker[0]).with_name("cl.exe"), "/nologo", "/std:c++20", "/EHsc", "/O1", "/MD", "/w", "/utf-8", "/D_CRT_SECURE_NO_WARNINGS", *headers, "/c", source, f"/Fo{obj}"], folder)
    else:
        p = leash.output([clang, "--target=x86_64-pc-windows-msvc", "-O1", "-w", "-D_CRT_SECURE_NO_WARNINGS", *compare._windows(flags), "-x", "c", "-c", source, "-o", obj], folder)
    if p.returncode == 0:
        p = leash.output([*(x for x in linker if x != "/DLL"), "msvcprt.lib", "oldnames.lib", "/SUBSYSTEM:CONSOLE", obj, f"/OUT:{exe}"], folder)
    if p.returncode:
        raise RuntimeError(p.stdout[:1500])
    return [str(exe)]


def prepare_original(text: str, language: str, folder: Path) -> list[str]:
    """Copy the original into a folder and return the command that runs it. Raises RuntimeError when this PC cannot."""
    folder.mkdir(parents=True, exist_ok=True)
    if language in ("C", "C++"):
        source = folder / ("original.c" if language == "C" else "original.cpp")
        source.write_text(text, "utf8")
        return _build_c(source, language, folder)
    if language not in RUNNERS:
        raise RuntimeError(f"{language} programs cannot be run by this tool")
    name, before, after = RUNNERS[language]
    exe = shutil.which(before[0])
    if not exe:
        raise RuntimeError(f"{language} is not installed on this PC")
    # Windows PowerShell reads a file without this mark as the old Windows encoding.
    (folder / name).write_text(text, "utf-8-sig" if language == "PowerShell" else "utf8")
    return [exe, *before[1:], str(folder / name), *after]


# --- test inputs -------------------------------------------------------------

def clean_cases(raw: list) -> list[dict]:
    cases = []
    for c in raw:
        if not isinstance(c, dict):
            continue
        args, stdin = c.get("args") or [], c.get("stdin") or ""
        if not isinstance(args, list) or not isinstance(stdin, str):
            continue
        case = {"args": [str(a) for a in args], "stdin": stdin}
        if not any("\0" in a for a in case["args"]) and case not in cases:
            cases.append(case)
    return cases


def read_cases(path: Path) -> list[dict]:
    cases = clean_cases([json.loads(line) for line in common.read_text(path).splitlines() if line.strip()])
    if not cases:
        raise Stop(f"{path} has no usable cases. Each line looks like: {{\"args\": [\"5\"], \"stdin\": \"text\"}}")
    return cases


def suggest_cases(ask, text: str, language: str) -> list[dict]:
    question = f"""Do not translate yet. Suggest 12 test runs for this {language} program, covering normal use, edge cases and bad input.
Answer only with a JSON array in a ```json block. Each item is {{"args": ["command line arguments"], "stdin": "standard input text"}}.
Keep every input under 200 characters. Leave both empty when the program reads neither; then one item is enough. Do not use files, the network, dates or random values.

```
{text}
```"""
    cases = []
    for _ in range(2):
        try:
            reply = ask(question)
        except CutOff as cut:
            reply = cut.text
        cases = clean_cases([{}, *cases, *_objects(reply)])
        if len(cases) > 3 or '"args"' in reply and "```" in reply[8:]:  # enough, or a complete short list
            break
    return cases[:16]


def _objects(text: str) -> list[dict]:
    """Every complete test run in an answer, even when the list around them is cut off."""
    found, at, read = [], 0, json.JSONDecoder()
    while (at := text.find("{", at)) >= 0:
        try:
            item, at = read.raw_decode(text, at)
            if {"args", "stdin"} & set(item) and len(json.dumps(item)) < 5000:
                found.append(item)
        except ValueError:
            at += 1
    return found


def record(command: list[str], cases: list[dict], folder: Path) -> list[dict]:
    """What the original does, run twice. Cases that change between runs or never end are left out."""
    kept = []
    for case in cases:
        first = run_case(command, case, folder, 60 if not kept else RUN_SECONDS)  # the first run may compile
        second = first and run_case(command, case, folder)
        if second and (first["stdout"], first["exit"]) == (second["stdout"], second["exit"]):
            kept.append({**case, "expected": first})
    return kept


def useful(recorded: list[dict]) -> bool:
    """A run that prints nothing, or only fails, proves nothing."""
    return any(c["expected"]["exit"] == 0 and c["expected"]["stdout"].strip() for c in recorded)


def add_caller(ask, text: str, language: str) -> str | None:
    question = f"""Do not translate. This {language} code prints nothing when it is run. Write code to add at the END of the file, in {language}, that calls its
functions with at least 12 varied inputs, including edge cases, and prints every result on its own line. Catch expected errors and print a short fixed text for them.
Do not repeat or change the existing code. Do not use files, the network, time or random values. Answer only with one code block.

```
{text}
```"""
    try:
        reply = ask(question)
    except CutOff:
        return None
    block = re.search(r"```[^\n]*\n(.*?)```", reply, re.S)
    return text.rstrip() + "\n\n" + block[1] if block else None


# --- the Rust side -----------------------------------------------------------

def read_answer(reply: str) -> tuple[str, list[str]]:
    blocks = re.findall(r"```(?:rust|rs)?[^\S\n]*\n(.*?)```", reply, re.S)
    code = max(blocks, key=len, default="")
    if "fn main" not in code:
        raise ValueError("the answer had no ```rust block with a complete program")
    line = re.search(r"^\s*// deps:(.*)$", code, re.M)
    deps = [d.strip() for d in line[1].split(",") if d.strip() and d.strip().lower() != "none"] if line else []
    unknown = [d for d in deps if d not in CRATES]
    if unknown:
        raise ValueError(f"these crates are not allowed: {', '.join(unknown)}. Use the standard library or an allowed crate")
    return code, sorted(set(deps))


def manifest(name: str, deps: list[str]) -> str:
    lines = [f"{d} = {CRATES[d]}" for d in deps]
    return "\n".join(["[package]", f'name = "{name}"', 'version = "0.1.0"', 'edition = "2021"', "", "[dependencies]", *lines,
                      "", "[profile.release]", "overflow-checks = true  # stop on overflow instead of giving a wrong number", "", "[workspace]", ""])


def compile_rust(project: Path, name: str, code: str, deps: list[str], target: Path) -> tuple[Path | None, str]:
    (project / "src").mkdir(parents=True, exist_ok=True)
    (project / "Cargo.toml").write_text(manifest(name, deps), "utf8")
    (project / "src/main.rs").write_text(code, "utf8")
    p = leash.run(["cargo", "build", "--release", "--quiet", "--color", "never"], cwd=project, stdin=subprocess.DEVNULL, capture_output=True, encoding="utf8",
                       errors="replace", timeout=600, env=_environment() | {"CARGO_TARGET_DIR": str(target), "RUSTFLAGS": "-Awarnings"})
    return (None, p.stderr[:6000]) if p.returncode else (target / "release" / (name + ".exe" if os.name == "nt" else name), "")


def same(expected: dict, got: dict | None) -> bool:
    return got is not None and (got["stdout"], got["exit"]) == (expected["stdout"], expected["exit"])


def difference(case: dict, got: dict | None) -> str:
    want = case["expected"]
    head = f"Arguments: {json.dumps(case['args'], ensure_ascii=False)}\nStandard input: {json.dumps(case['stdin'][:600], ensure_ascii=False)}\n"
    if got is None:
        return head + "The Rust program did not finish in time, or printed far too much."
    if want["exit"] != got["exit"]:
        head += f"Exit code: original {want['exit']}, Rust {got['exit']}\nRust error text: {got['stderr'][-400:]}\n"
    a, b = want["stdout"].split("\n"), got["stdout"].split("\n")
    at = next((i for i in range(max(len(a), len(b))) if a[i:i + 1] != b[i:i + 1]), None)
    if at is None:
        return head + "The printed output is the same."
    show = lambda lines: json.dumps(lines[at][:400], ensure_ascii=False) if at < len(lines) else "(nothing, the output ended)"
    return head + f"First difference, output line {at + 1}:\n  original: {show(a)}\n  Rust:     {show(b)}"


def distinct(wrong: list[tuple[dict, dict | None]], most: int = 4) -> list[str]:
    """A few differences that are not all the same mistake: one for each output line and kind."""
    found = {}
    for case, got in wrong:
        text = difference(case, got)
        kind = re.search(r"output line \d+|same\.|in time", text)
        found.setdefault((kind and kind[0], got and got["exit"] == case["expected"]["exit"]), text)
    return list(found.values())[:most]


def translate_code(ask, models: list[str], text: str, language: str, recorded: list[dict], name: str, work: Path, say=print) -> dict:
    """Try, check and repair. Returns the best attempt: code, deps, passed, notes."""
    hints = f"\n\n{language} compared with Rust:\n{HINTS[language]}" if language in HINTS else ""
    base = f"Translate this {language} program to Rust.\n\n```\n{text}\n```{hints}"
    earlier: list[str] = []  # differences shown before, so that a fix is not undone later
    best = {"code": None, "deps": [], "passed": -1, "problem": "No attempt compiled.", "model": None}
    last_code, problem = None, ""
    may_start = bool(STARTS_PROGRAMS.search(text))
    for model, rounds in zip(models, ROUNDS):
        seen: dict[str, int] = {}
        if best["code"]:
            last_code, problem = best["code"], best["problem"]
        for turn in range(1, rounds + 1):
            say(f"  {re.sub(r'-Q[0-9].*$', '', model)}, attempt {turn}: writing...")
            past = [d for d in earlier if d not in problem][-4:]
            reminder = "\n\nEarlier versions also got these wrong. Do not bring them back:\n\n" + "\n\n".join(past) if past else ""
            prompt = base if not last_code else f"{base}\n\nThis Rust version is not right yet:\n\n```rust\n{last_code}\n```\n\n{problem}{reminder}\n\nFind every cause, fix it everywhere it occurs, and answer with the complete corrected file."
            started = time.monotonic()
            try:
                code, deps = read_answer(ask(model, prompt, min(24000, 8000 + len(text))))
                if not may_start and re.search(r"process::Command|Command::new", code):
                    raise ValueError("the Rust program starts other programs, which the original does not do")
            except ValueError as bad:
                problem = f"Your last answer could not be used: {bad}."
                say(f"    not usable: {bad}")
            else:
                last_code = code
                say(f"    written in {time.monotonic() - started:.0f} s, compiling...")
                exe, errors = compile_rust(work / "project", name, code, deps, work / "target")
                if not exe:
                    problem = f"It does not compile:\n\n{errors}"
                    say(f"    {max(1, len(re.findall(r'^error', errors, re.M)))} compiler error(s)")
                else:
                    results = [run_case([str(exe)], c, work / "run") for c in recorded]
                    wrong = [(c, r) for c, r in zip(recorded, results) if not same(c["expected"], r)]
                    passed = len(recorded) - len(wrong)
                    shown = distinct(wrong)
                    earlier += [d for d in shown if d not in earlier]
                    problem = f"It compiles, but {len(wrong)} of {len(recorded)} test runs differ from the original.\n\n" + "\n\n".join(shown)
                    if passed > best["passed"]:
                        best = {"code": code, "deps": deps, "passed": passed, "problem": problem, "model": model}
                    if not wrong:
                        say(f"    compiles; {passed} of {passed} test runs match" if recorded else "    compiles")
                        return best | {"problem": ""}
                    say(f"    compiles; {passed} of {len(recorded)} test runs match. For example:")
                    say("      " + difference(*wrong[0])[:700].replace("\n", "\n      "))
            seen[problem] = seen.get(problem, 0) + 1
            if seen[problem] == 3:  # the same result three times: more of the same will not help
                break
    return best


# --- the command -------------------------------------------------------------

def crate_name(stem: str) -> str:
    return (re.sub(r"[^a-z0-9_]+", "_", stem.lower()).strip("_") or "program") .lstrip("0123456789_") + "_rs" if re.search(r"[a-zA-Z]", stem) else "program_rs"


def new_folder(wanted: Path) -> Path:
    path, n = wanted, 2
    while path.exists():
        path, n = wanted.with_name(f"{wanted.name}{n}"), n + 1
    return path


def find_language(name: str, text: str, ask) -> str:
    if known := LANGUAGES.get(Path(name).suffix.lower()):
        return known
    first = text.split("\n", 1)[0]
    if first.startswith("#!"):
        for word, language in (("python", "Python"), ("node", "JavaScript"), ("perl", "Perl"), ("ruby", "Ruby"), ("php", "PHP"), ("lua", "Lua"), ("sh", "shell script")):
            if word in first:
                return language
    reply = ask(f"Do not translate. Which programming language is this? Answer with its name only.\n\n```\n{text[:3000]}\n```").strip().strip("`*. ")
    known = {x.lower(): x for x in LANGUAGES.values()}
    return known.get(reply.lower(), reply[:30] or "unknown language")


def agree(question: str) -> bool:
    try:
        return sys.stdin.isatty() and input(question + " [y/N] ").strip().lower() in ("y", "yes")
    except EOFError:
        return False


def report(result: str, detail: str, source: str, language: str, best: dict, total: int, caller: bool) -> str:
    lines = [f"# {result}", "", detail, "", f"- Original: {source} ({language})", f"- Written by: {best['model']}"]
    if total:
        lines.append(f"- Test runs that match: {best['passed']} of {total}. The inputs and the original's output are in cases.jsonl.")
        lines.append("- Inputs that were not tested can still behave differently.")
    if caller:
        lines.append("- The original prints nothing by itself, so a small caller was added to a copy. original/ holds that copy, and main.rs contains the caller too.")
    if best["problem"]:
        lines += ["", "## What is still wrong", "", "```text", best["problem"], "```"]
    return "\n".join(lines) + "\n"


def options(args: list[str]) -> dict:
    o = {"file": None, "lang": None, "out": None, "cases": None, "model": None, "yes": False, "no-run": False}
    rest = list(args)
    while rest:
        a = rest.pop(0)
        if a in ("--yes", "--no-run"):
            o[a[2:]] = True
        elif a in ("--lang", "--out", "--cases", "--model") and rest:
            o[a[2:]] = rest.pop(0)
        elif not a.startswith("--") and o["file"] is None:
            o["file"] = a
        else:
            raise Stop(f"Not understood: {a}")
    if not o["file"] or (o["yes"] and o["no-run"]):
        raise Stop("Use: rom2rust translate FILE [--lang NAME] [--out FOLDER] [--cases FILE.jsonl] [--model ID] [--yes | --no-run]\nFILE can be - to read pasted code.")
    return o


def translate(args: list[str], ask=ask_local) -> int:
    try:
        return _translate(options(args), ask)
    except Stop as stop:
        print(stop)
        return 1


def _translate(o: dict, ask) -> int:
    pasted = o["file"] == "-"
    path = Path("pasted") if pasted else Path(o["file"]).resolve()
    if path.is_dir():
        raise Stop(f'That is a folder. For a whole program use: rom2rust split "{path}"')
    if not pasted and not path.is_file():
        raise Stop(f"No such file: {path}")
    raw = sys.stdin.buffer.read() if pasted else path.read_bytes()
    try:
        text = raw.decode("utf-8-sig").replace("\r\n", "\n")
    except UnicodeDecodeError:
        text = "\0"
    if "\0" in text:
        raise Stop(f'That is not a UTF-8 text file. For a program file use: rom2rust intake "{path}"')
    if not text.strip():
        raise Stop("There is no code in that file.")
    if len(text) > LIMIT:
        raise Stop(f'That file is too large to do in one go ({len(text):,} characters, the limit is {LIMIT:,}). Use: rom2rust split "{path}"')
    given = read_cases(Path(o["cases"])) if o["cases"] else None

    models = [o["model"] or "test"] if ask is not ask_local else choose_models(_models(), o["model"])
    first = lambda prompt: ask(models[0], prompt, 2000)  # test inputs and callers are short; more is rambling
    language = o["lang"] or find_language(path.name, text, first)
    language = {x.lower(): x for x in LANGUAGES.values()}.get(language.lower(), language)
    print(f"Language: {language}", flush=True)

    with tempfile.TemporaryDirectory(prefix="rom2rust-", ignore_cleanup_errors=True) as tmp:
        work, recorded, caller, why = Path(tmp), [], False, ""
        (work / "run").mkdir()
        if o["no-run"]:
            why = "Nothing was run because of --no-run."
        elif language not in RUNNERS and language not in ("C", "C++"):
            why = f"{language} programs cannot be run by this tool, so there was nothing to compare with."
        elif not (o["yes"] or agree(f"Checking means running {path.name}, and the Rust version of it, on this PC with your user rights. Run them?")):
            why = "The original was not run, so there was nothing to compare with. Use --yes to allow it."
        else:
            print("Running the original to see what it does...", flush=True)
            cases = given or suggest_cases(first, text, language)
            if not given and language in ("C", "C++"):  # Windows hands these to C in its old encoding, which a Rust port rightly does not copy
                cases = [c for c in cases if all(a.isascii() for a in c["args"])]
            try:
                recorded = record(prepare_original(text, language, work / "original"), cases, work / "run")
            except (RuntimeError, ValueError) as problem:
                why = str(problem)
            if not useful(recorded) and not given and language in CAN_ADD_CALLER:
                print("  It prints nothing useful by itself. Adding a small caller to a copy...", flush=True)
                extended = add_caller(first, text, language)
                try:
                    again = record(prepare_original(extended, language, work / "with_caller"), [{"args": [], "stdin": ""}], work / "run") if extended else []
                except (RuntimeError, ValueError) as problem:
                    again, why = [], str(problem)
                if useful(again):
                    text, recorded, caller, why = extended, again, True, ""
            if not useful(recorded):
                shown = next((c["expected"]["stderr"].strip() for c in recorded if c["expected"]["stderr"].strip()), "")
                why = "The original gave no usable output to compare with. " + (shown[-500:] or why)
                recorded = []
            else:
                print(f"  {len(recorded)} test run(s) recorded" + (f", {len(cases) - len(recorded)} left out (not repeatable or too slow)" if not caller and len(cases) > len(recorded) else ""), flush=True)

        print("Translating...", flush=True)
        name = crate_name(path.stem)
        best = translate_code(ask, models, text, language, recorded, name, work, say=lambda line: print(line, flush=True))
        if best["code"] is None:
            print(f"\nFAILED: no version compiled. Nothing was saved.\nLast problem: {best['problem'][:800]}")
            return 1
        if not recorded:
            result, detail, code = "COMPILES ONLY", f"It builds, but it was not compared with the original. {why}".strip(), 2
        elif best["passed"] == len(recorded):
            result, detail, code = "MATCHES", f"Same output and exit code as the original on all {len(recorded)} test run(s).", 0
        else:
            result, detail, code = "DIFFERENT", f"It builds, but {len(recorded) - best['passed']} of {len(recorded)} test runs differ from the original.", 3

        out = new_folder(Path(o["out"]).resolve() if o["out"] else (Path.cwd() if pasted else path.parent) / name)
        (out / "src").mkdir(parents=True)
        (out / "original").mkdir()
        (out / "Cargo.toml").write_text(manifest(name, best["deps"]), "utf8")
        (out / "src/main.rs").write_text(best["code"], "utf8")
        (out / "original" / path.name).write_text(text, "utf8")
        (out / "REPORT.md").write_text(report(result, detail, path.name, language, best, len(recorded), caller), "utf8")
        if recorded:
            (out / "cases.jsonl").write_text("".join(json.dumps(c, ensure_ascii=False) + "\n" for c in recorded), "utf8")
        print(f"\n{result}: {detail}\nSaved: {out}")
        return code
