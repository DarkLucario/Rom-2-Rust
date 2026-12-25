"""rom2rust intake: identify any program from its header and write its plan. Read-only.

Never decrypts, cracks, or bypasses DRM/keys. Emits normalized reference.json,
port.toml, parity.md, and oracle-schema.md for any supported game or app container.
"""
from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import struct
import zipfile
from pathlib import Path

from pipeline import common
from pipeline.emulate import disc_system

BASE = Path(__file__).resolve().parents[1]
PLATFORMS = {p["id"]: p for p in json.loads((BASE / "platforms.json").read_text("utf-8"))["platforms"]}


def _installed(tool: str) -> bool:
    """True when a tool named in platforms.json can be used on this PC."""
    tools, sdk = common.TOOLS, common.ANDROID_SDK
    known = {
        "rea": tools / "ghidra", "ghidra": tools / "ghidra", "jadx": tools / "jadx/bin/jadx.bat",
        "apktool": tools / "apktool/apktool.jar", "ffdec": tools / "ffdec",
        "aapt": sdk / "build-tools/36.0.0/aapt.exe", "adb": sdk / "platform-tools/adb.exe",
    }
    # "rea (ghidra ARM)" -> rea; "splat / N64Recomp" -> either one will do
    for option in re.split(r"\s*/\s*", re.sub(r"\([^)]*\)", "", tool)):
        name = option.strip().lower()
        if (name in known and known[name].exists()) or (name and shutil.which(name)):
            return True
    return False


def sha256_file(path: Path) -> str:
    with path.open("rb") as fd:
        return hashlib.file_digest(fd, "sha256").hexdigest()


def _ascii(data: bytes) -> str:
    return "".join(chr(b) if 32 <= b < 127 else " " for b in data).strip()


def _read_at(path: Path, offset: int, length: int) -> bytes:
    with path.open("rb") as fd:
        fd.seek(offset)
        return fd.read(length)


def _iso_files(path: Path, max_depth: int = 6):
    """Yield (name, first sector, bytes) for the files on an ISO 9660 image. Damaged folders are skipped."""
    root = _read_at(path, 16 * 2048 + 156, 34)
    todo, seen = [("", *struct.unpack("<I4xI", root[2:14]), 1)], set()
    while todo:
        folder, lba, length, depth = todo.pop()
        if lba in seen or length > 16 << 20:
            continue
        seen.add(lba)
        data, at = _read_at(path, lba * 2048, length), 0
        while at < len(data):
            n = data[at]
            if n < 34:  # records never cross a sector
                at = (at // 2048 + 1) * 2048
                continue
            rec = data[at:at + n]
            at += n
            raw = rec[33:33 + rec[32]] if len(rec) > 33 else b""
            if len(rec) < 34 or raw in (b"\0", b"\1", b""):
                continue
            name = folder + "/" + raw.decode("ascii", "replace").split(";")[0]
            start, count = struct.unpack("<I4xI", rec[2:14])
            if rec[25] & 2:
                if depth < max_depth:
                    todo.append((name, start, count, depth + 1))
            else:
                yield name, start, count


def _psp_disc_facts(path: Path) -> dict:
    """What code on a PSP disc can be read as it is. Encrypted programs are counted, never opened."""
    main, readable, encrypted, code = {}, 0, 0, 0
    for name, lba, length in _iso_files(path):
        up = name.upper()
        if "/UPDATE/" in up or not (up.endswith(".PRX") or up.endswith("BOOT.BIN")):
            continue
        head = _read_at(path, lba * 2048, 4)
        state = {b"\x7fELF": "readable", b"~PSP": "encrypted", b"~SCE": "encrypted", b"\0\0\0\0": "blank"}.get(head, "unknown")
        if up.endswith("BOOT.BIN"):
            main[name.rsplit("/", 1)[1]] = state
        elif state == "readable":
            readable, code = readable + 1, code + length
        elif state == "encrypted":
            encrypted += 1
    ok = "readable" in main.values()
    return {
        "container_format": "ISO 9660 (PSP)", "main_program": main, "readable_modules": readable,
        "readable_module_bytes": code, "encrypted_modules": encrypted,
        "note": "The main program can be read." if ok else "BLOCKED: the main program is encrypted. This pipeline does not decrypt it. Only the readable modules can be studied.",
    }


def encrypted_program(path: Path) -> str | None:
    """Why this program cannot be read as it is, or None. Nothing here is ever decrypted."""
    head = _read_at(path, 0, 0x18)
    if head[:4] in (b"~PSP", b"~SCE", b"SCE\0", b"\x7fPKG"):
        return "this PlayStation program is encrypted. The pipeline does not decrypt it."
    if head[:4] == b"XEX2" and len(head) == 0x18:
        count = min(struct.unpack(">I", head[0x14:0x18])[0], 512)
        table = _read_at(path, 0x18, count * 8)
        for at in range(0, len(table) - 7, 8):
            key, where = struct.unpack(">II", table[at:at + 8])
            if key == 0x3FF and _read_at(path, where + 4, 2) == b"\0\1":
                return "this Xbox 360 program is encrypted. The pipeline does not decrypt it."
    return None


def detect_platform(path: Path) -> tuple[str, dict]:
    """Return (platform_id, extracted_header_facts) using magic bytes first, then extension."""
    ext = path.suffix.lower()
    size = path.stat().st_size
    head = _read_at(path, 0, min(0x1000, size))
    facts: dict = {"container_bytes": size}

    # --- Archive / App containers ---
    if ext in (".apk", ".aab") or (head[:4] == b"PK\x03\x04" and ext in (".apk", ".aab")):
        return "apk", facts
    if ext == ".ipa":
        return "macho", facts

    # --- Flash SWF ---
    if head[:3] in (b"FWS", b"CWS", b"ZWS"):
        comp = {b"FWS": "none", b"CWS": "zlib", b"ZWS": "lzma"}[head[:3]]
        ver = head[3] if len(head) > 3 else None
        facts.update({"swf_compression": comp, "swf_version": ver})
        return "swf", facts

    # --- WebAssembly ---
    if head[:4] == b"\x00asm":
        ver = struct.unpack("<I", head[4:8])[0] if len(head) >= 8 else None
        facts["wasm_version"] = ver
        return "wasm", facts

    # --- Windows PE (EXE / DLL) ---
    if head[:2] == b"MZ" and len(head) >= 0x40:
        pe_off = struct.unpack("<I", head[0x3C:0x40])[0]
        pe = _read_at(path, pe_off, 24)
        if pe[:4] == b"PE\x00\x00" and len(pe) >= 6:
            mach = struct.unpack("<H", pe[4:6])[0]
            arch = {0x014C: "x86", 0x8664: "x86_64", 0xAA64: "ARM64", 0x01C4: "ARM32"}.get(mach, hex(mach))
            facts["arch"] = arch
        return "exe", facts

    # --- ELF ---
    if head[:4] == b"\x7fELF" and len(head) >= 20:
        cls = "64-bit" if head[4] == 2 else "32-bit"
        endian = "<" if head[5] == 1 else ">"
        e_machine = struct.unpack(endian + "H", head[18:20])[0]
        arch = {0x03: "x86", 0x3E: "x86_64", 0x28: "ARM32", 0xB7: "ARM64", 0x08: "MIPS", 0x14: "PowerPC", 0x2A: "SH"}.get(e_machine, hex(e_machine))
        facts.update({"arch": arch, "elf_class": cls, "endian": "little" if endian == "<" else "big"})
        flags = struct.unpack(endian + "I", head[0x24:0x28])[0] if len(head) >= 0x28 and head[4] == 1 else 0
        if e_machine == 8 and flags & 0x00FF0000 == 0x00A20000:
            return "psp", facts
        if e_machine == 8 and flags & 0x00FF0000 == 0x00920000:
            return "ps2", facts
        if head[7] == 0x66 and e_machine in (0x15, 0x17):  # Cell OS: main processor or SPU program
            return "ps3", facts
        return "elf", facts

    # --- Bare console programs ---
    if head[:8] == b"PS-X EXE":
        return "ps1", facts
    if ext in (".dol", ".rel", ".rso"):
        return "gamecube", facts
    if (reason := encrypted_program(path)):
        facts["note"] = "BLOCKED: " + reason
        return {b"SCE\0": "ps3", b"\x7fPKG": "ps3", b"XEX2": "xbox"}.get(head[:4], "psp"), facts

    # --- Mach-O ---
    if head[:4] in (b"\xfe\xed\xfa\xce", b"\xfe\xed\xfa\xcf", b"\xce\xfa\xed\xfe", b"\xcf\xfa\xed\xfe", b"\xca\xfe\xba\xbe"):
        return "macho", facts

    # --- Nintendo GameCube (GCM / ISO): magic 0xC2339F3D at 0x1C ---
    if len(head) >= 0x60 and head[0x1C:0x20] == b"\xc2\x33\x9f\x3d":
        facts.update({
            "game_id": _ascii(head[0:6]),
            "maker_code": _ascii(head[4:6]),
            "disc_id": head[6],
            "version": head[7],
            "title": _ascii(head[0x20:0x60]),
            "region_code": _ascii(head[3:4]),
        })
        return "gamecube", facts

    # --- Nintendo Wii (ISO): magic 0x5D1C9EA3 at 0x18 ---
    if len(head) >= 0x60 and head[0x18:0x1C] == b"\x5d\x1c\x9e\xa3":
        facts.update({
            "game_id": _ascii(head[0:6]),
            "disc_id": head[6],
            "version": head[7],
            "title": _ascii(head[0x20:0x60]),
        })
        return "wii", facts

    # --- Wii WBFS / RVZ ---
    if head[:4] == b"WBFS" or ext == ".wbfs":
        facts["container_format"] = "WBFS"
        return "wii", facts
    if head[:4] == b"RVZ\x01" or ext == ".rvz":
        facts["container_format"] = "RVZ"
        return "wii", facts

    # --- Nintendo Switch (NRO / NSP / XCI / NSO) ---
    if ext == ".nro" or (len(head) >= 0x14 and head[0x10:0x14] == b"NRO0"):
        facts["container_format"] = "NRO (homebrew executable)"
        return "switch", facts
    if ext == ".nso" or head[:4] == b"NSO0":
        facts["container_format"] = "NSO0"
        return "switch", facts
    if head[:4] == b"PFS0" or ext == ".nsp":
        facts["container_format"] = "NSP/PFS0 (encrypted titles require user-supplied keys)"
        return "switch", facts
    if (len(head) >= 0x104 and head[0x100:0x104] == b"HEAD") or ext == ".xci":
        facts["container_format"] = "XCI (encrypted titles require user-supplied keys)"
        return "switch", facts

    # --- PS3 and Xbox disc images ---
    if size > 0x8800 and _read_at(path, 0x8001, 5) == b"CD001" and any(n.upper().startswith("/PS3_GAME/") for n, _, _ in _iso_files(path, 2)):
        facts["container_format"] = "ISO 9660 (PS3)"
        facts["note"] = "BLOCKED: retail PS3 programs (EBOOT.BIN) are encrypted. This pipeline does not decrypt them."
        return "ps3", facts
    if ext in (".iso", ".xiso") and any(_read_at(path, at, 20) == b"MICROSOFT*XBOX*MEDIA" for at in (0x10000, 0x18310000, 0x2090000, 0xFDA0000)):
        facts["container_format"] = "Xbox disc image"
        return "xbox", facts

    # --- PSP disc image: the ISO 9660 system id says "PSP GAME" ---
    if size > 0x8800 and _read_at(path, 0x8001, 5) == b"CD001" and _read_at(path, 0x8008, 8) == b"PSP GAME":
        facts.update(_psp_disc_facts(path))
        return "psp", facts

    # --- PSP CSO / PBP ---
    if head[:4] == b"CISO" or ext == ".cso":
        facts["container_format"] = "CSO"
        return "ps2" if disc_system(path) == b"PLAYSTATION" else "psp", facts
    if head[:4] == b"\x00PBP" or ext == ".pbp":
        facts["container_format"] = "PBP (PS1/PSP container)"
        return "psp", facts

    # --- Xbox 360 XEX / OG Xbox XISO ---
    if head[:4] == b"XEX2" or ext == ".xex":
        facts["container_format"] = "XEX2"
        return "xbox", facts
    if ext == ".xiso":
        facts["container_format"] = "XISO"
        return "xbox", facts

    # --- Nintendo 3DS ---
    if (len(head) >= 0x104 and head[0x100:0x104] in (b"NCSD", b"NCCH")) or ext in (".3ds", ".cci", ".cxi", ".cia"):
        facts["container_format"] = ext.lstrip(".").upper()
        return "3ds", facts

    # --- Nintendo DS ---
    if ext in (".nds", ".dsi") and len(head) >= 0x100:
        facts.update({"title": _ascii(head[0:12]), "game_code": _ascii(head[12:16]), "maker_code": _ascii(head[16:18])})
        return "nds", facts

    # --- Game Boy Advance ---
    if ext == ".gba" and len(head) >= 0xC0:
        facts.update({"title": _ascii(head[0xA0:0xAC]), "game_code": _ascii(head[0xAC:0xB0]), "maker_code": _ascii(head[0xB0:0xB2])})
        return "gba", facts

    # --- Game Boy / Game Boy Color ---
    if ext in (".gb", ".gbc") and len(head) >= 0x150:
        cgb = head[0x143]
        facts.update({"title": _ascii(head[0x134:0x143]), "cgb_flag": hex(cgb)})
        return "gbc", facts

    # --- Nintendo 64 ---
    if head[:4] in (b"\x80\x37\x12\x40", b"\x37\x80\x40\x12", b"\x40\x12\x37\x80") or ext in (".z64", ".n64", ".v64"):
        order = {b"\x80\x37\x12\x40": "big (z64)", b"\x37\x80\x40\x12": "byteswapped (v64)", b"\x40\x12\x37\x80": "little (n64)"}.get(head[:4], "unknown")
        facts.update({"byte_order": order, "title": _ascii(head[0x20:0x34]) if len(head) >= 0x34 else ""})
        return "n64", facts

    # --- NES (iNES) ---
    if head[:4] == b"NES\x1a" or ext == ".nes":
        if head[:4] == b"NES\x1a" and len(head) >= 16:
            facts.update({"prg_banks_16k": head[4], "chr_banks_8k": head[5], "mapper": ((head[6] >> 4) | (head[7] & 0xF0))})
        return "nes", facts

    # --- SNES ---
    if ext in (".sfc", ".smc"):
        facts["copier_header"] = (size % 1024) == 512
        return "snes", facts

    # --- Sega Genesis / Mega Drive ---
    if (len(head) >= 0x110 and head[0x100:0x104] == b"SEGA") or ext in (".md", ".gen", ".smd"):
        if len(head) >= 0x190:
            facts.update({"title": _ascii(head[0x120:0x150]), "product_code": _ascii(head[0x180:0x18E])})
        return "genesis", facts

    # --- Dreamcast / Saturn ---
    if ext in (".cdi", ".gdi"):
        return "dreamcast", facts
    if ext == ".saturn":
        return "saturn", facts

    # --- PlayStation ISO hints (CD001 / SYSTEM.CNF) ---
    if ext in (".cue", ".bin", ".chd", ".iso"):
        if size > 0x8008 and _read_at(path, 0x8001, 5) == b"CD001":
            facts["iso9660"] = True
            pvd = _read_at(path, 0x8000, 0x80)
            vol = _ascii(pvd[40:72])
            if vol:
                facts["volume_id"] = vol
            cnf = next((_read_at(path, lba * 2048, n) for name, lba, n in _iso_files(path, 1) if name.upper() == "/SYSTEM.CNF"), b"")
            if b"BOOT2" in cnf:
                return "ps2", facts
            if b"BOOT" in cnf:
                return "ps1", facts
        if ext == ".iso":
            facts["note"] = "Disc image with no known console marker. Name the system before choosing a route."
            return "generic", facts
        return "ps1", facts

    return "generic", facts


def _apk_facts(apk: Path, run_fn, aapt_path: Path) -> dict:
    with zipfile.ZipFile(apk) as z:
        names = z.namelist()
        dex = sum(bool(re.fullmatch(r"classes\d*\.dex", n)) for n in names)
        libs = [n for n in names if re.fullmatch(r"lib/[\w-]+/[^/]+\.so", n)]
        abis = sorted({n.split("/")[1] for n in libs})
    raw = run_fn([aapt_path, "dump", "badging", apk], cwd=BASE)
    pkg = re.search(r"package: name='([\w.]+)'", raw)
    return {
        "package": pkg[1] if pkg else apk.stem,
        "dex_files": dex,
        "native_libraries": len(libs),
        "abis": abis,
    }


def write_intake(path: Path, run_fn=None, aapt_path: Path | None = None, folder: Path | None = None) -> Path:
    src = path.resolve(strict=True)
    if not src.is_file():
        raise ValueError(f"Expected a file: {src}")
    before = sha256_file(src)
    pid, facts = detect_platform(src)
    meta = PLATFORMS[pid]
    if pid == "apk" and run_fn and aapt_path and aapt_path.is_file():
        facts.update(_apk_facts(src, run_fn, aapt_path))
    if sha256_file(src) != before:
        raise ValueError("Input file changed during intake.")

    label = facts.get("package") or facts.get("title") or facts.get("game_id") or src.stem
    dest = (folder or (BASE / "output/intake")) / before
    dest.mkdir(parents=True, exist_ok=True)

    ready = [t for t in meta["re_tools"] if _installed(t)]
    missing = [t for t in meta["re_tools"] if t not in ready]

    ref = {
        "platform_id": pid,
        "platform_name": meta["name"],
        "cpu": meta["cpu"],
        "strategy": meta["strategy"],
        "re_tools": meta["re_tools"],
        "re_tools_ready": ready,
        "re_tools_missing": missing,
        "bench_targets": meta["bench_targets"],
        "label": label,
        "sha256": before,
        "bytes": src.stat().st_size,
        "source": str(src),
        "facts": facts,
    }
    (dest / "reference.json").write_text(json.dumps(ref, indent=2), "utf-8")

    screen = f"original = {meta['screen']}\nshape = {meta['shape']}\n" if meta["screen"] else "# The original has no fixed picture size.\n"
    port_toml = f"""# Universal Rom-2-Rust project manifest (generated by intake)
[project]
name = {json.dumps(label)}
platform = {json.dumps(pid)}
cpu = {json.dumps(meta['cpu'])}
strategy = {json.dumps(meta['strategy'])}
reference_path = {json.dumps(str(src))}
reference_sha256 = {json.dumps(before)}

[phases]
# RE phase: enable rea/ghidra/jadx/ffdec only while finding out how the original works.
re_tools = {json.dumps(ready)}
# Not installed on this PC. Do not search for these or retry them; ask the user if one is essential.
re_tools_missing = {json.dumps(missing)}

[widescreen]
# After the exact port: rom2rust widescreen RUST_PROJECT SOURCE_OR_WORK_FOLDER
{screen}method = {json.dumps(meta['wide'])}

[verification]
oracle_jsonl = "oracle/cases.jsonl"
parity_ledger = "parity.md"
bench_baseline = "bench/baseline.json"
bench_rust = "bench/rust.json"
bench_targets = {json.dumps(meta['bench_targets'])}
"""
    (dest / "port.toml").write_text(port_toml, "utf-8")

    parity = f"""# {label} ({meta['name']})

- **Platform**: `{pid}` — {meta['cpu']}
- **Strategy**: `{meta['strategy']}`
- **Reference SHA-256**: `{before}`
- **RE tools ready**: {', '.join(ready) or 'none'}
- **Not installed**: {', '.join(missing) or 'none'}
- **Benchmark targets**: {', '.join(meta['bench_targets'])}

Intake only. Record environment, exact inputs, reference observation, Rust observation, and evidence path. Only mark **Complete** after differential replay passes on both the reference and Rust build.

| ID | Category | Behavior | Reference | Rust | Evidence | State |
|---|---|---|---|---|---|---|
| START-01 | Startup | Initial boot / launch | Pending | Pending | Pending | Missing |
| INPUT-01 | Input | Primary controls / actions | Pending | Pending | Pending | Missing |
| INPUT-02 | Input | Android controller: buttons, sticks, triggers, unplug, focus loss | Pending | Pending | Pending | Missing |
| LOGIC-01 | Logic | Core deterministic subsystem | Pending | Pending | Pending | Missing |
| RENDER-01 | Video | First visible frame / layout | Pending | Pending | Pending | Missing |
| WIDE-01 | Widescreen | At the original width, still the same as the original | Pending | Pending | Pending | Missing |
| WIDE-02 | Widescreen | Gameplay fills a 16:9 and a 20:9 display, nothing stretched, missing or repeated | Pending | Pending | Pending | Missing |
| WIDE-03 | Widescreen | Nothing appears or vanishes in view, scores and menus in the right place | Pending | Pending | Pending | Missing |
| AUDIO-01 | Audio | Audio output / timing | Pending | Pending | Pending | Missing |
| SAVE-01 | Storage | Save / reload state | Pending | Pending | Pending | Missing |
| PERF-01 | Benchmark | Speed / memory vs baseline | Pending | Pending | Pending | Missing |
"""
    if not (dest / "parity.md").exists():
        (dest / "parity.md").write_text(parity, "utf-8")

    oracle_doc = """# Universal Oracle & Benchmark Contract

1. **Differential cases (`oracle/cases.jsonl`)** — one JSON object per line:
   ```json
   {"id": "case-001", "fn": "subsystem::entry", "args": [], "expected": {}, "error": null}
   ```
2. **Benchmark baseline/result (`bench/baseline.json` & `bench/rust.json`)**:
   ```json
   {
     "startup_ms": 120.0,
     "frame_time_p95_ms": 16.6,
     "throughput_ops_s": 10000.0,
     "memory_rss_mb": 256.0,
     "binary_size_kb": 4096.0
   }
   ```
3. Compare with:
   ```powershell
   rom2rust bench bench\\baseline.json bench\\rust.json
   ```
"""
    if not (dest / "oracle-schema.md").exists():
        (dest / "oracle-schema.md").write_text(oracle_doc, "utf-8")

    print(f"[{pid}] {meta['name']} | {label} | strategy={meta['strategy']}")
    print(f"SHA-256: {before}")
    print(f"Facts: {json.dumps(facts)}")
    print(f"RE tools ready: {', '.join(ready) or 'none'}")
    if missing:
        print(f"Not installed: {', '.join(missing)}")
    print(f"Wrote: {dest}")
    return dest


def intake(path, folder=None):
    """The intake command. A source folder is analysed by rust-anything; any other file by its header."""
    from pipeline import common as c
    source = Path(path).resolve()
    if not source.is_dir():
        return write_intake(Path(path), run_fn=c.run, aapt_path=c.ANDROID_SDK / "build-tools/36.0.0/aapt.exe", folder=folder)
    name = "source-" + source.name + "-" + hashlib.sha256(str(source).lower().encode()).hexdigest()[:10]
    dest = (Path(folder) if folder else c.OUTPUT / "intake") / name
    dest.mkdir(parents=True, exist_ok=True)
    print(c.run([c.RUST_ANYTHING, "analyze", source, "-o", dest / "plan.md"], cwd=dest)[-1500:])
    print("[source]", source)
    print("Wrote:", dest / "plan.md")
    return dest
