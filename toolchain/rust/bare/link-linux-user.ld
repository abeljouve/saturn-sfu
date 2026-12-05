/* Same program as a static Linux executable, for qemu-mipsel. */
ENTRY(_start)
SECTIONS
{
  . = 0x00400000 + SIZEOF_HEADERS;
  .text : { KEEP(*(.text.start)) *(.text .text.*) }
  /* Each segment on its own pages: the loader maps whole pages. */
  . = ALIGN(0x10000);
  .MIPS.abiflags : { *(.MIPS.abiflags) }
  .rodata : { *(.rodata .rodata.*) }
  . = ALIGN(0x10000);
  .data : { *(.data .data.* .sdata .sdata.*) }
  .bss : { __bss_start = .; *(.bss .bss.* .sbss .sbss.* COMMON) . = ALIGN(4); __bss_end = .; }
  /DISCARD/ : { *(.reginfo) *(.pdr) *(.comment) }
}
