"""Build a supplied Rust 3DS runtime in a project-local, isolated workspace."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import runtime_compat

HERE = Path(__file__).resolve().parent
PIPELINE = HERE.parents[1]
EXE = PIPELINE / 'rust/target/release/rom2rust.exe'


def run(*args, cwd, **kwargs):
    return subprocess.run(list(map(str, args)), cwd=cwd, check=True, **kwargs)


def stage(project, runtime):
    if not (project / 'cards/.rom2rust/cpp_run.json').is_file():
        raise ValueError('Expected a C++ project with a completed drafting pass')
    unit = 'src/core/arm/skyeye_common/armsupp.cpp'
    evidence = json.loads(run(EXE,'check-cpp',project/'cards',unit,cwd=PIPELINE,
                              capture_output=True,text=True).stdout)
    verified = next((c for c in evidence['checks'] if c['name']=='ARMul_UnsignedAbsoluteDifference'
                     and c['error'] is None and c['exhaustive'] and c['cases']==65536),None)
    if verified is None:
        raise RuntimeError('No exhaustive match for ARM byte differences')
    media = (verified['rust'] + '\n' + (HERE/'arm_media.rs').read_text()).encode()
    files = [runtime / 'Cargo.toml', runtime / 'Cargo.lock']
    files.extend(sorted(p for p in (runtime/'crates').rglob('*') if p.is_file()))
    h = hashlib.sha256()
    h.update(b'fast-interp-v1')
    for path in files:
        h.update(path.relative_to(runtime).as_posix().encode() + b'\0')
        h.update(hashlib.sha256(path.read_bytes()).digest())
    work = project / 'runtime' / h.hexdigest()[:16]
    work.mkdir(parents=True, exist_ok=True)
    manifest = work / 'provenance.json'
    previous = json.loads(manifest.read_text())['files'] if manifest.exists() else {}
    hashes = {}
    def install(key,data):
        dest = work / key
        dest.parent.mkdir(parents=True, exist_ok=True)
        hashes[key] = hashlib.sha256(data).hexdigest()
        if dest.exists():
            current = hashlib.sha256(dest.read_bytes()).hexdigest()
            if current == hashes[key]:
                return
            if current != previous.get(key):
                raise ValueError(f'Workspace changed, preserving {dest.name}')
        dest.write_bytes(data)
    for path in files:
        rel = path.relative_to(runtime)
        install(rel.as_posix(),runtime_compat.adapt(rel,path.read_bytes()))
    install('crates/azahar-cpu/src/verified_media.rs',media)
    install('crates/azahar-core/src/loader/exefs.rs',(HERE/'exefs.rs').read_bytes())
    (work/'provenance.json').write_text(json.dumps({
        'runtime': 'supplied Rust workspace', 'source_digest':h.hexdigest(),
        'generated_port': False, 'manifest': 'Cargo.toml', 'files':hashes, 'backend':'FastInterp',
        'integrated':{'source':unit,'evidence':verified}
    }, indent=2))
    run('cargo','test','--locked','--release','-p','azahar-cpu','--lib','verified_media::usad8_and_usada8',
        cwd=work)
    run('cargo','test','--locked','--release','-p','azahar-core','--lib','exefs::reverse_lzss',cwd=work)
    return work


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('project', type=Path)
    ap.add_argument('runtime', type=Path)
    ap.add_argument('--android', action='store_true')
    ap.add_argument('--fixture', action='store_true')
    ap.add_argument('--image', type=Path)
    ap.add_argument('--input', type=Path)
    ap.add_argument('--frames', type=int, default=4)
    args = ap.parse_args()
    work = stage(args.project.resolve(), args.runtime.resolve())
    print(work, flush=True)
    run('cargo','build','--locked','--release','-p','azahar-cli','-p','azahar-libretro',cwd=work)
    if args.android:
        from package_rust import package
        package(work)
    if args.fixture or args.image:
        from replay_rust import compare
        return compare(work, args, EXE)


if __name__ == '__main__':
    sys.exit(main())

