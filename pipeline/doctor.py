"""rom2rust doctor: is everything installed?"""
import shutil

from pipeline.common import *


def _newest(folder, needs):
    """The newest version in a folder of the Android SDK that has this file."""
    found = [p for p in folder.glob('*/' + needs) if p.is_file()]
    return max(found, key=lambda p: [int(x) for x in re.findall(r'\d+', p.relative_to(folder).parts[0])], default=folder / '*' / needs)


def checks():
    """Yield (state, name, detail) rows. CHECK: something that the pipeline needs is missing. INFO: only some commands need it."""
    for cmd in ('cargo', 'rustup', 'python'):
        exe = shutil.which(cmd)
        yield ('OK' if exe else 'CHECK', cmd, exe or 'Missing from PATH')
    for state, name, path in [
        ('CHECK', 'Android compiler', _newest(ANDROID_SDK / 'ndk', 'toolchains/llvm/prebuilt/windows-x86_64/bin/clang.exe')),
        ('CHECK', 'Ghidra', TOOLS / 'ghidra/support/analyzeHeadless.bat'),
        ('CHECK', 'GBA emulator', EMULATORS['.gba']),
        ('CHECK', 'DS emulator', EMULATORS['.nds']),
        ('CHECK', 'PSP emulator', EMULATORS['.iso']),
        ('CHECK', '3DS emulator', EMULATORS['.3ds']),
        ('CHECK', 'PlayStation 2 emulator', EMULATORS['.chd']),
        ('INFO', 'Java platform', _newest(ANDROID_SDK / 'platforms', 'android.jar')),
        ('INFO', 'APK metadata', _newest(ANDROID_SDK / 'build-tools', 'aapt.exe')),
        ('INFO', 'ADB', ANDROID_SDK / 'platform-tools/adb.exe'),
        ('INFO', 'JADX', TOOLS / 'jadx/bin/jadx.bat'),
        ('INFO', 'APKTool', TOOLS / 'apktool/apktool.jar'),
        ('INFO', 'Source folder analysis', RUST_ANYTHING),
        ('INFO', 'Start of the local model server', TOOLS / 'start-router.ps1')]:
        yield ('OK' if path.is_file() else state, name, str(path) if path.is_file() else f'Missing: {path}')
    java = shutil.which('java')
    yield ('OK' if java else 'INFO', 'java', java or 'Missing from PATH. Ghidra and the Android app need it')
