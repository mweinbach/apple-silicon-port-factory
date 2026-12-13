//! Apple ld arguments for the final ARM64 executable, including hosts that
//! link libport_loader.a themselves. A static archive has no segment layout.
//!
//! XNU extends __PAGEZERO by the PIE slide. Leave both intact. Apple ld
//! orders __TEXT_EXEC immediately after __TEXT, before __DATA_CONST and
//! __DATA. Use that position for a dedicated, zero-fill *data* section.
//! No host instructions go there. Both maximum and initial protection are
//! RW, never executable. The real ARM64 instructions stay in __TEXT,__text.
//! Move immutable objects after the reservation on read-only, non-executable
//! pages. Exported strings own their bytes as static arrays so anonymous
//! literals in __cstring can stay with the rest of the host executable.
pub const FLAGS: &[&str] = &[
    "-rename_section",
    "__PFIMAGES",
    "__pfimages",
    "__TEXT_EXEC",
    "__pfimages",
    "-segprot",
    "__TEXT_EXEC",
    "rw",
    "rw",
    "-rename_section",
    "__TEXT",
    "__const",
    "__PFRO",
    "__const",
    "-segprot",
    "__PFRO",
    "r",
    "r",
];
