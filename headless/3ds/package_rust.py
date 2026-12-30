"""Build and sign an ARM64 Android probe for the staged Rust libretro core."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import zipfile

HERE = Path(__file__).resolve().parent


def package(work):
    src = HERE/'android'
    sdk = Path(os.environ.get('ANDROID_HOME',Path(os.environ['LOCALAPPDATA'])/'Android/Sdk'))
    ndk = max((d for d in (sdk/'ndk').iterdir() if (d/'source.properties').is_file()),
              key=lambda d: tuple(map(int,d.name.split('.'))))
    tools = max((d for d in (sdk/'build-tools').iterdir() if (d/'lib/d8.jar').is_file()),
                key=lambda d: tuple(map(int,d.name.split('.'))))
    jar = sdk/'platforms/android-36/android.jar'
    cc = ndk/'toolchains/llvm/prebuilt/windows-x86_64/bin/clang.exe'
    out = work/'android'
    libs = out/'libs/arm64-v8a'
    libs.mkdir(exist_ok=True, parents=True)
    env = dict(os.environ, ANDROID_NDK_HOME=str(ndk))
    def run(*cmd, cwd=out):
        subprocess.run(list(map(str,cmd)),check=True,cwd=cwd,env=env)
    run('cargo','ndk','-t','arm64-v8a','--platform','26','-o',out/'libs','rustc','--locked','--release',
        '-p','azahar-libretro','--lib','--','-C','link-arg=-lc++_static','-C','link-arg=-lc++abi',
        '-C','link-arg=-lm','-C','link-arg=-Wl,-z,defs,-z,max-page-size=16384',cwd=work)
    run(cc,'--target=aarch64-linux-android26','-O2','-fPIC','-shared','-Wl,-z,defs,-z,max-page-size=16384',
        src/'bridge.c','-L',libs,'-lazahar_libretro','-o',libs/'libbridge.so')
    sys.path.insert(0,str(HERE/'tests'))
    from test_headless import build_program, as_3dsx
    with tempfile.TemporaryDirectory(dir=out) as tmp:
        tmp=Path(tmp)
        (tmp/'assets').mkdir()
        (tmp/'assets/probe.3dsx').write_bytes(as_3dsx(build_program(tmp)))
        run(tools/'aapt2.exe','link','-I',jar,'--manifest',src/'AndroidManifest.xml','-A','assets','-o','base.apk',cwd=tmp)
        run('javac','--release','8','-encoding','UTF-8','-classpath',jar,'-d',tmp,src/'Player.java',cwd=tmp)
        run('java','-cp',tools/'lib/d8.jar','com.android.tools.r8.D8','--lib',jar,'--min-api','26',
            '--output',tmp,*tmp.rglob('*.class'),cwd=tmp)
        with zipfile.ZipFile(tmp/'base.apk','a',compression=zipfile.ZIP_DEFLATED) as apk:
            apk.write(tmp/'classes.dex','classes.dex')
            for so in ('libazahar_libretro.so','libbridge.so'):
                apk.write(libs/so,'lib/arm64-v8a/'+so)
        run(tools/'zipalign.exe','-f','4','base.apk','aligned.apk',cwd=tmp)
        key = Path.home()/'.android/debug.keystore'
        sign = ['java','-jar',tools/'lib/apksigner.jar']
        apk = out/'AzaharRustProbe.apk'
        run(*sign,'sign','--ks',key,'--ks-key-alias','androiddebugkey','--ks-pass','pass:android',
            '--out',apk,tmp/'aligned.apk')
        run(*sign,'verify','--verbose',apk)
        print('Signed debug APK',apk)

