/* Must match user::PE_SHIM. The shim is linked for where it is
   mapped, like everything else here - no relocation at load time. */
ENTRY(GetStdHandle)

SECTIONS {
    . = 0x0000080000080000;

    /* Eight kilobytes at the front, left empty by the linker and filled
       in by tools/mkshim.py with the address of every exported
       function. The loader looks for it here and nowhere else. */
    __shim_table = .;
    . += 0x2000;

    .text   : { *(.text .text.* .ltext .ltext.*) }
    .rodata : { *(.rodata .rodata.* .lrodata .lrodata.*) }
    .data   : { *(.data .data.* .ldata .ldata.*) }
    .bss    : { *(.bss .bss.* .lbss .lbss.*) *(COMMON) }
    . = ALIGN(4096);
    __shim_end = .;

    /DISCARD/ : { *(.eh_frame) *(.comment) *(.note.*) }
}
