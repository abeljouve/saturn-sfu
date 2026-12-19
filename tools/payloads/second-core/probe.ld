/* Probe program of the second core: 2 MiB of DRAM seen by that core at physical 0,
 * entered and run through KSEG1 (uncached). */
OUTPUT_ARCH(mips)
ENTRY(_start)

SECTIONS
{
    . = 0xa0000000;
    __image_start = .;
    .text : {
        KEEP(*(.text.entry))
        *(.text .text.*)
    }
    .rodata : { *(.rodata .rodata.*) }
    .data : {
        *(.data .data.*)
        *(.sdata .sdata.*)
        . = ALIGN(4);
    }
    __image_end = .;
    .bss (NOLOAD) : {
        . = ALIGN(4);
        __bss_start = .;
        *(.sbss .sbss.*)
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(4);
        __bss_end = .;
    }
    ASSERT(__bss_end - __image_start <= 0x40000, "probe larger than 256 KiB")
    /DISCARD/ : {
        *(.MIPS.abiflags) *(.reginfo) *(.pdr) *(.comment) *(.eh_frame*)
        *(.gnu.attributes) *(.note*)
    }
}
