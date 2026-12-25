/* Layout of an rs2 64-bit module (docs/API64.md): read-only and code in
   one segment at 64K, writable data in the next 64K-aligned one; every
   PT_LOAD starts on 64 KB, as the loader's objects do. */
ENTRY(_start)
SECTIONS {
    /* DLLs pass --defsym=__image_base=... to link in the shared arena. */
    . = DEFINED(__image_base) ? __image_base : 0x10000;
    .text : {
        PROVIDE_HIDDEN(__text_start = .);
        *(.text.start) *(.text .text.*)
        *(__lcxx_override)   /* libc++'s operator new and delete */
        PROVIDE_HIDDEN(__text_end = .);
    }
    .rodata : { *(.rodata .rodata.*) }
    /* Unwind tables, for C++ exceptions (cc64.sh links with
       --eh-frame-hdr; userland64/libc/frames.c). */
    .gcc_except_table : { *(.gcc_except_table .gcc_except_table.*) }
    .eh_frame_hdr : { *(.eh_frame_hdr) }
    .eh_frame : {
        PROVIDE_HIDDEN(__eh_frame_start = .);
        *(.eh_frame)
        PROVIDE_HIDDEN(__eh_frame_end = .);
    }
    PROVIDE_HIDDEN(__eh_frame_hdr_start = ADDR(.eh_frame_hdr));
    PROVIDE_HIDDEN(__eh_frame_hdr_end = ADDR(.eh_frame_hdr) + SIZEOF(.eh_frame_hdr));
    .dynsym : { *(.dynsym) }
    .dynstr : { *(.dynstr) }
    .hash : { *(.hash) }
    .rela.dyn : { *(.rela.dyn) *(.rela.plt) }
    . = ALIGN(0x10000);
    .data : { *(.data .data.*) }
    /* Thread-local variables of Zig's own backend: what each thread gets a
       copy of (userland64/zig, __rs2_tls_block; Rust's std and Go have
       their own ways, and C has emulated ones). */
    . = ALIGN(64);
    .tdata : {
        PROVIDE_HIDDEN(__tdata_start = .);
        *(.tdata .tdata.*)
        PROVIDE_HIDDEN(__tdata_end = .);
    }
    .tbss : {
        *(.tbss .tbss.*)
        PROVIDE_HIDDEN(__tbss_end = .);
    }
    /* C constructors and destructors (the C library runs them). */
    .init_array : {
        PROVIDE_HIDDEN(__init_array_start = .);
        KEEP(*(SORT_BY_INIT_PRIORITY(.init_array.*)))
        KEEP(*(.init_array))
        PROVIDE_HIDDEN(__init_array_end = .);
    }
    .fini_array : {
        PROVIDE_HIDDEN(__fini_array_start = .);
        KEEP(*(SORT_BY_INIT_PRIORITY(.fini_array.*)))
        KEEP(*(.fini_array))
        PROVIDE_HIDDEN(__fini_array_end = .);
    }
    .dynamic : { *(.dynamic) }
    .got : { *(.got) *(.got.plt) }
    .bss : { *(.bss .bss.*) *(COMMON) }
    /* DLL data shared by all processes (#[link_section = ".shared"]). */
    . = ALIGN(0x10000);
    .shared : { *(.shared .shared.*) }
    /DISCARD/ : { *(.note*) *(.comment) }
}
