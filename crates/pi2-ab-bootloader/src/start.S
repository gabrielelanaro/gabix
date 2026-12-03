    .syntax unified
    .arm
    .section .text.boot, "ax"
    .global _start

    .equ STACK_TOP, 0x00080000
    .equ CORE_INDEX_MASK, 3

@ Pi firmware jumps here in privileged mode
_start:
    @ Require IRQ (interrupt) and FIQ (fast interrupt) to be disabled while we boot.
    cpsid if

    @ Park secondary cores so only core 0 continues.
    @ In p15, (opcode1=0, CRn=c0, CRm=c0, opcode2=5) selects MPIDR.
    mrc p15, 0, r0, c0, c0, 5       @ Read MPIDR into r0.
    ands r0, r0, #CORE_INDEX_MASK
    bne .Lpark

    @ Invalidate all entries in this core's instructions caches
    mov r0, #0
    mcr p15, 0, r0, c7, c5, 0       @ ICIALLU
    dsb sy
    isb

    @ Enable instruction cache
    mrc p15, 0, r0, c1, c0, 0
    orr r0, r0, #(1 << 12)          @ SCTLR.I
    mcr p15, 0, r0, c1, c0, 0
    isb

    ldr sp, =STACK_TOP               @ Set the stack pointer; the stack grows down from here.

    @ Set .bss (zero initialized statics) to zero because our linker.ld does not
    @ embed this memory region in the binary.
    ldr r0, =__bss_start
    ldr r1, =__bss_end
    mov r2, #0
.Lclear_bss:
    cmp r0, r1                       @ Compare addresses. LO means r0 < r1.
    strlo r2, [r0], #4               @ If LO: write r2 at [r0], then add 4 to r0.
    blo .Lclear_bss                  @ If LO: go back to cmp. Otherwise we're done.

    bl start_bootloader              @ Call the Rust entry point; it never returns.

.Lpark:
    wfe                              @ wait for event
    b .Lpark                         @ if awoken, go back to waiting

    .ltorg
