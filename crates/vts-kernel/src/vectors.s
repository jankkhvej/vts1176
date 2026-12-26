// Exception vector table and entry code.
//
// The table goes to the Vector Base Address Register (CP15 c12, ARM1176JZF-S
// TRM section 3.2.43), so it can live in the read-only code section and
// address 0 stays read-only data. VBAR needs 32-byte alignment.
//
// IRQ goes to irq_handler (irq.rs) and returns. Every other exception is
// fatal: the entry code saves the interrupted state on the mode's own stack
// and calls exception_fault (exceptions.rs), which reports it and stops.
// FIQ is never enabled, so its entry only runs on a bug.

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
fiq_entry:              fatal 7, 4

// IRQ, taken in IRQ mode with IRQ masked (no nesting). Saves what a Rust
// function may change (AAPCS: r0-r3, r12, lr; VFP d0-d7 and FPSCR), calls
// irq_handler, restores, and returns to the interrupted instruction with
// its CPSR (SPSR_irq). 6 + 16 + 2 words keep sp 8-byte aligned.
//
// It does not clear the exclusive monitor (clrex). So a variable that the
// main code changes with ldrex and strex (fetch_add, swap) must not be
// changed by a handler with a plain store: a strex that was interrupted
// would not notice (ARM1176JZF-S TRM, 8.2). No variable is used like that.
irq_entry:
    sub     lr, lr, #4
    push    {r0-r3, r12, lr}
    vpush   {d0-d7}
    vmrs    r0, fpscr
    push    {r0, r1}
    bl      irq_handler
    pop     {r0, r1}
    vmsr    fpscr, r0
    vpop    {d0-d7}
    pop     {r0-r3, r12, lr}
    movs    pc, lr

// u32 unmask_aborts(void): unmask imprecise data aborts, with IRQ masked, for the first time.
// If one from before our start is waiting it comes at once. It is not ours, so it is taken with
// a table of its own, which only notes it: then the result is 1. (Interrupt Status Register,
// TRM 3.2.45, would say so, too, but QEMU does not have it.)
    .global unmask_aborts
unmask_aborts:
    mov     r0, #0
    mov     r3, #0
    mcr     p15, 0, r3, c7, c10, 4  // DSB: nothing of ours is on its way
    mrc     p15, 0, r1, c12, c0, 0
    adr     r2, first_vectors
    mcr     p15, 0, r2, c12, c0, 0
    mcr     p15, 0, r3, c7, c5, 4   // flush prefetch buffer (ARMv6 ISB)
    cpsie   a
    nop
    nop
    nop
    nop
    mcr     p15, 0, r1, c12, c0, 0
    mcr     p15, 0, r3, c7, c5, 4
    bx      lr

    .balign 32
first_vectors:
    b       .
    b       undefined_entry
    b       svc_entry
    b       prefetch_abort_entry
    b       first_abort
    b       .
    b       irq_entry
    b       fiq_entry

first_abort:
    mov     r0, #1
    subs    pc, lr, #8              // the instruction that was interrupted, one of the above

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
