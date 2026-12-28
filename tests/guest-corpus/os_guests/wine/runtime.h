/* Guard guest-only changes to the virtual desktop, clock and registry.
 * Validate the synthetic image shape before invoking these APIs. */
static inline BOOL is_port_builtin(HMODULE module) {
    const IMAGE_DOS_HEADER *dos = (const void *)module;
    if (!dos || dos->e_magic != IMAGE_DOS_SIGNATURE || dos->e_lfanew != 0x80)
        return FALSE;
    const IMAGE_NT_HEADERS64 *nt = (const void *)((const BYTE *)module + dos->e_lfanew);
    const IMAGE_SECTION_HEADER *sections = IMAGE_FIRST_SECTION(nt);
    /* Only the synthetic NTDLL has a third section for its exception slot. */
    BOOL layout = nt->FileHeader.NumberOfSections == 2 ||
                  (nt->FileHeader.NumberOfSections == 3 &&
                   module == GetModuleHandleA("ntdll.dll") &&
                   !memcmp(sections[2].Name, ".mrdata", 8));
    return nt->Signature == IMAGE_NT_SIGNATURE && layout &&
           nt->OptionalHeader.FileAlignment == 4096 && nt->OptionalHeader.AddressOfEntryPoint == 0 &&
           !memcmp(sections[0].Name, ".rdata", 6) && !memcmp(sections[1].Name, ".text", 5);
}
