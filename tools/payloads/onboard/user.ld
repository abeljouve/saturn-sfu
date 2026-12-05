/* Static Linux executable. */
OUTPUT_ARCH(mips)
ENTRY(_start)

PHDRS
{
    text PT_LOAD FILEHDR PHDRS;
    data PT_LOAD;
}

SECTIONS
{
    . = 0x00400000 + SIZEOF_HEADERS;
    .text : {
        KEEP(*(.text.entry))
        *(.text .text.*)
    } :text
    .isaprobe : { *(.isaprobe) } :text
    .rodata : { *(.rodata .rodata.*) } :text
    . = ALIGN(0x10000) + (. & 0xffff);
    .data : { *(.data .data.*) *(.sdata .sdata.*) } :data
    .bss : {
        *(.sbss .sbss.*)
        *(.bss .bss.*)
        *(COMMON)
    } :data
    /DISCARD/ : {
        *(.MIPS.abiflags) *(.reginfo) *(.pdr) *(.comment) *(.eh_frame*)
        *(.gnu.attributes) *(.note*)
    }
}
