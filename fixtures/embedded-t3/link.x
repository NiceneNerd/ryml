MEMORY
{
    FLASH : ORIGIN = 0x00000000, LENGTH = 2M
    RAM : ORIGIN = 0x20000000, LENGTH = 64K
}

SECTIONS
{
    .text :
    {
        *(.text .text.*);
        KEEP(*(.rodata .rodata.*));
    } > FLASH

    .ARM.exidx :
    {
        *(.ARM.exidx .ARM.exidx.* .gnu.linkonce.armexidx.*);
    } > FLASH

    .data :
    {
        KEEP(*(.data .data.* .data.rel.ro .data.rel.ro.*));
    } > RAM AT > FLASH

    .bss (NOLOAD) :
    {
        *(.bss .bss.*);
        *(COMMON);
    } > RAM
}
