// CSND initialization and channel ownership. Playback commands still need
// the command-list interpreter and mixer.
#[derive(Debug,Default)]
struct Csnd { handles: Option<(Handle,Handle)> }

impl ServiceModule for Csnd {
    fn name(&self) -> &'static str {"csnd:SND"}
    fn handle_sync_request(&mut self, cmd:&mut [u32;64], ctx:&mut ServiceContext<'_>) {
        let id=IpcHeader(cmd[0]).command_id();
        match id {
            1 if (1..=0x100000).contains(&cmd[1]) => {
                let (mutex,shared)=*self.handles.get_or_insert_with(|| {
                    let size=(cmd[1] as usize).next_multiple_of(4096);
                    let offset=ctx.kernel.alloc_fcram_block(size);
                    let memory=KernelSharedMemory{name:"CSND:SharedMemory".into(), fcram_offset:offset, size};
                    let lock=azahar_core::hle::kernel::KernelMutex::new(false,None);
                    (ctx.kernel.handles.create(KernelObject::Mutex(Arc::new(Mutex::new(lock)))),
                    ctx.kernel.handles.create(KernelObject::SharedMemory(Arc::new(Mutex::new(memory)))))
                });
                ctx.kernel.csnd_active=true;
                cmd[0]=IpcHeader::make_reply(id,1,3).0;
                cmd[2]=0x04000000;
                cmd[3]=mutex;
                cmd[4]=shared;
            }
            2 => {
                ctx.kernel.csnd_active=false;
                cmd[0]=IpcHeader::make_reply(id,1,0).0;
            }
            _ => {cmd[1]=ResultCode::new(27,4,1,1015).0;return;}
        }
        cmd[1]=ResultCode::SUCCESS.0;
    }
}
