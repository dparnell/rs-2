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
    call rust_main
5:  cli
    hlt
    jmp 5b
