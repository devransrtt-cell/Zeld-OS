//! x86_64 architecture support: CPU control registers, GDT+TSS, IDT, APIC, per-CPU, and SMP.

pub mod apic;
pub mod cpu;
pub mod gdt;
pub mod idt;
pub mod io;
pub mod percpu;
pub mod power;
pub mod smp;
