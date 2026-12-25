ENTRY(start)
PHDRS { all PT_LOAD FLAGS(7); }  /* without the file header, which would end up in memory that belongs to the console */
SECTIONS {
  . = 0x08804000;
  .text : { *(.text*) } :all
  .sceStub.text : { KEEP(*(.sceStub.text)) }
  .rodata.sceModuleInfo : { KEEP(*(.rodata.sceModuleInfo)) }
  .lib.stub : { __stubs = .; KEEP(*(.lib.stub)) __stubs_end = .; }
  .rodata : { KEEP(*(.rodata.sceNid)) *(.rodata*) }
  .data : { *(.data*) }
  .bss : { *(.bss*) *(COMMON) }
  /DISCARD/ : { *(.reginfo) *(.MIPS.abiflags) *(.pdr) *(.comment) *(.eh_frame*) }
}
