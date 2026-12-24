/*
 * Memory layout of kernel.img on the Raspberry Pi 1 (BCM2835).
 *
 * The GPU firmware loads a 32-bit kernel.img to physical address 0x8000 and
 * jumps to its first byte. Below 0x8000 is the boot data the firmware left
 * (ATAGS at 0x100); it is mapped read-only.
 *
 * Each part with different access rights starts on a 4 KB page, so the MMU
 * (mmu.rs) can map code read-only and executable, constants read-only and
 * everything else execute-never. The stacks come last; below each one is a
 * guard that stays unmapped, so an overflow faults instead of overwriting
 * what lies below. A function moves the stack pointer by its whole frame at
 * once, and nothing touches the memory in between, so the guard must be
 * larger than any frame: scripts/check-frames.py looks at that.
 */

ENTRY(_start)

PAGE_SIZE = 4K;
GUARD_SIZE = 4K;
SVC_GUARD_SIZE = 32K;
UND_STACK_SIZE = 4K;    /* undefined instruction (and FIQ, see start.s) */
ABT_STACK_SIZE = 4K;    /* prefetch and data aborts */
IRQ_STACK_SIZE = 8K;
SVC_STACK_SIZE = 64K;   /* the main loop */

SECTIONS
{
    . = 0x8000;
    __text_start = .;

    .text : {
        KEEP(*(.text.boot))     /* _start must be the first instruction */
        *(.text .text.*)
    }

    . = ALIGN(PAGE_SIZE);
    __text_end = .;

    .rodata : {
        *(.rodata .rodata.*)
    }

    .ARM.exidx : ALIGN(4) {
        *(.ARM.exidx .ARM.exidx.*)
    }

    . = ALIGN(PAGE_SIZE);
    __rodata_end = .;

    .data : {
        *(.data .data.*)
    }

    .bss (NOLOAD) : ALIGN(4) {
        __bss_start = .;
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(4);
        __bss_end = .;
    }

    /* Not part of the image. Each stack grows down from its top. */
    .stacks (NOLOAD) : ALIGN(PAGE_SIZE) {
        __stacks_start = .;
        . += GUARD_SIZE;
        __und_stack_bottom = .;
        . += UND_STACK_SIZE;
        __und_stack_top = .;
        . += GUARD_SIZE;
        __abt_stack_bottom = .;
        . += ABT_STACK_SIZE;
        __abt_stack_top = .;
        . += GUARD_SIZE;
        __irq_stack_bottom = .;
        . += IRQ_STACK_SIZE;
        __irq_stack_top = .;
        __svc_guard = .;
        . += SVC_GUARD_SIZE;
        __svc_stack_bottom = .;
        . += SVC_STACK_SIZE;
        __stack_top = .;
    }

    __kernel_end = .;

    /DISCARD/ : {
        *(.comment)
        *(.ARM.attributes)
    }
}

/* mmu.rs maps whole pages between these symbols; the stacks need 8-byte
 * alignment (AAPCS). */
ASSERT(__text_end % PAGE_SIZE == 0 && __rodata_end % PAGE_SIZE == 0
       && __stacks_start % PAGE_SIZE == 0 && __kernel_end % PAGE_SIZE == 0,
       "map boundaries must be page aligned")
ASSERT(__und_stack_top % 8 == 0 && __abt_stack_top % 8 == 0
       && __irq_stack_top % 8 == 0 && __stack_top % 8 == 0,
       "stacks must be 8-byte aligned")
/* The RAM test writes from 3 MB on (ramtest.rs), the reset note's copies are at 8 and
 * 12 MB (note.rs) and the heap starts at 16 MB (heap.rs). */
ASSERT(__kernel_end <= 0x00300000, "kernel image and stacks must end below 3 MB")
