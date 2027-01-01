/* Must match user::PE_SHIM. The shim is linked for where it is
   mapped, like everything else here - no relocation at load time. */
ENTRY(GetStdHandle)

SECTIONS {
    /* Must match PE_SHIM in kernel/src/user.rs. The program window in
       front of this grew from 512 KiB to 4 MiB when the first real
       downloaded program turned out not to fit, and this moved with
       it. */
    . = 0x0000080000400000;

    /* Twice sixty-four kilobytes at the front, left empty by the linker
       and filled in by tools/mkshim.py with what a Windows library
       starts with: its headers, and in a section of its own the export
       directory, which says where every function ended up. Twice,
       because the shim answers for kernelbase as well as kernel32 and
       the second half is kernelbase's own headers and directory. The
       tool says so if either does not fit. */
    __shim_table = .;
    . += 0x20000;

    .text   : { *(.text .text.* .ltext .ltext.*) }
    /* Each on pages of its own, so that code is not written and data
       is not run. */
    . = ALIGN(4096);
    __shim_rodata = .;
    .rodata : { *(.rodata .rodata.* .lrodata .lrodata.*) }
    . = ALIGN(4096);
    __shim_data = .;
    .data   : { *(.data .data.* .ldata .ldata.*) }
    .bss    : { *(.bss .bss.* .lbss .lbss.*) *(COMMON) }
    . = ALIGN(4096);
    __shim_end = .;

    /DISCARD/ : { *(.eh_frame) *(.comment) *(.note.*) }
}
