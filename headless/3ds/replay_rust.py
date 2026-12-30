"""Capture libretro output in the same format as headless/common/common.h."""
import ctypes as c
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import wave
import zlib

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / 'common'))
from checks import fnv

KEYS = "A B SELECT START RIGHT LEFT UP DOWN R L X Y".split()
IDS = [8, 0, 2, 3, 7, 6, 4, 5, 11, 10, 9, 1]
HEADER = 'frame\tkeys\ttouch\tstick\tpicture\n'


def png(rgb):
    def chunk(tag, data):
        return struct.pack('>I', len(data)) + tag + data + struct.pack('>I', zlib.crc32(tag + data))
    rows = [b'\0' + rgb[i:i+1200] for i in range(0, len(rgb), 1200)]
    stream = b'\x78\x01' + b''.join(struct.pack('<BHH', i == 479, len(row), 65535-len(row)) + row
                                     for i, row in enumerate(rows))
    stream += struct.pack('>I', zlib.adler32(b''.join(rows)))
    return (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR',struct.pack('>II5B',400,480,8,2,0,0,0))
            + chunk(b'IDAT',stream) + chunk(b'IEND',b''))


class Fault(RuntimeError):
    """The Rust player stopped executing the game."""


class Game(c.Structure):
    _fields_ = [('path',c.c_char_p),('data',c.c_void_p),('size',c.c_size_t),('meta',c.c_char_p)]


def capture(dll, image, dest, frames, changes):
    lib = c.CDLL(str(dll))
    held, pictures, samples = 0, [], []
    @c.CFUNCTYPE(None, c.c_void_p,c.c_uint,c.c_uint,c.c_size_t)
    def video(ptr,w,h,pitch):
        if not ptr or (w,h,pitch)!=(400,480,1600):
            return
        data = c.string_at(ptr, h*pitch)
        rgb = bytearray(w*h*3)
        rgb[0::3],rgb[1::3],rgb[2::3] = data[2::4],data[1::4],data[0::4]
        # Only the two physical screens, zero-filled gutters as in drawScreen.
        for y in range(240,480):
            for x in (0,360):
                i = (400*y+x)*3
                rgb[i:i+120] = bytes(120)
        pictures.append(bytes(rgb))

    @c.CFUNCTYPE(c.c_size_t,c.c_void_p,c.c_size_t)
    def audio(ptr,n):
        samples.append(c.string_at(ptr, n*4))
        return n

    @c.CFUNCTYPE(None)
    def poll():
        pass

    @c.CFUNCTYPE(c.c_int16,c.c_uint,c.c_uint,c.c_uint,c.c_uint)
    def state(port,device,index,key):
        return (held >> IDS.index(key)) & 1 if device==1 and key in IDS else 0

    lib.retro_init()
    lib.retro_set_video_refresh(video)
    lib.retro_set_audio_sample_batch(audio)
    lib.retro_set_input_poll(poll)
    lib.retro_set_input_state(state)
    lib.retro_load_game.restype = c.c_bool
    lib.rom2rust_fault.restype = c.c_char_p
    game = Game(str(image).encode(),None,0,None)
    try:
        if not lib.retro_load_game(c.byref(game)):
            raise RuntimeError('Rust runtime rejected the input image')
        with (dest/'frames.tsv').open('w', newline='') as trace, wave.open(str(dest/'sound.wav'),'wb') as sound:
            sound.setparams((2,2,32728,0,'NONE','not compressed'))
            trace.write(HEADER)
            for frame in range(1,frames+1):
                held = changes.get(frame,held)
                lib.retro_run()
                fault = lib.rom2rust_fault()
                if fault:
                    raise Fault(f'frame {frame}: {fault.decode()}')
                if len(pictures)!=1 or not samples:
                    raise RuntimeError(f'Incomplete frame {frame}')
                rgb = pictures.pop()
                sound.writeframesraw(b''.join(samples))
                samples.clear()
                trace.write(f'{frame}\t{held}\t-\t0,0\t{fnv(rgb)}\n')
                if frame == frames:
                    (dest/f'{frame:06}.png').write_bytes(png(rgb))
        lib.retro_unload_game()
    finally:
        lib.retro_deinit()


def compare(work, args, exe):
    if args.frames < 1 or (args.fixture and args.image):
        raise ValueError('Choose one input and a positive frame count')
    session = Path(tempfile.mkdtemp(prefix='replay-',dir=work))
    print('Replay',session,flush=True)
    image = args.image
    if args.fixture:
        sys.path.insert(0,str(HERE/'tests'))
        from test_headless import build_program, as_3dsx
        image = session/'probe.3dsx'
        image.write_bytes(as_3dsx(build_program(session)))
    image = image.resolve(strict=True)
    base, port = session/'original',session/'rust'
    port.mkdir()
    cmd = [HERE/'3ds-headless.exe',image,'--out',base,'--frames',str(args.frames),'--at',str(args.frames)]
    changes = {}
    if args.input:
        for row in args.input.read_text().splitlines():
            if not row.strip():
                continue
            number, keys = row.split()
            changes[int(number)] = 0 if keys=='-' else sum(1 << KEYS.index(k) for k in set(keys.split('+')))
        cmd.extend(['--input',args.input.resolve()])
    subprocess.run(cmd,cwd=session,check=True,timeout=120+args.frames)
    if len((base/'frames.tsv').read_text().splitlines()) != args.frames+1:
        raise RuntimeError('Reference run did not reach the requested length')
    os.chdir(port)
    try:
        capture(work/'target/release/azahar_libretro.dll',image,port,args.frames,changes)
    except Fault as e:
        # Its last picture stays on the screen, so frames after this prove nothing.
        return finish(session, f'FAULT: the Rust player stopped at {e}\nPARITY: NOT COMPARED\n', 1)
    report = subprocess.run([exe,'emu-parity',base,port,'0'],capture_output=True,text=True)
    text, code = report.stdout+report.stderr, report.returncode
    if code == 0 and len(pictures(base)) < 2:
        text += 'INCONCLUSIVE: the original showed one picture all the time. Use more frames.\n'
        code = 2
    return finish(session, text, code)


def pictures(run):
    return {row.split('\t')[4] for row in (run/'frames.tsv').read_text().splitlines()[1:]}


def finish(session, text, code):
    (session/'comparison.txt').write_text(text)
    print(text)
    return code

