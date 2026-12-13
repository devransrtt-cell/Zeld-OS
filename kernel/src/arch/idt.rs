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
/// IDT gate type: 64-bit User Interrupt Gate (`DPL = 3`, callable from Ring 3 via `int 0x80`).
pub const GATE_USER_INTERRUPT: u8 = 0xEE;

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

    /// Returns a read-only copy of an IDT entry.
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
    assert!(
        vector >= 32,
        "exception vectors 0..=31 cannot be overwritten"
    );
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
        if vec == 3 {
            crate::kprintln_unlocked!(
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
        crate::kprintln_unlocked!(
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
        if (frame.cs & 3) == 3 {
            return crate::sched::exit_user_from_trap(frame);
        }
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

    #[unsafe(naked)]
    unsafe extern "C" fn isr_no_err_stub<const VEC: usize>() {
        core::arch::naked_asm!(
            "push 0",
            "push {vec}",
            "jmp {common}",
            vec = const VEC,
            common = sym trap_common_entry,
        );
    }

    #[unsafe(naked)]
    unsafe extern "C" fn isr_err_stub<const VEC: usize>() {
        core::arch::naked_asm!(
            "push {vec}",
            "jmp {common}",
            vec = const VEC,
            common = sym trap_common_entry,
        );
    }

    const fn has_error_code(vec: usize) -> bool {
        matches!(vec, 8 | 10 | 11 | 12 | 13 | 14 | 17 | 21 | 29 | 30)
    }

    const fn stub_for<const VEC: usize>() -> unsafe extern "C" fn() {
        if has_error_code(VEC) {
            isr_err_stub::<VEC>
        } else {
            isr_no_err_stub::<VEC>
        }
    }

    macro_rules! stub_row {
        ($hi:expr) => {
            [
                stub_for::<{ ($hi << 4) | 0x0 }>(),
                stub_for::<{ ($hi << 4) | 0x1 }>(),
                stub_for::<{ ($hi << 4) | 0x2 }>(),
                stub_for::<{ ($hi << 4) | 0x3 }>(),
                stub_for::<{ ($hi << 4) | 0x4 }>(),
                stub_for::<{ ($hi << 4) | 0x5 }>(),
                stub_for::<{ ($hi << 4) | 0x6 }>(),
                stub_for::<{ ($hi << 4) | 0x7 }>(),
                stub_for::<{ ($hi << 4) | 0x8 }>(),
                stub_for::<{ ($hi << 4) | 0x9 }>(),
                stub_for::<{ ($hi << 4) | 0xA }>(),
                stub_for::<{ ($hi << 4) | 0xB }>(),
                stub_for::<{ ($hi << 4) | 0xC }>(),
                stub_for::<{ ($hi << 4) | 0xD }>(),
                stub_for::<{ ($hi << 4) | 0xE }>(),
                stub_for::<{ ($hi << 4) | 0xF }>(),
            ]
        };
    }

    static ALL_STUBS: [[unsafe extern "C" fn(); 16]; 16] = [
        stub_row!(0x0),
        stub_row!(0x1),
        stub_row!(0x2),
        stub_row!(0x3),
        stub_row!(0x4),
        stub_row!(0x5),
        stub_row!(0x6),
        stub_row!(0x7),
        stub_row!(0x8),
        stub_row!(0x9),
        stub_row!(0xA),
        stub_row!(0xB),
        stub_row!(0xC),
        stub_row!(0xD),
        stub_row!(0xE),
        stub_row!(0xF),
    ];

    /// Initializes all 256 IDT gates with exception handlers (IST1 for `#DF`) and IRQ stubs,
    /// then loads `IDTR` on the calling CPU.
    pub fn init_and_load_bsp() {
        {
            let mut idt = GLOBAL_IDT.lock();
            for (hi, row) in ALL_STUBS.iter().enumerate() {
                for (lo, &handler) in row.iter().enumerate() {
                    let vec = (hi << 4) | lo;
                    let ist = if vec == 8 { DOUBLE_FAULT_IST_INDEX } else { 0 };
                    let attr = if vec == 3 {
                        GATE_TRAP
                    } else if vec == usize::from(zeld_ipc::SYSCALL_INT_VECTOR) {
                        GATE_USER_INTERRUPT
                    } else {
                        GATE_INTERRUPT
                    };
                    idt.set_gate(vec as u8, handler as usize as u64, ist, attr);
                }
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
