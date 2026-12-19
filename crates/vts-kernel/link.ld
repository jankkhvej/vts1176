/*
 * Memory layout of kernel.img on the Raspberry Pi 1 (BCM2835).
 *
 * The GPU firmware loads a 32-bit kernel.img to physical address 0x8000 and
 * jumps to its first byte. Everything below 0x8000 is left alone for now
 * (ATAGS at 0x100, the exception vectors later go to 0x0).
 */

ENTRY(_start)

BOOT_STACK_SIZE = 64K;

SECTIONS
{
    . = 0x8000;

    .text : {
        KEEP(*(.text.boot))     /* _start must be the first instruction */
        *(.text .text.*)
    }

    .rodata : ALIGN(4) {
        *(.rodata .rodata.*)
    }

    .ARM.exidx : ALIGN(4) {
        *(.ARM.exidx .ARM.exidx.*)
    }

    .data : ALIGN(4) {
        *(.data .data.*)
    }

    .bss (NOLOAD) : ALIGN(4) {
        __bss_start = .;
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(4);
        __bss_end = .;
    }

    /* Boot stack, grows down from __stack_top. Not part of the image. */
    .stack (NOLOAD) : ALIGN(16) {
        . += BOOT_STACK_SIZE;
        __stack_top = .;
    }

    /DISCARD/ : {
        *(.comment)
        *(.ARM.attributes)
    }
}
