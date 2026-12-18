/* Layout of an OS/2 LX executable built with elf2lx: code and read-only
   data in one object at 64K, writable data in the next 64K-aligned one. */
ENTRY(_start)
SECTIONS {
    /* DLLs pass --defsym=__image_base=... to link in the shared arena. */
    . = DEFINED(__image_base) ? __image_base : 0x10000;
    .text : { __text_start = .; *(.text.start) *(.text .text.*) __text_end = .; }
    .rodata : { *(.rodata .rodata.*) }
    . = ALIGN(0x10000);
    .data : { *(.data .data.*) }
    /* A section of its own: elf2lx gives its slots (absolute addresses
       without relocation records) fixups, so DLLs can be moved. */
    .got : { *(.got) *(.got.plt) }
    .bss : { *(.bss .bss.*) *(COMMON) }
    /* DLL data shared by all processes (#[link_section = ".shared"]). */
    . = ALIGN(0x10000);
    .shared : { *(.shared .shared.*) }
    /DISCARD/ : { *(.eh_frame*) *(.note*) *(.comment) }
}
