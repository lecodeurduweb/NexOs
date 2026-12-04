/* NexOS EL0 Userspace Linker Script
 * Mapped at isolated user virtual address 0x0000_0100_0000_0000 (L0[2]).
 * Compatible with both GNU ld >= 2.37 and LLVM lld (rust-lld -flavor gnu).
 */
ENTRY(_user_start)

PHDRS
{
    rx PT_LOAD FLAGS(5); /* R | X */
    rw PT_LOAD FLAGS(6); /* R | W */
}

SECTIONS
{
    . = 0x0000010000000000;

    .text : ALIGN(4096) {
        KEEP(*(.text.entry))
        *(.text .text.*)
        . = ALIGN(4096);
    } :rx

    .rodata : ALIGN(4096) {
        *(.rodata .rodata.*)
        . = ALIGN(4096);
    } :rx

    /* Keep ARM exception tables in the read-only segment so GNU ld >= 2.37
     * does not create an orphan RWX segment. */
    .ARM.extab : ALIGN(4096) {
        *(.ARM.extab* .gnu.linkonce.armextab.*)
        . = ALIGN(4096);
    } :rx

    .ARM.exidx : ALIGN(4096) {
        *(.ARM.exidx* .gnu.linkonce.armexidx.*)
        . = ALIGN(4096);
    } :rx

    .data : ALIGN(4096) {
        *(.data .data.*)
        . = ALIGN(4096);
    } :rw

    .bss (NOLOAD) : ALIGN(4096) {
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(4096);
    } :rw

    /DISCARD/ : {
        *(.comment)
        *(.note*)
        *(.eh_frame*)
        *(.interp)
        *(.dynamic)
        *(.dynsym)
        *(.dynstr)
        *(.gnu.hash)
        *(.hash)
        *(.got*)
        *(.ARM.attributes)
    }

    ASSERT((ADDR(.text) % 4096) == 0, "text must be 4K aligned")
}
