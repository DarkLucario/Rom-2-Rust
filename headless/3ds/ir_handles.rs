// Shared memory and event ownership for the IR reset service.
// C-stick sampling and periodic update events still require a scheduler.
#[derive(Debug,Default)]
struct IrReset {
    handles: Option<(Handle,Handle)>,
    period_ms: u32,
    raw: bool,
}

impl ServiceModule for IrReset {
    fn name(&self) -> &'static str {"ir:rst"}
    fn handle_sync_request(&mut self, cmd:&mut [u32;64], ctx:&mut ServiceContext<'_>) {
        let id=IpcHeader(cmd[0]).command_id();
        match id {
            1 => {
                let (shared,event)=*self.handles.get_or_insert_with(|| {
                    let offset=ctx.kernel.alloc_fcram_block(4096);
                    let memory=KernelSharedMemory{name:"IRRST:SharedMemory".into(), fcram_offset:offset, size:4096};
                    let event=KernelEvent::new(ResetType::OneShot,"IRRST:Update");
                    (ctx.kernel.handles.create(KernelObject::SharedMemory(Arc::new(Mutex::new(memory)))),
                    ctx.kernel.handles.create(KernelObject::Event(Arc::new(Mutex::new(event)))))
                });
                cmd[0]=IpcHeader::make_reply(id,1,3).0;
                cmd[2]=0x04000010;
                cmd[3]=shared;
                cmd[4]=event;
            }
            2|3 => {
                self.period_ms=if id==2 {cmd[1]} else {0};
                self.raw=id==2 && cmd[2]!=0;
                cmd[0]=IpcHeader::make_reply(id,1,0).0;
            }
            _ => {cmd[1]=ResultCode::new(27,4,1,1015).0;return;}
        }
        cmd[1]=ResultCode::SUCCESS.0;
    }
}
