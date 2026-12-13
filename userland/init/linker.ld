/* Zeld static user-space program layout.
 * The kernel ELF loader maps PT_LOAD segments at these virtual addresses.
 */
ENTRY(_start)
SECTIONS
{
    . = 0x400000;
    .text : ALIGN(4096) { *(.text .text.*) }
    .rodata : ALIGN(4096) { *(.rodata .rodata.*) }
    .data : ALIGN(4096) { *(.data .data.*) }
    .bss : ALIGN(4096) { *(.bss .bss.*) *(COMMON) }
    /DISCARD/ : { *(.comment) *(.eh_frame) *(.note .note.*) }
}
