    .equ IRQ_RETURN_BIAS, 4
    .equ PREFETCH_ABORT_RETURN_BIAS, 4
    .equ DATA_ABORT_RETURN_BIAS, 8
    @ SRS stores return PC/status, then push stores r0-r12 and LR (14 words).
    .equ ABORT_SAVED_STATUS_OFFSET, (14 * 4 + 4)
    .equ CALL_STACK_ALIGNMENT_MASK, 7
    .equ FAULT_IS_INSTRUCTION, 1
    .equ FAULT_IS_DATA, 0

    .equ UART_FLAGS, 0x18
    .equ UART_TX_FIFO_FULL, (1 << 5)
    @ These wrappers preserve integer state only; VFP/NEON state is not saved.
    .align 5
.Lvectors:
    b .Lpark
    b .Lundefined
    b .Lsvc
    b .Lprefetch_abort
    b .Ldata_abort
    b .Lpark
    b .Lirq
    b .Lpark

.Lundefined:
    mov r2, #0x55
    bl .Lfault_putc
    b .Lpark

@ Abort handlers never resume the saved frame: Rust ends the user process or
@ halts for a kernel fault. Rounding SP down therefore needs no restoration.
.Lprefetch_abort:
    cpsid i
    sub lr, lr, #PREFETCH_ABORT_RETURN_BIAS
    srsdb sp!, #MODE_SUPERVISOR
    cps #MODE_SUPERVISOR
    push {{r0-r12, lr}}
    mrc p15, 0, r0, c6, c0, 2    @ IFAR: rejected instruction address
    mrc p15, 0, r1, c5, c0, 1    @ IFSR: instruction fault kind
    ldr r2, [sp, #ABORT_SAVED_STATUS_OFFSET]
    mov r3, #FAULT_IS_INSTRUCTION
    bic sp, sp, #CALL_STACK_ALIGNMENT_MASK
    bl {memory_abort_entry}
    b .Lpark

.Ldata_abort:
    @ Abort mode has a banked return address/status. Store them directly on
    @ the faulting task's SVC stack; no shared abort stack is needed.
    cpsid i
    sub lr, lr, #DATA_ABORT_RETURN_BIAS
    srsdb sp!, #MODE_SUPERVISOR
    cps #MODE_SUPERVISOR
    push {{r0-r12, lr}}
    mrc p15, 0, r0, c6, c0, 0    @ DFAR: address the process tried to access
    mrc p15, 0, r1, c5, c0, 0    @ DFSR: fault kind and read/write bit
    ldr r2, [sp, #ABORT_SAVED_STATUS_OFFSET]            @ saved CPSR after 14 regs and return PC
    bic sp, sp, #CALL_STACK_ALIGNMENT_MASK
    mov r3, #FAULT_IS_DATA
    bl {memory_abort_entry}        @ terminates user process; kernel fault halts
    b .Lpark

.Lfault_putc:
    ldr r0, =UART_BASE
.Lfault_wait:
    ldr r1, [r0, #UART_FLAGS]
    tst r1, #UART_TX_FIFO_FULL
    bne .Lfault_wait
    str r2, [r0]
    bx lr

.Lfault_hex32:
    mov r7, lr
    mov r3, #8
.Lfault_hex_loop:
    mov r2, r6, lsr #28
    cmp r2, #10
    addlo r2, r2, #0x30
    addhs r2, r2, #0x37
    bl .Lfault_putc
    lsl r6, r6, #4
    subs r3, r3, #1
    bne .Lfault_hex_loop
    bx r7

.Lsvc:
    @ The 14-word layout is userspace::syscall::UserFrame. Its saved r0 is the return value.
    @ SPSR_svc remains banked; this wrapper assumes an aligned SVC stack and
    @ no nested SVC. IRQ entry below preserves SPSR_svc across preemption.
    stmdb sp!, {{r0-r12, lr}}
    mov r0, sp
    bl {svc_entry}
    ldmia sp!, {{r0-r12, lr}}
    @ Restore PC from LR and processor status from SPSR_svc together.
    movs pc, lr

.Lirq:
    @ Save the interrupted PC and CPSR on the current SVC (kernel) stack.
    @ Each scheduled kernel task has its own SVC stack. The IRQ bank is free
    @ again before we schedule another task, so its next IRQ cannot overwrite
    @ this task's saved return state.
    sub lr, lr, #IRQ_RETURN_BIAS
    srsdb sp!, #MODE_SUPERVISOR
    cps #MODE_SUPERVISOR
    stmdb sp!, {{r0-r12, lr}}
    @ Keep the SVC saved status too: an IRQ may interrupt a syscall handler.
    mrs r0, spsr
    push {{r0, r1}}
    @ An interrupted instruction may have a four-byte-aligned SP. Rust calls
    @ require eight-byte alignment. r4 preserves the unrounded frame address.
    mov r4, sp
    bic sp, sp, #CALL_STACK_ALIGNMENT_MASK
    @ r4 points to two saved words, then r0-r12 and LR; SRS saved CPSR
    @ immediately after the interrupted PC. Pass that CPSR to the board.
    ldr r0, [r4, #(2 * 4 + 14 * 4 + 4)]
    bl {irq_entry}
    mov sp, r4
    pop {{r0, r1}}
    msr spsr_cxsf, r0
    ldmia sp!, {{r0-r12, lr}}
    @ SRS's saved PC/status pair restores the interrupted mode and IRQ mask.
    rfeia sp!

    .align 2
.Lexit_block:
    .if SEMIHOSTING
    .word SEMIHOST_APPLICATION_EXIT
    .word 0
    .endif

    .ltorg
