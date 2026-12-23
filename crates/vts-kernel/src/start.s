// Entry point. The GPU firmware jumps here at 0x8000 in ARM state, in
// supervisor mode, with r0 = 0, r1 = machine type, r2 = ATAGS/DTB address.
// r2 is passed on to kernel_main; r0 and r1 are ignored.
//
// Steps: mask interrupts, set a stack for each processor mode we use,
// clear .bss and the stacks, enable the VFP unit (the hard-float ABI may use VFP registers
// anywhere), call kernel_main. MMU, caches and the exception vectors are
// set up from Rust (mmu.rs, exceptions.rs).

    .section .text.boot, "ax"
    .arm
    .global _start
_start:
    // r2 must survive until kernel_main: the code below uses r4-r6 only.

    // Stacks, each with a guard page below it (link.ld). CPS switches mode
    // with IRQ and FIQ masked. FIQ is never enabled; should one arrive, its
    // handler only reports it, like an undefined instruction, so the two
    // share a stack.
    cpsid   if, #0x1b               // undefined instruction mode
    ldr     sp, =__und_stack_top
    cps     #0x11                   // FIQ mode
    ldr     sp, =__und_stack_top
    cps     #0x17                   // abort mode
    ldr     sp, =__abt_stack_top
    cps     #0x12                   // IRQ mode
    ldr     sp, =__irq_stack_top
    cps     #0x13                   // supervisor mode: the kernel runs here
    ldr     sp, =__stack_top

    // Clear .bss (both ends are 4-byte aligned by the linker script).
    ldr     r4, =__bss_start
    ldr     r5, =__bss_end
    mov     r6, #0
1:  cmp     r4, r5
    strlo   r6, [r4], #4
    blo     1b

    // Clear the stacks, all of them with the guard pages between: RAM
    // survives a reset, and the last run may have left parts of keys there.
    // Nothing is on them yet, and the MMU is off. The heap follows in
    // heap.rs.
    ldr     r4, =__stacks_start
    ldr     r5, =__kernel_end
2:  cmp     r4, r5
    strlo   r6, [r4], #4
    blo     2b

    // Enable VFP: full access to coprocessors 10 and 11 (CPACR), wait for
    // the change to take effect, then set FPEXC.EN.
    mrc     p15, 0, r4, c1, c0, 2
    orr     r4, r4, #(0xf << 20)
    mcr     p15, 0, r4, c1, c0, 2
    mov     r4, #0
    mcr     p15, 0, r4, c7, c5, 4   // flush prefetch buffer (ARMv6 ISB)
    mov     r4, #0x40000000
    vmsr    fpexc, r4

    mov     r0, r2                  // kernel_main(boot_tags)
    bl      kernel_main             // never returns

    // Should kernel_main ever return: wait for interrupt, forever.
3:  mov     r0, #0
    mcr     p15, 0, r0, c7, c0, 4   // wait for interrupt (ARMv6 WFI)
    b       3b
