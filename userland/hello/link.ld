/* Where the loader puts it. Must match process::USER_BASE. */
ENTRY(_start)

SECTIONS {
    . = 0x0000080000000000;

    __rx_start = .;
        /* The large code model emits .ltext and .lrodata rather than
       .text and .rodata. Matching only the short names leaves every
       section an orphan for the linker to place where it likes,
       which happens to look right and is not. */
    .text   : { *(.text .text.* .ltext .ltext.*) }
    .rodata : { *(.rodata .rodata.* .lrodata .lrodata.*) }
    /* The read-only half ends on a page boundary, because permissions
       are a per-page thing and the writable half must not share one
       with the instructions. */
    . = ALIGN(4096);
    __rx_end = .;

    __rw_start = .;
    .data : { *(.data .data.* .ldata .ldata.*) }
    __data_end = .;
    .bss  : { *(.bss .bss.* .lbss .lbss.*) *(COMMON) }
    . = ALIGN(4096);
    __rw_end = .;

    /DISCARD/ : { *(.eh_frame) *(.comment) *(.note.*) }
}
