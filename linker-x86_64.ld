/* Tell the linker that we want an x86_64 ELF64 output file */
OUTPUT_FORMAT(elf64-x86-64)

/* We want the symbol kmain to be our entry point */
ENTRY(_start)

/* Define the program headers we want so the bootloader gives us the right */
/* MMU permissions; this also allows us to exert more control over the linking */
/* process. */
PHDRS
{
    text    PT_LOAD;
    rodata  PT_LOAD;
    data    PT_LOAD;
    eh_frame_hdr PT_GNU_EH_FRAME; /* GNU unwind header segment */
}

SECTIONS
{
    /* We want to be placed in the topmost 2GiB of the address space, for optimisations */
    /* and because that is what the Limine spec mandates. */
    /* Any address in this region will do, but often 0xffffffff80000000 is chosen as */
    /* that is the beginning of the region. */
    . = 0xffffffff80000000;

    __kernel_start = .;

    .text : {
        *(.text .text.*)
    } :text

    /* Move to the next memory page for .rodata */
    . = ALIGN(CONSTANT(MAXPAGESIZE));

    .rodata : {
        *(.rodata .rodata.*)
    } :rodata

    /* Linker-generated fast binary search lookup table for DWARF frames */
    .eh_frame_hdr : {
        __eh_frame_hdr_start = .;
        *(.eh_frame_hdr .eh_frame_hdr.*)
        __eh_frame_hdr_end = .;
    } :rodata :eh_frame_hdr

    /* DWARF Call Frame Information (CFI) for stack unwinding */
    .eh_frame : {
        . = ALIGN(8);
        __eh_frame_start = .;
        KEEP(*(.eh_frame .eh_frame.*))
        __eh_frame_end = .;
    } :rodata

    /* Kernel test table: the header, then the descriptors the symbols bound (see testing/test-types). */
    .kernel_tests : {
        KEEP(*(.kernel_tests.header))
        __kernel_tests_start = .;
        KEEP(*(.kernel_tests.entries))
        __kernel_tests_end = .;
    } :rodata

    . = ALIGN(64);

    __cpu_local_start = .;
    .percpu : {
        KEEP(*(.cpu_local .cpu_local.*))
    } :rodata
    __cpu_local_end = .;

    /* Move to the next memory page for .data */
    . = ALIGN(CONSTANT(MAXPAGESIZE));

    .data : {
        *(.data .data.*)

        /* Place the sections that contain the Limine requests as part of the .data */
        /* output section. */
        KEEP(*(.requests_start_marker))
        KEEP(*(.requests))
        KEEP(*(.requests_end_marker))

    } :data

    /* NOTE: .bss needs to be the last thing mapped to :data, otherwise lots of */
    /* unnecessary zeros will be written to the binary. */
    /* If you need, for example, .init_array and .fini_array, those should be placed */
    /* above this. */
    .bss : {
        *(.bss .bss.*)
        *(COMMON)
    } :data

    __kernel_end = .;

    /* Discard .note.* since they may cause issues on some hosts. */
    /DISCARD/ : {
        *(.note .note.*)
    }
}
