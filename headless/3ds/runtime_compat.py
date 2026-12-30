"""Compatibility edits for the supplied 2127.0.1 runtime, applied only in staging."""
from pathlib import Path
FIXES = {
    'azahar-core/src/memory.rs': [
        ('sys.map_static_regions(is_new_3ds);','''sys.map_static_regions(is_new_3ds);
        // Match the headless runner's default epoch in 3DS milliseconds.
        let start = (946_684_800u64 + 2_208_988_800) * 1000;
        for offset in [0x20,0x40] {sys.shared_page[offset..offset+8].copy_from_slice(&start.to_le_bytes());}'''),
    ],
    'azahar-video/src/lib.rs': [
        ('''let Some(raw) = mem.read_physical(paddr, total_bytes) else {
            return;
        };''','''// GSP SetBufferSwap carries a guest virtual address.
        if total_bytes > 16*1024*1024 || (stride_bytes as usize) < height*bpp {return}
        let mut raw = vec![0; total_bytes];
        if mem.read_bytes(paddr, &mut raw).is_err() {return}'''),
    ],
    'azahar-libretro/src/lib.rs': [
        # The player went on drawing its last picture after a fault. Keep the
        # first fault, so that a comparison can stop there.
        ('    cheats: Vec<LibretroCheat>,\n    env_cb', '    cheats: Vec<LibretroCheat>,\n    fault: Option<CString>,\n    env_cb'),
        ('            cheats: Vec::new(),','            cheats: Vec::new(),\n            fault: None,'),
        ('let ctx = self.app_core.context_mut();\n                    if let Some(new_tls)',
         '''let (at, thumb) = (self.app_core.context().gpr[15], self.app_core.context().cpsr & 0x20 != 0);
                    let fault = match &res {
                        Ok(HaltReason::UndefinedInstruction(word)) => Some(format!(
                            "unsupported {} instruction {word:#x} at {:#010x}",
                            if thumb {"Thumb"} else {"ARM"}, at.wrapping_sub(if thumb {2} else {4}))),
                        Ok(HaltReason::Breakpoint) => Some(format!("breakpoint near {at:#010x}")),
                        Err(e) => Some(format!("{e}, near {at:#010x}")),
                        _ => None,
                    };
                    if self.fault.is_none() {self.fault = fault.and_then(|f| CString::new(f).ok());}
                    let ctx = self.app_core.context_mut();
                    if let Some(new_tls)'''),
        ('#[unsafe(no_mangle)]\npub extern "C" fn retro_run() {',
         '''/// The first fault of the loaded game, or null. Valid until the next load or deinit.
#[unsafe(no_mangle)]
pub extern "C" fn rom2rust_fault() -> *const c_char {
    let guard = GLOBAL_LIBRETRO_STATE.lock();
    guard.as_ref().and_then(|s| s.fault.as_ref()).map_or(std::ptr::null(), |f| f.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn retro_run() {'''),
        ('let mut remaining = self.cycles_per_frame;', '''let mut remaining = self.cycles_per_frame;
            let mut sound_running = self.os.kernel.csnd_active;'''),
        ('let reason = {','let before = self.app_core.context().cycles_executed;\n                let reason = {'),
        ('remaining -= slice;', '''let slice = self.app_core.context().cycles_executed.saturating_sub(before).clamp(1,slice);
                remaining -= slice;
                if !sound_running && self.os.kernel.csnd_active {
                    sound_running = true;
                    self.audio_ticks = 0;
                    self.audio_start = (self.cycles_per_frame-remaining) * 4_481_136 / self.cycles_per_frame;
                }
                if self.os.kernel.waiting_vblank {
                    self.os.kernel.waiting_vblank = false;
                    for event in self.timing.advance(slice+remaining) {
                        if event == TimingEventKind::VBlank {
                            self.timing.schedule_after(self.cycles_per_frame, TimingEventKind::VBlank);
                        }
                    }
                    break;
                }'''),
        ('cycles_per_frame: u64,','cycles_per_frame: u64,\n    audio_ticks: u64,\n    audio_start:u64,'),
        ('cycles_per_frame: clock / SCREEN_REFRESH_HZ,','cycles_per_frame: 4_481_136,\n            audio_ticks: 0, audio_start:0,'),
        ('let mixed = self.os.dsp.mix_frame();','''self.audio_ticks += 4_481_136 - std::mem::take(&mut self.audio_start);
        let quantum = SAMPLES_PER_FRAME as u64 * 4096 * 2;
        while self.audio_ticks >= quantum {
        self.audio_ticks -= quantum;
        let mixed = self.os.dsp.mix_frame();'''),
        ('\n    }\n}\n\nstatic GLOBAL_LIBRETRO_STATE:', '\n        }\n    }\n}\n\nstatic GLOBAL_LIBRETRO_STATE:'),
        ('let mut state = LIBRETRO_STATE.lock();\n    state.rom_loaded = false;\n    state.frame_count = 0;', 'retro_deinit();'),
    ],
    'azahar-cli/src/main.rs': [
        ('let _ = k.schedule_core_thread(1,', 'let sys_ctx = self.sys_core.context_mut();\n                    let _ = k.schedule_core_thread(1,'),
    ],
    'azahar-hle-services/src/lib.rs': [
        ('let shm_handle = *self.shared_mem_handle.get_or_insert_with(|| {',
         '''ctx.kernel.vblank_event = Some(cmd_buf[3]);
                let shm_handle = *self.shared_mem_handle.get_or_insert_with(|| {'''),
        ('env.register(Box::new(GspGpuService::default()));',
         'env.register(Box::new(GspGpuService::default()));\n        env.register(Box::new(IrReset::default()));\n        env.register(Box::new(Csnd::default()));'),
        ('pub trait ServiceModule:',Path(__file__).with_name('ir_handles.rs').read_text()+Path(__file__).with_name('csnd.rs').read_text()+'\npub trait ServiceModule:'),
        ('target: &mut KernelObject,','kernel: &mut KernelSystem,\n        target: &mut KernelObject,'),
        ('kernel: &mut self.kernel,','kernel,'),
        ('self.kernel.handles.get(cmd_buf[3])','kernel.handles.get(cmd_buf[3])'),
        ('#[derive(Debug, Default)]\nuse artic_network', 'use artic_network'),
        ('pub struct AptService {', '#[derive(Debug, Default)]\npub struct AptService {'),
        ('#[derive(Debug)]\n/// Combined Artic', '/// Combined Artic'),
        ('pub struct OsEnvironment {', '#[derive(Debug)]\npub struct OsEnvironment {'),
        ('u32::from(command_id)', '(command_id as u32)'),
        ('impl OsEnvironment {\n    /// Exports a compact', '#[cfg(any())]\nimpl OsEnvironment {\n    /// Exports a compact'),
    ],
    'azahar-audio/src/lib.rs': [
        ('Self::new(NATIVE_SAMPLE_RATE * 2)', 'Self::new(NATIVE_SAMPLE_RATE as usize * 2)'),
    ],
    'azahar-cpu/src/lib.rs': [
        ('match (l_bit, sh) {','''match (l_bit, sh) {
                (false, 2) if rd < 14 && rd % 2 == 0 => {
                    let lo = mem.read_u32(addr)?;
                    let hi = mem.read_u32(addr.wrapping_add(4))?;
                    self.ctx.gpr[rd] = lo;
                    self.ctx.gpr[rd+1] = hi;
                }
                (false, 3) if rd < 14 && rd % 2 == 0 => {
                    mem.write_u32(addr,self.ctx.gpr[rd])?;
                    mem.write_u32(addr.wrapping_add(4),self.ctx.gpr[rd+1])?;
                }'''),
        ('pub mod jit_cranelift;', 'pub mod jit_cranelift;\n#[allow(non_snake_case)] mod verified_media;'),
        ('if !self.condition_passed(cond) {\n            return Ok(None);\n        }',
         'if !self.condition_passed(cond) || verified_media::execute(instr, &mut self.ctx.gpr) {\n            return Ok(None);\n        }'),
        ('u64::from((instr & 0xFFFF).count_ones())','(instr & 0xFFFF).count_ones() as u64'),
        ('self.cranelift_jit\n            .as_ref()\n            .map_or((0, 0), |cj| (cj.blocks_compiled, cj.native_invocations))','(0, 0)'),
    ],
    'azahar-core/src/hle/kernel.rs': [
        ('pub struct KernelSystem {','pub struct KernelSystem {\n    pub vblank_event: Option<Handle>,\n    pub waiting_vblank: bool, pub csnd_active: bool,'),
        ('handles: HandleTable::new(),','handles: HandleTable::new(),\n            vblank_event: None, waiting_vblank: false, csnd_active:false,'),
        ('0x24 => {\n                match self.handles', '''0x24 => {
                self.waiting_vblank = Some(cpu_gpr[0]) == self.vblank_event && (cpu_gpr[2] | cpu_gpr[3]) != 0;
                match self.handles'''),
        ('target: &mut KernelObject,','kernel: &mut KernelSystem,\n        target: &mut KernelObject,'),
        ('ipc.send_sync_request(&mut obj,','ipc.send_sync_request(self, &mut obj,'),
        ('let addr0 = cpu_gpr[1];','let mut addr0 = cpu_gpr[1];'),
        ('if mem.map_fcram(addr0, fcram_off, size as usize).is_err() {',
         '''if addr0 == 0 {
                        let base = if cpu_gpr[0] & 0x10000 != 0 { vaddr::LINEAR_HEAP_BASE_O3DS } else { vaddr::HEAP_BASE };
                        addr0 = base.wrapping_add(fcram_off as u32);
                    }
                    if mem.map_fcram(addr0, fcram_off, size as usize).is_err() {'''),
        ('match svc_num {','''if std::env::var_os("ROM2RUST_TRACE_SVC").is_some() {
            eprintln!("svc {svc_num:x} pc={:x} args={:x?} cmd={:x?}",cpu_gpr[15],&cpu_gpr[..4],mem.read_u32(tls_addr+0x80));
        }
        match svc_num {'''),
        ('self.handles.get(cpu_gpr[0]).cloned()', 'self.handles.get(cpu_gpr[0])'),
    ],
    'azahar-core/src/loader/plugin_3gx.rs': [
        ('RomFsArchive::parse(&self.romfs_bytes)', 'RomFsArchive::from_bytes(self.romfs_bytes.clone())'),
        ('let mut archive = self.open_romfs()', 'let archive = self.open_romfs()'),
        ('archive.read_file_by_path(path).ok()', 'archive.read_file(path, 0, usize::MAX).ok().map(<[u8]>::to_vec)'),
    ],
    'azahar-core/src/loader/romfs.rs': [
        ('let hdr: &RomFsHeader = from_bytes(hdr_slice);','let hdr: RomFsHeader = *from_bytes(hdr_slice);'),
        ('archive.traverse_dir(l3_base, hdr, 0, "")','archive.traverse_dir(l3_base, &hdr, 0, "")'),
    ],
    'azahar-core/src/loader/mod.rs': [
        ('use crate::loader::lz77::decompress_lz77;', 'mod exefs;'),
        ('decompress_lz77(raw_code)?','exefs::expand(raw_code,mem.fcram.len())?'),
        ('exhdr.rodata_segment.address, text_len,','exhdr.rodata_segment.address, exhdr.text_segment.num_max_pages as usize * 4096,'),
        ('exhdr.data_segment.address, text_len + ro_len,','exhdr.data_segment.address, (exhdr.text_segment.num_max_pages as usize + exhdr.rodata_segment.num_max_pages as usize) * 4096,'),
        ('pub arm11_kernel_caps: [u32; 28],','pub arm11_kernel_caps: [u32; 28],\n    pub kernel_reserved: [u8; 0x10],'),
        ('''let total_size = (hdr.code_size as usize)
        .saturating_add(hdr.rodata_size as usize)
        .saturating_add(hdr.data_size as usize);''',
         '''let code = hdr.code_size as usize;
    let ro = hdr.rodata_size as usize;
    let ro_start = code.next_multiple_of(0x1000);
    let data_start = ro_start + ro.next_multiple_of(0x1000);
    let total_size = data_start + (hdr.data_size as usize).next_multiple_of(0x1000);
    if hdr.bss_size > hdr.data_size || total_size > mem.fcram.len() {
        return Err(CoreError::InvalidFormat("invalid 3DSX segments"));
    }'''),
        ('mem.write_bytes(entry_vaddr, payload)?;', '''mem.write_bytes(entry_vaddr, &payload[..code])?;
    if ro != 0 { mem.write_bytes(entry_vaddr + ro_start as u32, &payload[code..code+ro])?; }
    if initialized_data_size != 0 {
        mem.write_bytes(entry_vaddr + data_start as u32, &payload[code+ro..])?;
    }'''),
    ],
    # Keep the declared 32-byte table offset and explicit alignment.
    'azahar-core/src/loader/bundle.rs': [
        ('pub reserved: u64,',''),
        ('pub total_size: u64,','pub reserved: u32,\n    pub total_size: u64,'),
    ],
}


def adapt(path, data):
    if path.suffix == '.rs':
        data = data.replace(b'\r\n', b'\n')
    if path.as_posix() == 'crates/azahar-hle-services/src/lib.rs':
        data = data.replace(b'base + 0x20 + (idx * 0x10)',b'base + 0x28 + (idx * 0x10)')
        for value in (b'input', b'self.state'):
            old = b'base + 16..base + 20].copy_from_slice(&'+value+b'.buttons.to_le_bytes());'
            data = data.replace(old,b'base + 16..base + 20].copy_from_slice(&(idx as u32).to_le_bytes());\n'
                                b'        mem.fcram[base + 28..base + 32].copy_from_slice(&'+value+b'.buttons.to_le_bytes());')
        data = data.replace(b'let touch_entry =',b'mem.fcram[touch_base+16..touch_base+20].copy_from_slice(&(idx as u32).to_le_bytes());\n        let touch_entry =')
    if path.as_posix() == 'crates/azahar-video/src/hw_wgpu.rs':
        # Software renderer only. Retain hardware command types, omit the
        # incomplete desktop shader cache and renderer.
        data = (data[:data.index(b'pub enum MsaaSamples')].rsplit(b'#[derive',1)[0]
                + data[data.index(b'/// Queued hardware draw'):data.index(b'/// Hardware-accelerated')])
    if path.as_posix().startswith('crates/azahar-video/src/'):
        import re
        data = re.sub(rb'f32::from\(([^;\n]+? & 0xFF)\) / 255.0',rb'(\1) as f32 / 255.0',data)
        data = data.replace(b'transformed[', b'expanded_screen_verts[')
    if path.as_posix() == 'crates/azahar-cpu/src/lib.rs':
        # Use the supplied default FastInterp backend. Its experimental
        # Cranelift backend targets a different API than the locked crates.
        data = data.replace(b'\r\n', b'\n')
        for token in (b'pub mod jit_cranelift;', b'cranelift_jit: Option<', b'let cranelift_jit =',
                      b'            cranelift_jit,', b'if self.mode == ExecutionMode::CraneliftJit',
                      b'if let Some(ref mut cj) = self.cranelift_jit'):
            if token not in data:
                raise ValueError('Unsupported CPU revision')
            data = data.replace(token, b'#[cfg(any())]\n' + token)
    edits = FIXES.get(path.as_posix().removeprefix('crates/'), [])
    for old, new in edits:
        if data.count(old.encode()) != 1:
            raise ValueError(f'Unsupported runtime revision in {path}')
        data = data.replace(old.encode(), new.encode())
    return data

