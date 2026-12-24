/* Must match user::PE_SHIM. The shim is linked for where it is
   mapped, like everything else here - no relocation at load time. */
ENTRY(GetStdHandle)

SECTIONS {
    /* Must match PE_SHIM in kernel/src/user.rs. The program window in
       front of this grew from 512 KiB to 4 MiB when the first real
       downloaded program turned out not to fit, and this moved with
       it. */
    . = 0x0000080000400000;

    /* Sixty-four kilobytes at the front, left empty by the linker and
       filled in by tools/mkshim.py with the address of every exported
       function. The loader looks for it here and nowhere else.

       Each entry is a 64-byte name and an 8-byte address, so this holds
       about nine hundred. It was eight kilobytes, which held 113 and was
       reached - and thirty-two, which held 455 and was reached by what a
       Unity player asks for - the tool said so rather than writing past
       the end, which is the only reason that was a one-line fix instead
       of a morning. The number must match TABLE_SIZE in mkshim.py;
       the kernel's win32.rs checks a count against the same
       0x10000 when it reads the table, so that is the third place. */
    __shim_table = .;
    . += 0x10000;

    .text   : { *(.text .text.* .ltext .ltext.*) }
    .rodata : { *(.rodata .rodata.* .lrodata .lrodata.*) }
    .data   : { *(.data .data.* .ldata .ldata.*) }
    .bss    : { *(.bss .bss.* .lbss .lbss.*) *(COMMON) }
    . = ALIGN(4096);
    __shim_end = .;

    /DISCARD/ : { *(.eh_frame) *(.comment) *(.note.*) }
}
