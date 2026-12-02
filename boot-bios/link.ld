/* rs2 BIOS loader: a flat binary whose first byte is at 0x7C00.
 *
 *   0x7C00  .mbr     MBR boot code (file bytes 0-439; the installer and
 *                    xtask copy them into a disk's sector 0)
 *   0x8400  .stage1  first 2048 bytes of the loader proper (file offset
 *                    2048): what El Torito or the MBR loads; it loads
 *                    the rest
 *           .low     real-mode code and data that must stay below 64 KB
 *           the Rust loader (long mode)
 *
 * Low memory used at run time: 0x500-0x9FF BIOS call buffers, 0x1000-0x7C00
 * real-mode stack, 0x58000-0x5DFFF page tables, 0x60000-0x6FFFF disk
 * bounce buffer, 0x70000-0x7FFFF long-mode stack.
 */
ENTRY(mbr_start)

SECTIONS
{
    . = 0x7C00;
    .mbr : { KEEP(*(.mbr)) }
    . = 0x8400;
    .stage1 : { KEEP(*(.stage1)) }
    .low : { KEEP(*(.low)) }
    .text : { *(.text .text.*) }
    .rodata : { *(.rodata .rodata.*) *(.data.rel.ro .data.rel.ro.*) }
    .data : { *(.data .data.*) }
    . = ALIGN(16);
    _load_end = .;
    .bss (NOLOAD) : {
        __bss_start = .;
        *(.bss .bss.*) *(COMMON)
        . = ALIGN(16);
        __bss_end = .;
    }
    /DISCARD/ : { *(.eh_frame*) *(.comment) *(.note*) }
}

ASSERT(SIZEOF(.mbr) <= 440, "MBR code too large")
ASSERT(ADDR(.stage1) + SIZEOF(.stage1) <= 0x8C00, "stage 1 larger than 2048 bytes")
ASSERT(ADDR(.low) + SIZEOF(.low) <= 0x10000, "real-mode code above 64 KB")
ASSERT(__bss_end <= 0x58000, "loader too large for low memory")
