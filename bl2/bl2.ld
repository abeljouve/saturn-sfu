/*
 * The boot ROM loads this stage at 0x98055000 in the on-chip SRAM and enters
 * it there, cached (KSEG0), after cleaning its caches. The image must stay
 * below 0x98075000. Data, bss and stack use the SRAM that the boot ROM no
 * longer needs once it has jumped; the copy of the OTP that it keeps at
 * 0x9807f000 and above is left alone.
 */
OUTPUT_ARCH(mips)
ENTRY(_start)

MEMORY
{
    image (rwx) : ORIGIN = 0x98055000, LENGTH = 0x20000
    ram   (rw)  : ORIGIN = 0x98075000, LENGTH = 0x9000
}

SECTIONS
{
    .text : {
        KEEP(*(.text.entry))
        *(.text .text.*)
    } > image
    .rodata : { *(.rodata .rodata.*) } > image
    .data : {
        *(.data .data.*)
        *(.sdata .sdata.*)
        *(.got)
        . = ALIGN(4);
    } > image
    __image_end = .;
    .bss (NOLOAD) : {
        . = ALIGN(4);
        __bss_start = .;
        *(.sbss .sbss.*)
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(4);
        __bss_end = .;
    } > ram
    __stack_top = ORIGIN(ram) + LENGTH(ram);
    /DISCARD/ : { *(.MIPS.abiflags) *(.reginfo) *(.pdr) *(.comment) *(.mdebug.*) }
}
