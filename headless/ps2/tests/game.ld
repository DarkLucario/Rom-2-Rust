ENTRY(start)
SECTIONS {
  . = 0xBFC00000;
  .all : { KEEP(*(.start)) *(.text*) *(.rodata*) *(.data*) *(.bss*) }
  /DISCARD/ : { *(.reginfo) *(.MIPS.abiflags) *(.pdr) *(.comment) *(.eh_frame*) }
}
