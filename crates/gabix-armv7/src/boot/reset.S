    .syntax unified
    .arm
    .arch armv7-a
    .arch_extension virt
    .section .text.boot, "ax"
    .global _start

    .equ UART_BASE, {uart_base}
    .equ STACK_TOP, {stack_top}
    .equ IRQ_STACK_TOP, {irq_stack_top}
    .equ SEMIHOSTING, {semihosting}

    .equ CPSR_MODE_MASK, 0x1f
    .equ MODE_HYPERVISOR, 0x1a
    .equ MODE_SUPERVISOR, 0x13
    .equ MODE_IRQ, 0x12
    .equ CORE_INDEX_MASK, 3
    .equ SEMIHOST_EXIT_EXTENDED, 0x20
    .equ SEMIHOST_SVC, 0x123456
    .equ SEMIHOST_APPLICATION_EXIT, 0x20026

_start:
    cpsid if

    @ Pi 2 firmware and the resident UART loader can enter the kernel in Hyp
    @ mode. Normalize to SVC before programming VBAR or selecting banked
    @ exception stacks.
    mrs r0, cpsr
    and r1, r0, #CPSR_MODE_MASK
    cmp r1, #MODE_HYPERVISOR
    bne .Lsvc_entry
    bic r0, r0, #CPSR_MODE_MASK
    orr r0, r0, #MODE_SUPERVISOR
    adr lr, .Lsvc_entry
    msr spsr_hyp, r0
    msr elr_hyp, lr
    eret

.Lsvc_entry:

    @ Raspberry Pi starts four cores at the same entry point.
    mrc p15, 0, r0, c0, c0, 5
    ands r0, r0, #CORE_INDEX_MASK
    bne .Lpark

    adr r0, .Lvectors
    mcr p15, 0, r0, c12, c0, 0
    isb

    cps #MODE_IRQ
    ldr sp, =IRQ_STACK_TOP
    cps #MODE_SUPERVISOR
    ldr sp, =STACK_TOP

    ldr r0, =__bss_start
    ldr r1, =__bss_end
    mov r2, #0
.Lzero_bss:
    cmp r0, r1
    strlo r2, [r0], #4
    blo .Lzero_bss

    bl {init_console}
    bl {rust_entry}

.Lexit:
    .if SEMIHOSTING
    mov r0, #SEMIHOST_EXIT_EXTENDED
    adr r1, .Lexit_block
    svc #SEMIHOST_SVC
    .endif
    b .Lpark

.Lpark:
    wfe
    b .Lpark
