/* Image loaded and started in cached RAM (KSEG0) by a boot loader. The load
 * address is an example: pick one that does not overlap the loader. */
ENTRY(_start)
SECTIONS
{
  . = 0x80100000;
  .text : { KEEP(*(.text.start)) *(.text .text.*) }
  .rodata : { *(.rodata .rodata.*) }
  .data : { *(.data .data.* .sdata .sdata.*) }
  .bss (NOLOAD) : { __bss_start = .; *(.bss .bss.* .sbss .sbss.* COMMON) . = ALIGN(4); __bss_end = .; }
  . = ALIGN(16);
  . += 0x4000;
  __stack_top = .;
  /DISCARD/ : { *(.MIPS.abiflags) *(.reginfo) *(.pdr) *(.comment) }
}
