    .syntax unified
    .arm
    .arch armv7-a
    .arch_extension virt
    .section .text.armv7_kernel_start, "ax"
    .weak _start                      @ Standalone loaders provide their own entry.

    .equ CPSR_MODE_MASK, 0x1f
    .equ MODE_HYPERVISOR, 0x1a
    .equ MODE_SUPERVISOR, 0x13
    .equ MODE_IRQ, 0x12
    .equ CORE_INDEX_MASK, 3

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

    ldr r0, =ARM_BOOT_LAYOUT
    cps #MODE_IRQ
    ldr sp, [r0, #{irq_stack}]
    cps #MODE_SUPERVISOR
    ldr sp, [r0, #{svc_stack}]

    ldr r0, =__bss_start
    ldr r1, =__bss_end
    mov r2, #0
.Lzero_bss:
    cmp r0, r1
    strlo r2, [r0], #4
    blo .Lzero_bss

    bl start_kernel
    @ Park if the board returns.

.Lpark:
    wfe
    b .Lpark
