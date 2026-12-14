/* Linked for the window the loader maps, so nothing needs relocating.

   A real Linux binary is linked wherever its toolchain chose - usually
   0x400000 for a non-PIE, or zero for a static PIE - and giving it a
   base is the next piece of work. This one is linked where Muninn puts
   programs, so the loader can prove the format and the system call
   interface without that in the way too. */
ENTRY(_start)

SECTIONS {
    . = 0x0000080000000000;

    .text   : { *(.text .text.* .ltext .ltext.*) }
    .rodata : { *(.rodata .rodata.* .lrodata .lrodata.*) }
    . = ALIGN(4096);
    .data   : { *(.data .data.* .ldata .ldata.*) }
    .bss    : { *(.bss .bss.* .lbss .lbss.* COMMON) }

    /DISCARD/ : { *(.eh_frame) *(.comment) *(.note.*) }
}
