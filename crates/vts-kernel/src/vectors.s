// Exception vector table and entry code.
//
// The table goes to the Vector Base Address Register (CP15 c12, ARM1176JZF-S
// TRM section 3.2.43), so it can live in the read-only code section and
// address 0 stays read-only data. VBAR needs 32-byte alignment.
//
// For now every exception is fatal: the entry code saves the interrupted
// state on the mode's own stack and calls exception_fault (exceptions.rs),
// which reports it and stops. IRQ and FIQ are masked, so their entries only
// run on a bug.

    .section .text.vectors, "ax"
    .arm
    .balign 32
    .global __vectors
__vectors:
    b       .                       // reset: never taken through VBAR
    b       undefined_entry
    b       svc_entry
    b       prefetch_abort_entry
    b       data_abort_entry
    b       .                       // reserved
    b       irq_entry
    b       fiq_entry

// Frame passed to exception_fault (struct Frame in exceptions.rs):
//   [sp, #0..48]  r0-r12
//   [sp, #52]     pc of the instruction that faulted (or was interrupted)
//   [sp, #56]     SPSR: the interrupted CPSR
//   [sp, #60]     sp and lr of the interrupted mode
//   [sp, #64]
//   [sp, #68]     padding: keeps sp 8-byte aligned for the call
//
// `adjust` turns the banked lr into that pc (ARM state): lr - 8 for data
// aborts, lr - 4 for everything else.
.macro fatal vector, adjust
    sub     lr, lr, #\adjust
    sub     sp, sp, #16
    stmfd   sp!, {r0-r12, lr}
    mov     r0, #\vector
    b       fatal_common
.endm

undefined_entry:        fatal 1, 4
svc_entry:              fatal 2, 4
prefetch_abort_entry:   fatal 3, 4
data_abort_entry:       fatal 4, 8
irq_entry:              fatal 6, 4
fiq_entry:              fatal 7, 4

fatal_common:
    mrs     r1, spsr
    str     r1, [sp, #56]
    // Fetch the interrupted mode's sp and lr by switching to that mode for
    // a moment, IRQ and FIQ masked (user mode registers through system
    // mode, which shares them).
    mrs     r2, cpsr
    and     r3, r1, #0x1f
    cmp     r3, #0x10
    moveq   r3, #0x1f
    orr     r3, r3, #0xc0
    msr     cpsr_c, r3
    mov     r4, sp
    mov     r5, lr
    msr     cpsr_c, r2
    str     r4, [sp, #60]
    str     r5, [sp, #64]
    mov     r1, sp
    bl      exception_fault         // never returns
1:  b       1b
