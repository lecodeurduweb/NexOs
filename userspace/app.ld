ENTRY(_user_start)

PHDRS {
    rx PT_LOAD FLAGS(5);
    rw PT_LOAD FLAGS(6);
}

SECTIONS {
    . = 0x0000010000000000;
    .text : {
        KEEP(*(.text.entry))
        *(.text .text.*)
        *(.rodata .rodata.*)
        . = ALIGN(4);
    } :rx

    . = ALIGN(4096);
    .data : { *(.data .data.* .sdata .sdata.*) } :rw
    .bss : { *(.bss .bss.* .sbss .sbss.*) *(COMMON) } :rw

    ASSERT(SIZEOF(.data) == 0, "NAP v1 does not support initialized writable globals")
    ASSERT(SIZEOF(.bss) <= 8192, "NAP v1 BSS limit is 8192 bytes")
    ASSERT(SIZEOF(.text) <= 2040, "NAP v1 code and constants must fit in 2040 bytes")
    /DISCARD/ : { *(.comment .note* .eh_frame* .got*) }
}
