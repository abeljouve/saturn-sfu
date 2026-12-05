/* Bare-metal payload, loaded and run at __ORIGIN__ (KSEG1, uncached). */
OUTPUT_ARCH(mips)
ENTRY(_start)

SECTIONS
{
    . = __ORIGIN__;
    __image_start = .;
    .text : {
        KEEP(*(.text.entry))
        *(.text.trap)
        *(.text .text.*)
    }
    /* Instructions under test only: excluded from the instruction-set check. */
    .isaprobe : { *(.isaprobe) }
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
    ASSERT(__bss_end - __image_start <= 0x10000, "payload larger than its 64 KiB slot")
    /DISCARD/ : {
        *(.MIPS.abiflags) *(.reginfo) *(.pdr) *(.comment) *(.eh_frame*)
        *(.gnu.attributes) *(.note*)
    }
}
