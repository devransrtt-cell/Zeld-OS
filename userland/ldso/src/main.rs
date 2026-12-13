//! Zeld OS Dynamic Linker (ld.so) — Stage 6 Linux ABI
//!
//! Minimal ld.so implementation for loading dynamically linked ELF64 executables.
//! Loaded by the kernel as PT_INTERP, resolves DT_NEEDED shared libraries,
//! performs relocations, and transfers control to the main executable.

#![no_std]
#![no_main]
#![allow(
    dead_code,
    unused_variables,
    unused_mut,
    unused_imports,
    unused_assignments
)]

use core::arch::asm;
use core::ptr;

// Syscall numbers (matching kernel's int 0x80 interface)
const SYS_EXIT: u64 = 0;
const SYS_LOG: u64 = 5;
const SYS_MAP: u64 = 10;
const SYS_UNMAP: u64 = 11;

const PAGE_SIZE: usize = 4096;

/// Simple logging via SYS_LOG syscall.
fn log(msg: &[u8]) {
    unsafe {
        asm!(
            "int 0x80",
            in("rax") SYS_LOG,
            in("rdi") msg.as_ptr(),
            in("rsi") msg.len(),
            in("rdx") 0,
            options(nostack, preserves_flags)
        );
    }
}

fn log_str(s: &str) {
    log(s.as_bytes());
}

/// Exit the process.
fn exit(code: u64) -> ! {
    unsafe {
        asm!(
            "int 0x80",
            in("rax") SYS_EXIT,
            in("rdi") code,
            in("rsi") 0,
            in("rdx") 0,
            options(nostack, preserves_flags, noreturn)
        );
    }
}

/// Align down to page boundary.
const fn align_down(addr: usize) -> usize {
    addr & !(PAGE_SIZE - 1)
}

/// Align up to page boundary.
const fn align_up(addr: usize) -> usize {
    (addr + PAGE_SIZE - 1) & !(PAGE_SIZE - 1)
}

/// ELF64 constants.
mod elf {
    pub const ELF_MAGIC: [u8; 4] = [0x7F, b'E', b'L', b'F'];
    pub const ELFCLASS64: u8 = 2;
    pub const ELFDATA2LSB: u8 = 1;
    pub const ET_DYN: u16 = 3;
    pub const EM_X86_64: u16 = 62;
    pub const PT_LOAD: u32 = 1;
    pub const PT_DYNAMIC: u32 = 2;
    pub const PT_INTERP: u32 = 3;
    pub const PT_PHDR: u32 = 6;
    pub const PF_X: u32 = 0x1;
    pub const PF_W: u32 = 0x2;
    pub const PF_R: u32 = 0x4;
    pub const EHDR_SIZE: usize = 64;
    pub const PHDR_SIZE: usize = 56;
    pub const DYN_ENTRY_SIZE: usize = 16;

    pub const DT_NULL: u64 = 0;
    pub const DT_NEEDED: u64 = 1;
    pub const DT_STRTAB: u64 = 5;
    pub const DT_STRSZ: u64 = 10;
    pub const DT_SYMTAB: u64 = 6;
    pub const DT_SYMENT: u64 = 11;
    pub const DT_RELA: u64 = 7;
    pub const DT_RELASZ: u64 = 8;
    pub const DT_RELAENT: u64 = 9;
    pub const DT_HASH: u64 = 4;
    pub const DT_PLTREL: u64 = 20;
    pub const DT_JMPREL: u64 = 23;
    pub const DT_PLTRELSZ: u64 = 2;
    pub const DT_INIT: u64 = 12;
    pub const DT_FINI: u64 = 13;
    pub const DT_INIT_ARRAY: u64 = 25;
    pub const DT_FINI_ARRAY: u64 = 26;
    pub const DT_INIT_ARRAYSZ: u64 = 27;
    pub const DT_FINI_ARRAYSZ: u64 = 28;
    pub const DT_RUNPATH: u64 = 29;
    pub const DT_FLAGS_1: u64 = 0x6ffffffe;

    pub const R_X86_64_RELATIVE: u32 = 8;
    pub const R_X86_64_JUMP_SLOT: u32 = 7;
    pub const R_X86_64_GLOB_DAT: u32 = 6;
    pub const R_X86_64_64: u32 = 1;
    pub const R_X86_64_COPY: u32 = 5;

    #[repr(C)]
    pub struct Elf64Ehdr {
        pub e_ident: [u8; 16],
        pub e_type: u16,
        pub e_machine: u16,
        pub e_version: u32,
        pub e_entry: u64,
        pub e_phoff: u64,
        pub e_shoff: u64,
        pub e_flags: u32,
        pub e_ehsize: u16,
        pub e_phentsize: u16,
        pub e_phnum: u16,
        pub e_shentsize: u16,
        pub e_shnum: u16,
        pub e_shstrndx: u16,
    }

    #[repr(C)]
    pub struct Elf64Phdr {
        pub p_type: u32,
        pub p_flags: u32,
        pub p_offset: u64,
        pub p_vaddr: u64,
        pub p_paddr: u64,
        pub p_filesz: u64,
        pub p_memsz: u64,
        pub p_align: u64,
    }

    #[repr(C)]
    pub struct Elf64Dyn {
        pub d_tag: u64,
        pub d_val: u64,
    }

    #[repr(C)]
    pub struct Elf64Rela {
        pub r_offset: u64,
        pub r_info: u64,
        pub r_addend: i64,
    }

    #[repr(C)]
    pub struct Elf64Sym {
        pub st_name: u32,
        pub st_info: u8,
        pub st_other: u8,
        pub st_shndx: u16,
        pub st_value: u64,
        pub st_size: u64,
    }

    pub const STB_GLOBAL: u8 = 1;
    pub const STB_WEAK: u8 = 2;
    pub const STT_FUNC: u8 = 2;
    pub const STT_OBJECT: u8 = 1;
}

/// Library loaded by the dynamic linker.
struct Library {
    base: usize,
    dynamic: *const elf::Elf64Dyn,
    strtab: *const u8,
    symtab: *const elf::Elf64Sym,
    syment: usize,
    hash: *const u32,
    rela: *const elf::Elf64Rela,
    relasz: usize,
    jmprel: *const elf::Elf64Rela,
    pltrelsz: usize,
    name: &'static str,
}

/// Dynamic linker state.
struct DynamicLinker {
    /// Base address where ld.so itself is loaded.
    ldsobase: usize,
    /// Main executable base address.
    main_base: usize,
    /// Main executable entry point.
    main_entry: usize,
    /// Program headers of main executable.
    main_phdrs: *const elf::Elf64Phdr,
    /// Number of program headers.
    main_phnum: usize,
    /// Dynamic section of main executable.
    main_dynamic: *const elf::Elf64Dyn,
    main_dynamic_len: usize,
    /// String table for main executable.
    main_strtab: *const u8,
    /// Symbol table for main executable.
    main_symtab: *const elf::Elf64Sym,
    /// Symbol entry size.
    main_syment: usize,
    /// Relocation table (RELA) for main executable.
    main_rela: *const elf::Elf64Rela,
    main_relasz: usize,
    /// PLT relocation table.
    main_jmprel: *const elf::Elf64Rela,
    main_pltrelsz: usize,
    /// Hash table.
    main_hash: *const u32,
    /// Loaded shared libraries.
    libraries: [Option<Library>; 16],
    lib_count: usize,
}

impl DynamicLinker {
    fn new() -> Self {
        Self {
            ldsobase: 0,
            main_base: 0,
            main_entry: 0,
            main_phdrs: ptr::null(),
            main_phnum: 0,
            main_dynamic: ptr::null(),
            main_dynamic_len: 0,
            main_strtab: ptr::null(),
            main_symtab: ptr::null(),
            main_syment: 0,
            main_rela: ptr::null(),
            main_relasz: 0,
            main_jmprel: ptr::null(),
            main_pltrelsz: 0,
            main_hash: ptr::null(),
            libraries: [
                None, None, None, None, None, None, None, None, None, None, None, None, None, None,
                None, None,
            ],
            lib_count: 0,
        }
    }

    /// Initialize the dynamic linker from the auxiliary vector.
    unsafe fn init_from_auxv(&mut self, auxv: &[usize]) {
        for pair in auxv.chunks(2) {
            if pair.len() < 2 {
                break;
            }
            let (typ, val) = (pair[0], pair[1]);
            match typ {
                3 => {
                    // AT_PHDR
                    self.main_phdrs = val as *const elf::Elf64Phdr;
                }
                4 => {
                    // AT_PHNUM
                    self.main_phnum = val;
                }
                5 => {
                    // AT_ENTRY
                    self.main_entry = val;
                }
                7 => {
                    // AT_DYNAMIC
                    self.main_dynamic = val as *const elf::Elf64Dyn;
                }
                9 => {
                    // AT_BASE (interpreter base)
                    self.ldsobase = val;
                }
                _ => {}
            }
        }
    }

    /// Parse dynamic section and populate fields.
    fn parse_dynamic(&mut self) {
        if self.main_dynamic.is_null() || self.main_dynamic_len == 0 {
            return;
        }
        let dynamic =
            unsafe { core::slice::from_raw_parts(self.main_dynamic, self.main_dynamic_len) };
        for entry in dynamic {
            match entry.d_tag {
                elf::DT_STRTAB => self.main_strtab = entry.d_val as *const u8,
                elf::DT_SYMTAB => self.main_symtab = entry.d_val as *const elf::Elf64Sym,
                elf::DT_SYMENT => self.main_syment = entry.d_val as usize,
                elf::DT_RELA => self.main_rela = entry.d_val as *const elf::Elf64Rela,
                elf::DT_RELASZ => self.main_relasz = entry.d_val as usize,
                elf::DT_JMPREL => self.main_jmprel = entry.d_val as *const elf::Elf64Rela,
                elf::DT_PLTRELSZ => self.main_pltrelsz = entry.d_val as usize,
                elf::DT_HASH => self.main_hash = entry.d_val as *const u32,
                elf::DT_NULL => break,
                _ => {}
            }
        }
    }

    /// Find a symbol in the main executable or loaded libraries.
    fn find_symbol(&self, name: &[u8]) -> Option<u64> {
        // Search main executable
        if let Some(addr) = self.search_symtab(
            name,
            self.main_strtab,
            self.main_symtab,
            self.main_syment,
            self.main_base,
        ) {
            return Some(addr);
        }
        // Search loaded libraries
        for lib in self.libraries.iter().flatten() {
            if let Some(addr) =
                self.search_symtab(name, lib.strtab, lib.symtab, lib.syment, lib.base)
            {
                return Some(addr);
            }
        }
        None
    }

    fn search_symtab(
        &self,
        name: &[u8],
        strtab: *const u8,
        symtab: *const elf::Elf64Sym,
        syment: usize,
        base: usize,
    ) -> Option<u64> {
        if strtab.is_null() || symtab.is_null() || syment == 0 {
            return None;
        }
        // Simple linear search (hash table lookup would be faster)
        let mut sym_ptr = symtab;
        loop {
            let sym = unsafe { &*sym_ptr };
            if sym.st_name == 0 && sym.st_value == 0 && sym.st_size == 0 && sym.st_shndx == 0 {
                break; // End of table (null terminator)
            }
            let sym_name_ptr = unsafe { strtab.add(sym.st_name as usize) };
            let mut sym_name_len = 0;
            while unsafe { *sym_name_ptr.add(sym_name_len) } != 0 {
                sym_name_len += 1;
            }
            let sym_name = unsafe { core::slice::from_raw_parts(sym_name_ptr, sym_name_len) };
            if sym_name == name {
                return Some(base as u64 + sym.st_value);
            }
            sym_ptr = unsafe { (sym_ptr as *const u8).add(syment) as *const elf::Elf64Sym };
        }
        None
    }

    /// Load a shared library by name.
    fn load_library(&mut self, name: &str) -> Result<(), ()> {
        log_str("ld.so: loading library ");
        log_str(name);
        log_str("\n");
        // TODO: Actually load the library from disk, map PT_LOAD segments,
        // parse its dynamic section, and add to self.libraries.
        Err(())
    }

    /// Process relocations for the main executable.
    fn relocate_main(&mut self) -> Result<(), ()> {
        // Process RELA relocations
        if !self.main_rela.is_null() && self.main_relasz > 0 {
            let count = self.main_relasz / core::mem::size_of::<elf::Elf64Rela>();
            for i in 0..count {
                let rela = unsafe { &*self.main_rela.add(i) };
                let typ = (rela.r_info & 0xFFFFFFFF) as u32;
                let sym_idx = (rela.r_info >> 32) as u32;
                let addr = self.main_base + rela.r_offset as usize;

                match typ {
                    elf::R_X86_64_RELATIVE => {
                        // Relative relocation: *addr = base + addend
                        let val = self.main_base + rela.r_addend as usize;
                        unsafe { (addr as *mut u64).write(val as u64) };
                    }
                    elf::R_X86_64_GLOB_DAT | elf::R_X86_64_JUMP_SLOT => {
                        // Symbol lookup
                        if sym_idx != 0 {
                            let sym = unsafe { &*self.main_symtab.add(sym_idx as usize) };
                            let name_ptr = unsafe { self.main_strtab.add(sym.st_name as usize) };
                            let mut name_len = 0;
                            while unsafe { *name_ptr.add(name_len) } != 0 {
                                name_len += 1;
                            }
                            let name = unsafe { core::slice::from_raw_parts(name_ptr, name_len) };
                            if let Some(sym_addr) = self.find_symbol(name) {
                                unsafe { (addr as *mut u64).write(sym_addr) };
                            } else {
                                log_str("ld.so: unresolved symbol ");
                                log(unsafe { core::slice::from_raw_parts(name_ptr, name_len) });
                                log_str("\n");
                                return Err(());
                            }
                        }
                    }
                    elf::R_X86_64_64 => {
                        // 64-bit absolute
                        if sym_idx != 0 {
                            let sym = unsafe { &*self.main_symtab.add(sym_idx as usize) };
                            let val =
                                self.main_base + sym.st_value as usize + rela.r_addend as usize;
                            unsafe { (addr as *mut u64).write(val as u64) };
                        }
                    }
                    _ => {
                        log_str("ld.so: unsupported relocation type\n");
                        return Err(());
                    }
                }
            }
        }
        // Process PLT relocations (JUMP_SLOT)
        if !self.main_jmprel.is_null() && self.main_pltrelsz > 0 {
            let count = self.main_pltrelsz / core::mem::size_of::<elf::Elf64Rela>();
            for i in 0..count {
                let rela = unsafe { &*self.main_jmprel.add(i) };
                let typ = (rela.r_info & 0xFFFFFFFF) as u32;
                let sym_idx = (rela.r_info >> 32) as u32;
                let addr = self.main_base + rela.r_offset as usize;

                if typ == elf::R_X86_64_JUMP_SLOT && sym_idx != 0 {
                    let sym = unsafe { &*self.main_symtab.add(sym_idx as usize) };
                    let name_ptr = unsafe { self.main_strtab.add(sym.st_name as usize) };
                    let mut name_len = 0;
                    while unsafe { *name_ptr.add(name_len) } != 0 {
                        name_len += 1;
                    }
                    let name = unsafe { core::slice::from_raw_parts(name_ptr, name_len) };
                    if let Some(sym_addr) = self.find_symbol(name) {
                        unsafe { (addr as *mut u64).write(sym_addr) };
                    } else {
                        log_str("ld.so: unresolved PLT symbol ");
                        log(unsafe { core::slice::from_raw_parts(name_ptr, name_len) });
                        log_str("\n");
                        return Err(());
                    }
                }
            }
        }
        Ok(())
    }

    /// Load DT_NEEDED libraries.
    fn load_needed(&mut self) -> Result<(), ()> {
        if self.main_dynamic.is_null() || self.main_dynamic_len == 0 {
            return Ok(());
        }
        let dynamic =
            unsafe { core::slice::from_raw_parts(self.main_dynamic, self.main_dynamic_len) };
        for entry in dynamic {
            if entry.d_tag == elf::DT_NEEDED {
                let offset = entry.d_val as usize;
                if !self.main_strtab.is_null() {
                    let name_ptr = unsafe { self.main_strtab.add(offset) };
                    let mut name_len = 0;
                    while unsafe { *name_ptr.add(name_len) } != 0 {
                        name_len += 1;
                    }
                    let name = unsafe { core::slice::from_raw_parts(name_ptr, name_len) };
                    if let Ok(name_str) = core::str::from_utf8(name) {
                        log_str("ld.so: DT_NEEDED ");
                        log_str(name_str);
                        log_str("\n");
                        // self.load_library(name_str)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Run the dynamic linker and transfer to main executable.
    unsafe fn run(mut self, _argc: usize, _argv: *const *const u8, _envp: *const *const u8) -> ! {
        log_str("ld.so: starting\n");

        // Parse dynamic section
        self.parse_dynamic();

        // Load needed libraries
        if self.load_needed().is_err() {
            log_str("ld.so: failed to load needed libraries\n");
            exit(1);
        }

        // Process relocations
        if self.relocate_main().is_err() {
            log_str("ld.so: relocation failed\n");
            exit(1);
        }

        log_str("ld.so: transferring to main executable\n");

        // Transfer control to main executable entry point
        asm!(
            "jmp {entry}",
            entry = in(reg) self.main_entry,
            options(noreturn)
        );
    }
}

/// Entry point for ld.so.
/// The kernel passes: argc, argv, envp, auxv on the stack.
#[no_mangle]
pub extern "C" fn _start() -> ! {
    // Stack layout (System V AMD64 ABI for interpreter):
    // rsp -> argc
    // rsp+8 -> argv[0]
    // ... argv[argc-1]
    // argv[argc] = NULL
    // envp[0] ...
    // envp[envc] = NULL
    // auxv[0] ...
    // auxv[auxc] = {AT_NULL, 0}

    let argc: usize;
    let argv: *const *const u8;
    let envp: *const *const u8;
    let auxv: *const usize;

    unsafe {
        asm!(
            "mov {}, rdi",    // argc
            "mov {}, rsi",    // argv
            "mov {}, rdx",    // envp
            "mov {}, rcx",    // auxv
            out(reg) argc,
            out(reg) argv,
            out(reg) envp,
            out(reg) auxv,
            options(nostack)
        );
    }

    // Find auxv (after envp NULL terminator)
    let auxv = unsafe {
        let mut p = envp;
        while !(*p).is_null() {
            p = p.add(1);
        }
        p.add(1) as *const usize
    };

    let mut linker = DynamicLinker::new();
    unsafe {
        linker.init_from_auxv(core::slice::from_raw_parts(auxv, 64));
        linker.run(argc, argv, envp)
    };
}

#[cfg(not(test))]
#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    log_str("ld.so: PANIC\n");
    exit(1);
}
