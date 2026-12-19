/* Boot stub of the second core. It sits at the start of the on-chip SRAM, which the
 * address translation unit of that core shows at its reset vector. */
OUTPUT_ARCH(mips)
ENTRY(_reset)

SECTIONS
{
    . = 0xbfc00000;
    .text : { KEEP(*(.text.stub)) }
    ASSERT(. <= 0xbfc003f8, "stub runs into its parameter words")
    /DISCARD/ : {
        *(.text .text.*) *(.rodata .rodata.*) *(.data .data.*) *(.bss .bss.*) *(.sbss .sbss.*)
        *(.MIPS.abiflags) *(.reginfo) *(.pdr) *(.comment) *(.eh_frame*)
        *(.gnu.attributes) *(.note*)
    }
}
