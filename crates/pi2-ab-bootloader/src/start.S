    .syntax unified
    .arm
    .section .text.boot, "ax"
    .global _start

    .equ STACK_TOP, 0x00080000
    .equ CORE_INDEX_MASK, 3

@ The caller supplies usable privileged execution and identity-accessible RAM.
@ This entry leaves CPU mode, MMU, caches and vector base unchanged.
_start:
    cpsid if

    @ Raspberry Pi 2 starts all four cores at the same entry point.
    mrc p15, 0, r0, c0, c0, 5
    ands r0, r0, #CORE_INDEX_MASK
    bne .Lpark

    ldr sp, =STACK_TOP
    ldr r0, =__bss_start
    ldr r1, =__bss_end
    mov r2, #0
.Lclear_bss:
    cmp r0, r1
    strlo r2, [r0], #4
    blo .Lclear_bss

    bl start_bootloader

.Lpark:
    wfe
    b .Lpark

    .ltorg
