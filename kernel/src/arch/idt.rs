//! x86_64 Interrupt Descriptor Table (IDT), exception handlers, and `TrapFrame` dispatch.

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
use crate::arch::gdt::DOUBLE_FAULT_IST_INDEX;
use crate::arch::gdt::KERNEL_CODE_SELECTOR;
use core::sync::atomic::{AtomicU64, Ordering};

/// Number of entries in the x86_64 IDT.
pub const IDT_ENTRIES: usize = 256;

/// IDT gate type: 64-bit Interrupt Gate (clears `IF` on entry).
pub const GATE_INTERRUPT: u8 = 0x8E;
/// IDT gate type: 64-bit Trap Gate (leaves `IF` unchanged).
pub const GATE_TRAP: u8 = 0x8F;

/// Saved CPU register state and hardware interrupt frame passed to [`trap_dispatch`].
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct TrapFrame {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    pub vector: u64,
    pub error_code: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

const _: () = assert!(size_of::<TrapFrame>() == 22 * 8);

/// 16-byte x86_64 IDT gate descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct IdtEntry {
    pub offset_low: u16,
    pub selector: u16,
    pub ist: u8,
    pub type_attr: u8,
    pub offset_mid: u16,
    pub offset_high: u32,
    pub reserved: u32,
}

impl IdtEntry {
    /// Returns a non-present zeroed IDT entry.
    #[must_use]
    pub const fn missing() -> Self {
        Self {
            offset_low: 0,
            selector: 0,
            ist: 0,
            type_attr: 0,
            offset_mid: 0,
            offset_high: 0,
            reserved: 0,
        }
    }

    /// Encodes a 64-bit IDT gate descriptor targeting `handler` with `selector`, `ist` (`0..=7`),
    /// and `type_attr` (e.g. [`GATE_INTERRUPT`]).
    #[must_use]
    pub const fn new(handler: u64, selector: u16, ist: u8, type_attr: u8) -> Self {
        Self {
            offset_low: (handler & 0xFFFF) as u16,
            selector,
            ist: ist & 0x7,
            type_attr,
            offset_mid: ((handler >> 16) & 0xFFFF) as u16,
            offset_high: ((handler >> 32) & 0xFFFF_FFFF) as u32,
            reserved: 0,
        }
    }
}

/// IDTR pointer passed to `lidt`.
#[derive(Debug, Clone, Copy)]
#[repr(C, packed)]
pub struct IdtDescriptor {
    pub limit: u16,
    pub base: u64,
}

/// 256-entry x86_64 Interrupt Descriptor Table.
#[repr(C, align(16))]
pub struct IdtTable {
    entries: [IdtEntry; IDT_ENTRIES],
}

impl IdtTable {
    /// Creates an empty IDT with all 256 entries non-present.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: [IdtEntry::missing(); IDT_ENTRIES],
        }
    }

    /// Sets gate `vector` to `handler` with optional 1-based `ist` stack index (`0` = none).
    pub fn set_gate(&mut self, vector: u8, handler: u64, ist: u8, type_attr: u8) {
        self.entries[usize::from(vector)] =
            IdtEntry::new(handler, KERNEL_CODE_SELECTOR, ist, type_attr);
    }

    /// Returns a read-only reference to an IDT entry.
    #[must_use]
    pub const fn entry(&self, vector: u8) -> IdtEntry {
        self.entries[vector as usize]
    }

    /// Builds an [`IdtDescriptor`] pointing to this table.
    #[must_use]
    pub fn descriptor(&self) -> IdtDescriptor {
        IdtDescriptor {
            limit: (size_of::<Self>() - 1) as u16,
            base: core::ptr::from_ref(self) as u64,
        }
    }
}

impl Default for IdtTable {
    fn default() -> Self {
        Self::new()
    }
}

/// Interrupt handler callback receiving `&mut TrapFrame` and returning the `TrapFrame`
/// pointer (`rsp`) to restore upon `iretq` (allowing preemptive context switching).
pub type TrapHandler = fn(&mut TrapFrame) -> u64;

static IRQ_HANDLERS: [AtomicU64; IDT_ENTRIES] = [const { AtomicU64::new(0) }; IDT_ENTRIES];

/// Registers a dynamic handler for interrupt `vector` (`32..=255`).
pub fn register_trap_handler(vector: u8, handler: TrapHandler) {
    IRQ_HANDLERS[usize::from(vector)].store(handler as usize as u64, Ordering::Release);
}

/// Human-readable x86_64 CPU exception names for vectors `0..=21`.
#[must_use]
pub const fn exception_name(vector: u64) -> &'static str {
    match vector {
        0 => "#DE Divide Error",
        1 => "#DB Debug",
        2 => "#NMI Non-Maskable Interrupt",
        3 => "#BP Breakpoint",
        4 => "#OF Overflow",
        5 => "#BR Bound Range Exceeded",
        6 => "#UD Invalid Opcode",
        7 => "#NM Device Not Available",
        8 => "#DF Double Fault",
        9 => "Coprocessor Segment Overrun",
        10 => "#TS Invalid TSS",
        11 => "#NP Segment Not Present",
        12 => "#SS Stack-Segment Fault",
        13 => "#GP General Protection Fault",
        14 => "#PF Page Fault",
        16 => "#MF x87 Floating-Point",
        17 => "#AC Alignment Check",
        18 => "#MC Machine Check",
        19 => "#XM SIMD Floating-Point",
        20 => "#VE Virtualization",
        21 => "#CP Control Protection",
        _ => "Unknown Exception",
    }
}

/// Common Rust trap dispatcher called from assembly stubs with `TrapFrame` pointer.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[unsafe(no_mangle)]
extern "sysv64" fn trap_dispatch(frame: &mut TrapFrame) -> u64 {
    let vec = frame.vector;
    if vec < 32 {
        // Handle breakpoint cleanly so diagnostic tests can trigger `int3` if desired.
        if vec == 3 {
            crate::kprintln!(
                "[zeld-kernel] #BP at rip=0x{:016x} rsp=0x{:016x}",
                frame.rip,
                frame.rsp
            );
            return core::ptr::from_mut(frame) as u64;
        }
        let cr2 = if vec == 14 {
            crate::arch::cpu::read_cr2()
        } else {
            0
        };
        crate::kprintln!(
            "\n[zeld-kernel] EXCEPTION {} (vec={}) err=0x{:x} rip=0x{:016x} cs=0x{:x} rflags=0x{:x} rsp=0x{:016x} cr2=0x{:016x}",
            exception_name(vec),
            vec,
            frame.error_code,
            frame.rip,
            frame.cs,
            frame.rflags,
            frame.rsp,
            cr2
        );
        crate::arch::cpu::halt_forever();
    }

    let idx = vec as usize;
    if idx < IDT_ENTRIES {
        let addr = IRQ_HANDLERS[idx].load(Ordering::Acquire);
        if addr != 0 {
            // SAFETY: Non-zero values stored via `register_trap_handler` are valid `TrapHandler` pointers.
            let handler: TrapHandler = unsafe { core::mem::transmute(addr as usize) };
            return handler(frame);
        }
    }

    core::ptr::from_mut(frame) as u64
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
mod native {
    use super::*;
    use crate::sync::IrqSpinLock;

    static GLOBAL_IDT: IrqSpinLock<IdtTable> = IrqSpinLock::new(IdtTable::new());

    #[unsafe(naked)]
    unsafe extern "C" fn trap_common_entry() {
        core::arch::naked_asm!(
            "cld",
            "push rax",
            "push rbx",
            "push rcx",
            "push rdx",
            "push rsi",
            "push rdi",
            "push rbp",
            "push r8",
            "push r9",
            "push r10",
            "push r11",
            "push r12",
            "push r13",
            "push r14",
            "push r15",
            "mov rdi, rsp",
            "and rsp, -16",
            "call {dispatch}",
            "mov rsp, rax",
            "pop r15",
            "pop r14",
            "pop r13",
            "pop r12",
            "pop r11",
            "pop r10",
            "pop r9",
            "pop r8",
            "pop rbp",
            "pop rdi",
            "pop rsi",
            "pop rdx",
            "pop rcx",
            "pop rbx",
            "pop rax",
            "add rsp, 16",
            "iretq",
            dispatch = sym super::trap_dispatch,
        );
    }

    macro_rules! isr_no_err {
        ($name:ident, $vec:expr) => {
            #[unsafe(naked)]
            unsafe extern "C" fn $name() {
                core::arch::naked_asm!(
                    "push 0",
                    "push {vec}",
                    "jmp {common}",
                    vec = const $vec,
                    common = sym trap_common_entry,
                );
            }
        };
    }

    macro_rules! isr_err {
        ($name:ident, $vec:expr) => {
            #[unsafe(naked)]
            unsafe extern "C" fn $name() {
                core::arch::naked_asm!(
                    "push {vec}",
                    "jmp {common}",
                    vec = const $vec,
                    common = sym trap_common_entry,
                );
            }
        };
    }

    isr_no_err!(isr_0, 0);
    isr_no_err!(isr_1, 1);
    isr_no_err!(isr_2, 2);
    isr_no_err!(isr_3, 3);
    isr_no_err!(isr_4, 4);
    isr_no_err!(isr_5, 5);
    isr_no_err!(isr_6, 6);
    isr_no_err!(isr_7, 7);
    isr_err!(isr_8, 8);
    isr_no_err!(isr_9, 9);
    isr_err!(isr_10, 10);
    isr_err!(isr_11, 11);
    isr_err!(isr_12, 12);
    isr_err!(isr_13, 13);
    isr_err!(isr_14, 14);
    isr_no_err!(isr_15, 15);
    isr_no_err!(isr_16, 16);
    isr_err!(isr_17, 17);
    isr_no_err!(isr_18, 18);
    isr_no_err!(isr_19, 19);
    isr_no_err!(isr_20, 20);
    isr_err!(isr_21, 21);
    isr_no_err!(isr_22, 22);
    isr_no_err!(isr_23, 23);
    isr_no_err!(isr_24, 24);
    isr_no_err!(isr_25, 25);
    isr_no_err!(isr_26, 26);
    isr_no_err!(isr_27, 27);
    isr_no_err!(isr_28, 28);
    isr_err!(isr_29, 29);
    isr_err!(isr_30, 30);
    isr_no_err!(isr_31, 31);

    // Core hardware/APIC/scheduler IRQ vectors (32..=63) plus spurious vector 255.
    isr_no_err!(isr_32, 32);
    isr_no_err!(isr_33, 33);
    isr_no_err!(isr_34, 34);
    isr_no_err!(isr_35, 35);
    isr_no_err!(isr_36, 36);
    isr_no_err!(isr_37, 37);
    isr_no_err!(isr_38, 38);
    isr_no_err!(isr_39, 39);
    isr_no_err!(isr_40, 40);
    isr_no_err!(isr_41, 41);
    isr_no_err!(isr_42, 42);
    isr_no_err!(isr_43, 43);
    isr_no_err!(isr_44, 44);
    isr_no_err!(isr_45, 45);
    isr_no_err!(isr_46, 46);
    isr_no_err!(isr_47, 47);
    isr_no_err!(isr_48, 48);
    isr_no_err!(isr_49, 49);
    isr_no_err!(isr_50, 50);
    isr_no_err!(isr_51, 51);
    isr_no_err!(isr_52, 52);
    isr_no_err!(isr_53, 53);
    isr_no_err!(isr_54, 54);
    isr_no_err!(isr_55, 55);
    isr_no_err!(isr_56, 56);
    isr_no_err!(isr_57, 57);
    isr_no_err!(isr_58, 58);
    isr_no_err!(isr_59, 59);
    isr_no_err!(isr_60, 60);
    isr_no_err!(isr_61, 61);
    isr_no_err!(isr_62, 62);
    isr_no_err!(isr_63, 63);
    isr_no_err!(isr_240, 240);
    isr_no_err!(isr_254, 254);
    isr_no_err!(isr_255, 255);

    /// Initializes the global IDT with exception handlers, IST1 for `#DF`, and IRQ stubs,
    /// then loads `IDTR` on the calling CPU.
    pub fn init_and_load_bsp() {
        {
            let mut idt = GLOBAL_IDT.lock();
            let exc: [unsafe extern "C" fn(); 32] = [
                isr_0, isr_1, isr_2, isr_3, isr_4, isr_5, isr_6, isr_7, isr_8, isr_9, isr_10,
                isr_11, isr_12, isr_13, isr_14, isr_15, isr_16, isr_17, isr_18, isr_19, isr_20,
                isr_21, isr_22, isr_23, isr_24, isr_25, isr_26, isr_27, isr_28, isr_29, isr_30,
                isr_31,
            ];
            for (vec, handler) in exc.into_iter().enumerate() {
                let ist = if vec == 8 { DOUBLE_FAULT_IST_INDEX } else { 0 };
                let attr = if vec == 3 { GATE_TRAP } else { GATE_INTERRUPT };
                idt.set_gate(vec as u8, handler as usize as u64, ist, attr);
            }

            let irqs: [(u8, unsafe extern "C" fn()); 35] = [
                (32, isr_32),
                (33, isr_33),
                (34, isr_34),
                (35, isr_35),
                (36, isr_36),
                (37, isr_37),
                (38, isr_38),
                (39, isr_39),
                (40, isr_40),
                (41, isr_41),
                (42, isr_42),
                (43, isr_43),
                (44, isr_44),
                (45, isr_45),
                (46, isr_46),
                (47, isr_47),
                (48, isr_48),
                (49, isr_49),
                (50, isr_50),
                (51, isr_51),
                (52, isr_52),
                (53, isr_53),
                (54, isr_54),
                (55, isr_55),
                (56, isr_56),
                (57, isr_57),
                (58, isr_58),
                (59, isr_59),
                (60, isr_60),
                (61, isr_61),
                (62, isr_62),
                (63, isr_63),
                (240, isr_240),
                (254, isr_254),
                (255, isr_255),
            ];
            for (vec, handler) in irqs {
                idt.set_gate(vec, handler as usize as u64, 0, GATE_INTERRUPT);
            }
        }
        load_on_current_cpu();
    }

    /// Loads the shared kernel `IDTR` onto the calling CPU (used by BSP and APs).
    pub fn load_on_current_cpu() {
        let idtr = GLOBAL_IDT.lock().descriptor();
        // SAFETY: `GLOBAL_IDT` is static, valid for the kernel lifetime, and initialized.
        unsafe {
            core::arch::asm!("lidt [{}]", in(reg) &idtr, options(nostack, preserves_flags));
        }
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub use native::{init_and_load_bsp, load_on_current_cpu};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idt_entry_encodes_64bit_address_and_ist() {
        let mut idt = IdtTable::new();
        let handler = 0xFFFF_FFFF_8001_2345u64;
        idt.set_gate(
            8,
            handler,
            crate::arch::gdt::DOUBLE_FAULT_IST_INDEX,
            GATE_INTERRUPT,
        );

        let entry = idt.entry(8);
        assert_eq!(entry.offset_low, 0x2345);
        assert_eq!(entry.offset_mid, 0x8001);
        assert_eq!(entry.offset_high, 0xFFFF_FFFF);
        assert_eq!(entry.selector, KERNEL_CODE_SELECTOR);
        assert_eq!(entry.ist, 1);
        assert_eq!(entry.type_attr, GATE_INTERRUPT);

        let decoded = u64::from(entry.offset_low)
            | (u64::from(entry.offset_mid) << 16)
            | (u64::from(entry.offset_high) << 32);
        assert_eq!(decoded, handler);
    }

    #[test]
    fn exception_names_cover_standard_vectors() {
        assert_eq!(exception_name(8), "#DF Double Fault");
        assert_eq!(exception_name(14), "#PF Page Fault");
        assert_eq!(exception_name(13), "#GP General Protection Fault");
    }
}
