// A stand-in "other system" for Boot Manager tests: a partition boot
// sector that says how it was started (on the screen and COM1) and stops:
//   "Test system started: drive 80, entry at sector 0000xxxx, hidden 0000xxxx"
// It has a BPB, so the Boot Manager sets its hidden sectors.
    .code16
    .text
    .global _start
_start:
    .byte 0xEB, code - _start - 2, 0x90
    .ascii "TESTVBR "
    .word 512                   // bytes per sector
    .byte 1
    .word 1
    .byte 2
    .word 224, 0
    .byte 0xF8
    .word 9, 63, 255
    .long 0                     // +0x1C hidden sectors
    .long 0
    .org 0x3E
code:
    cli
    xorw %ax, %ax
    movw %ax, %ss
    movw $0x7C00, %sp
    sti
    movw %si, %bp               // the partition entry (DS:SI)
    pushw %ds
    popw %fs
    movw %ax, %ds
    movb %dl, drive
    movw $msg1, %si
    call puts
    movb drive, %al
    call hex8
    movw $msg2, %si
    call puts
    movl %fs:8(%bp), %eax
    call hex32
    movw $msg3, %si
    call puts
    movl 0x7C1C, %eax
    call hex32
    movw $msg4, %si
    call puts
1:  hlt
    jmp 1b

hex32:
    pushl %eax
    shrl $16, %eax
    call hex16
    popl %eax
hex16:
    pushw %ax
    movb %ah, %al
    call hex8
    popw %ax
hex8:
    pushw %ax
    shrb $4, %al
    call hex4
    popw %ax
hex4:
    andb $15, %al
    addb $'0', %al
    cmpb $'9', %al
    jbe putc
    addb $7, %al
putc:
    pushw %ax
    pushw %dx
    movb %al, %ah
    movw $0x3FD, %dx
2:  inb %dx, %al
    testb $0x20, %al
    jz 2b
    movw $0x3F8, %dx
    movb %ah, %al
    outb %al, %dx
    movb $0x0E, %ah
    movw $7, %bx
    int $0x10
    popw %dx
    popw %ax
    ret

puts:
    lodsb
    testb %al, %al
    jz 3f
    call putc
    jmp puts
3:  ret

msg1: .asciz "\r\nTest system started: drive "
msg2: .asciz ", entry at sector "
msg3: .asciz ", hidden "
msg4: .asciz "\r\n"
drive: .byte 0
    .org 510
    .byte 0x55, 0xAA
