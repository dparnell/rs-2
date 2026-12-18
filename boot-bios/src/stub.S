/* rs2 BIOS loader: the real-mode parts.
 *
 * The MBR code (.mbr, at 0x7C00) and El Torito both load the first 2048
 * bytes of the loader (.stage1) at 0x8400 (El Torito at 0x7C00: it moves
 * itself), which loads the rest, enables A20, maps the first 4 GB and
 * enters long mode for rust_main. bios_call drops back to real mode for
 * one BIOS interrupt with the registers in REGS.
 */

/* ---------------- MBR (sector 0 of a disk; runs at 0x7C00) ---------------- */
    .section .mbr, "awx"
    .code16
    .global mbr_start
mbr_start:
    cli
    xorw %ax, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    movw $0x7C00, %sp
    ljmp $0, $1f
1:  sti
    cld
    /* Some BIOSes pass nonsense in DL: a hard disk then. */
    testb $0x80, %dl
    jnz 2f
    movb $0x80, %dl
2:  movb %dl, mbr_drive
    movb $0x41, %ah
    movw $0x55AA, %bx
    int $0x13
    jc mbr_fail
    cmpw $0xAA55, %bx
    jne mbr_fail
    movb mbr_drive, %dl
    movw $mbr_dap, %si
    movb $0x42, %ah
    int $0x13
    jc mbr_fail
    movb mbr_drive, %dl
    ljmp $0, $disk_entry
mbr_fail:
    movw $mbr_msg, %si
3:  lodsb
    testb %al, %al
    jz 4f
    movb $0x0E, %ah
    movw $7, %bx
    int $0x10
    jmp 3b
4:  hlt
    jmp 4b
mbr_msg:
    .asciz "rs2: cannot read the boot loader"
mbr_drive:
    .byte 0
    .org 0x1A8
mbr_dap:
    .byte 16, 0
    .word 4             /* 512-byte sectors: the loader's first 2048 bytes */
    .word 0x8400, 0     /* to 0000:8400 */
    .quad 0             /* MBR byte 432: the loader's first sector, set when the image is made */

/* ---------------- standard MBR (BIOSBOOT.BIN byte 512) ----------------
 * For MBR disks (LVM writes it into an MBR without boot code): starts the
 * active primary partition, as DOS's and OS/2's MBR code does. Loaded at
 * 0x7C00, it moves itself to 0x7E00 (where it is linked), reads the active
 * partition's first sector to 0x7C00 (INT 13h extensions, else CHS) and
 * jumps to it with DL = drive and DS:SI = its partition table entry. */
    .section .mbr_std, "awx"
    .code16
    .global std_mbr
std_mbr:
    cli
    xorw %ax, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    movw $0x7C00, %sp
    cld
    movw $0x7C00, %si
    movw $0x7E00, %di
    movw $256, %cx
    rep movsw
    ljmp $0, $1f
1:  sti
    testb $0x80, %dl
    jnz 2f
    movb $0x80, %dl
2:  movb %dl, std_drive
    movw $0x7FBE, %si
    movw $4, %cx
3:  testb $0x80, (%si)
    jnz 4f
    addw $16, %si
    loop 3b
    movw $std_msg_none, %si
    jmp std_fail
4:  movw %si, std_entry
    movb $0x41, %ah
    movw $0x55AA, %bx
    movb std_drive, %dl
    int $0x13
    jc 5f
    cmpw $0xAA55, %bx
    jne 5f
    movw std_entry, %si
    movl 8(%si), %eax
    movl %eax, std_dap + 8
    movw $std_dap, %si
    movb $0x42, %ah
    movb std_drive, %dl
    int $0x13
    jnc 6f
5:  movw std_entry, %si
    movw $0x0201, %ax
    movw $0x7C00, %bx
    movb 1(%si), %dh
    movw 2(%si), %cx
    movb std_drive, %dl
    int $0x13
    jnc 6f
    movw $std_msg_read, %si
    jmp std_fail
6:  cmpw $0xAA55, 0x7DFE
    je 7f
    movw $std_msg_os, %si
    jmp std_fail
7:  movw std_entry, %si
    movb std_drive, %dl
    ljmp $0, $0x7C00
std_fail:
    lodsb
    testb %al, %al
    jz 8f
    movb $0x0E, %ah
    movw $7, %bx
    int $0x10
    jmp std_fail
8:  hlt
    jmp 8b
std_msg_none:
    .asciz "No active partition."
std_msg_read:
    .asciz "The active partition cannot be read."
std_msg_os:
    .asciz "No operating system on the active partition."
    .p2align 2
std_dap:
    .byte 16, 0
    .word 1
    .word 0x7C00, 0
    .long 0, 0
std_drive:
    .byte 0
std_entry:
    .word 0

/* ---------------- Boot Manager boot sector (BIOSBOOT.BIN byte 1024) ----------------
 * Sector 0 of a Boot Manager partition (type 0x0A; see crates/lvm
 * bootmgr.rs for the layout IBM's LVM and SETBOOT share). LVM sets the
 * hidden sectors (the partition's start) and the drive and CHS address at
 * 0x4B (of the data sector). Started at 0x7C00, it moves itself to 0x8000 (where it is
 * linked), loads the loader's first 2048 bytes from the partition's
 * sector 2 and starts it at bm_entry, which shows the menu. */
    .section .bm_boot, "awx"
    .code16
    .global bm_boot
bm_boot:
    .byte 0xEB, bm_code - bm_boot - 2, 0x90
    .ascii "APJ&WN  "           /* +3: what SETBOOT looks for */
    .word 512                   /* +0x0B bytes per sector */
    .byte 1                     /* +0x0D sectors per cluster */
    .word 1                     /* +0x0E reserved sectors */
    .byte 0                     /* +0x10 FATs: not a file system */
    .word 0, 0
    .byte 0xF8
    .word 0
    .word 63                    /* +0x18 sectors per track */
    .word 255                   /* +0x1A heads */
    .long 0                     /* +0x1C hidden sectors: the partition's start */
    .long 0                     /* +0x20 sectors */
    .org 0x4B
    .byte 0x80, 0, 0, 0         /* +0x4B drive and CHS of the data sector (LVM) */
    .p2align 2
bm_dap:
    .byte 16, 0
    .word 4
    .word 0x8400, 0
    .long 0, 0
bm_code:
    cli
    xorw %ax, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    movw $0x7C00, %sp
    cld
    movw $0x7C00, %si
    movw $0x8000, %di
    movw $256, %cx
    rep movsw
    ljmp $0, $0f
0:  sti
    testb $0x80, %dl
    jnz 1f
    movb $0x80, %dl
1:  movb %dl, bm_drive
    movb $0x41, %ah
    movw $0x55AA, %bx
    int $0x13
    jc bm_fail
    cmpw $0xAA55, %bx
    jne bm_fail
    movl bm_boot + 0x1C, %eax
    addl $2, %eax
    movl %eax, bm_dap + 8
    movw $bm_dap, %si
    movb $0x42, %ah
    movb bm_drive, %dl
    int $0x13
    jc bm_fail
    movl bm_dap + 8, %eax
    movl %eax, self_lba
    movl $0, self_lba + 4
    movb bm_drive, %dl
    ljmp $0, $bm_entry
bm_fail:
    movw $bm_msg, %si
2:  lodsb
    testb %al, %al
    jz 3f
    movb $0x0E, %ah
    movw $7, %bx
    int $0x10
    jmp 2b
3:  hlt
    jmp 3b
bm_msg:
    .asciz "rs2 Boot Manager: cannot read the disk."
bm_drive:
    .byte 0x80
    .org 510
    .byte 0x55, 0xAA

/* ---------------- stage 1 (the loader's first 2048 bytes, at 0x8400) ---------------- */
    .section .stage1, "awx"
    .code16
    .global stage1
stage1:
    jmp cd_entry
    .org 8
    .global self_lba
self_lba:               /* byte 8: this file's first 512-byte sector on the disc/disk */
    .quad 0
load_size:              /* byte 16: bytes to load (code and data) */
    .long _load_end - 0x8400
    .org 0x20
disk_entry:             /* from the MBR: these bytes already at 0x8400, DL = drive */
    jmp common
    .org 0x28
    .global bm_entry
bm_entry:               /* from the Boot Manager's boot sector, DL = drive */
    movb $1, from_bm
    jmp common
cd_entry:               /* El Torito: these bytes at 0x7C00 (CS:IP 0:7C00 or 7C0:0) */
    cli
    xorw %ax, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    movw $0x7C00, %sp
    cld
    movw $0x7C00, %si
    movw $0x8400, %di
    movw $1024, %cx
    rep movsw
    ljmp $0, $1f
1:  movb $1, from_cd
common:
    cli
    xorw %ax, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    movw $0x7C00, %sp
    sti
    cld
    movb %dl, boot_drive

    /* The drive's sector size: EDD's drive parameters, else 2048 for an
       El Torito boot and 512 for a disk. */
    movw $512, sector_size
    cmpb $0, from_cd
    je 1f
    movw $2048, sector_size
1:  movw $0x1E, 0x500
    movb $0x48, %ah
    movb boot_drive, %dl
    movw $0x500, %si
    int $0x13
    jc 2f
    movw 0x518, %ax
    cmpw $512, %ax
    je 3f
    cmpw $2048, %ax
    je 3f
    cmpw $4096, %ax
    jne 2f
3:  movw %ax, sector_size
2:
    /* The rest of the loader: from byte self_lba * 512 + 2048, to 0x8C00,
       32 KB a read. */
    movw sector_size, %bx
    shrw $9, %bx
    bsfw %bx, %bx
    movl self_lba, %eax
    addl $4, %eax
    movb %bl, %cl
    shrl %cl, %eax
    movl %eax, dap_lba
    movl $0, dap_lba + 4
    movl load_size, %eax
    subl $2048, %eax
    jbe loaded
    movl %eax, left
    movw $0x08C0, dap_seg
    movw $0, dap_off
    movl $32768, %eax
    xorl %edx, %edx
    movzwl sector_size, %ebx
    divl %ebx
    movw %ax, dap_count
read_loop:
    movw $dap, %si
    movb $0x42, %ah
    movb boot_drive, %dl
    int $0x13
    jc disk_error
    movw $16, dap_size      /* the BIOS may have changed the packet */
    movl $32768, %eax
    xorl %edx, %edx
    movzwl sector_size, %ebx
    divl %ebx
    movw %ax, dap_count
    addw $0x800, dap_seg
    addl %eax, dap_lba
    adcl $0, dap_lba + 4
    subl $32768, left
    jg read_loop
loaded:
    /* A 64-bit processor? */
    movl $0x80000000, %eax
    cpuid
    cmpl $0x80000001, %eax
    jb no_long_mode
    movl $0x80000001, %eax
    cpuid
    btl $29, %edx
    jnc no_long_mode

    /* A20: the BIOS, then the fast gate. */
    movw $0x2401, %ax
    int $0x15
    inb $0x92, %al
    testb $2, %al
    jnz 1f
    orb $2, %al
    andb $0xFE, %al
    outb %al, $0x92
1:
    /* Page tables at 0x58000: PML4, PDPT, four page directories mapping
       the first 4 GB with 2 MB pages. */
    movw $0x5800, %ax
    movw %ax, %es
    xorw %di, %di
    xorl %eax, %eax
    movw $6144, %cx
    rep stosl
    movl $0x59003, %es:0
    movl $0x5A003, %es:0x1000
    movl $0x5B003, %es:0x1008
    movl $0x5C003, %es:0x1010
    movl $0x5D003, %es:0x1018
    movw $0x2000, %di
    movl $0x83, %eax
    xorl %edx, %edx
    movw $2048, %cx
2:  movl %eax, %es:(%di)
    movl %edx, %es:4(%di)
    addl $0x200000, %eax
    adcl $0, %edx
    addw $8, %di
    loop 2b
    xorw %ax, %ax
    movw %ax, %es

    /* Long mode. */
    cli
    lgdtl gdt_ptr
    movl %cr4, %eax
    orl $0x20, %eax
    movl %eax, %cr4
    movl $0x58000, %eax
    movl %eax, %cr3
    movl $0xC0000080, %ecx
    rdmsr
    orl $0x100, %eax
    wrmsr
    movl %cr0, %eax
    orl $0x80000001, %eax
    movl %eax, %cr0
    ljmpl $0x08, $long_start

no_long_mode:
    movw $msg_cpu, %si
    jmp fail16
disk_error:
    movw $msg_disk, %si
fail16:
    lodsb
    testb %al, %al
    jz 1f
    movb $0x0E, %ah
    movw $7, %bx
    int $0x10
    jmp fail16
1:  hlt
    jmp 1b

msg_cpu:
    .asciz "rs2 needs a 64-bit (x86-64) processor."
msg_disk:
    .asciz "rs2: cannot read the boot loader from the disc."

    .global boot_drive
boot_drive:  .byte 0
from_cd:     .byte 0
from_bm:     .byte 0
sector_size: .word 512
left:        .long 0
    .p2align 2
dap:
dap_size:  .byte 16, 0
dap_count: .word 0
dap_off:   .word 0
dap_seg:   .word 0
dap_lba:   .quad 0

    .p2align 3
gdt:
    .quad 0
    .quad 0x00209A0000000000    /* 0x08 64-bit code */
    .quad 0x00CF92000000FFFF    /* 0x10 flat data */
    .quad 0x00CF9A000000FFFF    /* 0x18 32-bit code */
    .quad 0x00009A000000FFFF    /* 0x20 16-bit code */
    .quad 0x000092000000FFFF    /* 0x28 16-bit data */
gdt_end:
gdt_ptr:
    .word gdt_end - gdt - 1
    .long gdt
ivt_ptr:
    .word 0x3FF
    .long 0

/* ---------------- below 64 KB: the way back to real mode ---------------- */
    .section .low, "awx"

    .global REGS
    .p2align 2
REGS:
regs_eax:   .long 0
regs_ebx:   .long 0
regs_ecx:   .long 0
regs_edx:   .long 0
regs_esi:   .long 0
regs_edi:   .long 0
regs_ebp:   .long 0
regs_ds:    .word 0
regs_es:    .word 0
regs_flags: .word 0
            .word 0
    .p2align 3
saved_rsp:  .quad 0

/* bios_call(n): INT n in real mode with REGS, which it updates. */
    .code64
    .global bios_call
bios_call:
    pushq %rbx
    pushq %rbp
    pushq %r12
    pushq %r13
    pushq %r14
    pushq %r15
    movb %dil, int_no(%rip)
    movq %rsp, saved_rsp(%rip)
    pushq $0x18
    leaq 1f(%rip), %rax
    pushq %rax
    lretq
    .code32
1:  movl %cr0, %eax
    andl $0x7FFFFFFF, %eax
    movl %eax, %cr0
    movl $0xC0000080, %ecx
    rdmsr
    andl $0xFFFFFEFF, %eax
    wrmsr
    ljmp $0x20, $2f
    .code16
2:  movw $0x28, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    movw %ax, %fs
    movw %ax, %gs
    movl %cr0, %eax
    andl $0xFFFFFFFE, %eax
    movl %eax, %cr0
    ljmp $0, $3f
3:  xorw %ax, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    movw %ax, %fs
    movw %ax, %gs
    movw $0x7C00, %sp
    lidtl ivt_ptr
    pushw regs_ds
    movw regs_es, %ax
    movw %ax, %es
    movl regs_eax, %eax
    movl regs_ebx, %ebx
    movl regs_ecx, %ecx
    movl regs_edx, %edx
    movl regs_esi, %esi
    movl regs_edi, %edi
    movl regs_ebp, %ebp
    popw %ds
    sti
    .byte 0xCD
int_no:
    .byte 0
    cli
    pushfw
    pushw %ds
    pushl %eax
    xorw %ax, %ax
    movw %ax, %ds
    popl %eax
    movl %eax, regs_eax
    popw %ax
    movw %ax, regs_ds
    popw %ax
    movw %ax, regs_flags
    movl %ebx, regs_ebx
    movl %ecx, regs_ecx
    movl %edx, regs_edx
    movl %esi, regs_esi
    movl %edi, regs_edi
    movl %ebp, regs_ebp
    movw %es, regs_es
    cld
    lgdtl gdt_ptr
    movl $0xC0000080, %ecx
    rdmsr
    orl $0x100, %eax
    wrmsr
    movl %cr0, %eax
    orl $0x80000001, %eax
    movl %eax, %cr0
    ljmpl $0x08, $4f
    .code64
4:  movw $0x10, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    xorl %eax, %eax
    movw %ax, %fs
    movw %ax, %gs
    movq saved_rsp(%rip), %rsp
    popq %r15
    popq %r14
    popq %r13
    popq %r12
    popq %rbp
    popq %rbx
    ret

/* chain_boot(drive): back to real mode for good and start the boot
 * sector the caller put at 0x7C00, with DL = drive and DS:SI = the
 * partition table entry at 0x7BE (the Boot Manager). */
    .code64
    .global chain_boot
chain_boot:
    movb %dil, chain_drive(%rip)
    pushq $0x18
    leaq 1f(%rip), %rax
    pushq %rax
    lretq
    .code32
1:  movl %cr0, %eax
    andl $0x7FFFFFFF, %eax
    movl %eax, %cr0
    movl $0xC0000080, %ecx
    rdmsr
    andl $0xFFFFFEFF, %eax
    wrmsr
    ljmp $0x20, $2f
    .code16
2:  movw $0x28, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    movw %ax, %fs
    movw %ax, %gs
    movl %cr0, %eax
    andl $0xFFFFFFFE, %eax
    movl %eax, %cr0
    ljmp $0, $3f
3:  xorw %ax, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    movw %ax, %fs
    movw %ax, %gs
    movw $0x7C00, %sp
    lidtl ivt_ptr
    xorl %eax, %eax
    xorl %ebx, %ebx
    xorl %ecx, %ecx
    xorl %edx, %edx
    xorl %edi, %edi
    xorl %ebp, %ebp
    movb chain_drive, %dl
    movl $0x7BE, %esi
    sti
    ljmp $0, $0x7C00
chain_drive:
    .byte 0x80

/* ---------------- long mode entry ---------------- */
    .section .text.long_start, "ax"
    .code64
long_start:
    movw $0x10, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    xorl %eax, %eax
    movw %ax, %fs
    movw %ax, %gs
    movq $0x80000, %rsp
    leaq __bss_start(%rip), %rdi
    leaq __bss_end(%rip), %rcx
    subq %rdi, %rcx
    xorl %eax, %eax
    rep stosb
    movzbl boot_drive(%rip), %edi
    movzwl sector_size(%rip), %esi
    movzbl from_cd(%rip), %edx
    movzbl from_bm(%rip), %ecx
    call rust_main
5:  cli
    hlt
    jmp 5b
