#![no_std]

#[cfg(target_arch = "x86_64")]
mod x86_64;

#[cfg(target_arch = "x86_64")]
pub mod cpu {
    pub use crate::x86_64::cpu::cpuid::cpu_brand_bytes;
    pub use crate::x86_64::cpu::{
        BootAllocFn,
        CpuLocalPtr,
        KernelCorePtr,
        activate_core,
        current_hardware_id,
        current_kernel_core,
        current_logical_id,
        halt,
        halt_loop,
        idle,
        init_ap_state,
        init_bootstrap_cpu_local,
        init_bsp_state,
        init_cpu_local_with_hardware_id,
        kernel_core_from_cpu_local,
        set_kernel_stack,
        set_user_thread_pointer,
    };
}

#[cfg(target_arch = "x86_64")]
pub mod entropy {
    pub use crate::x86_64::cpu::cycles;
    pub use crate::x86_64::cpu::entropy::{
        rdrand,
        rdseed,
    };
}

#[cfg(target_arch = "x86_64")]
pub mod smp {
    pub use crate::x86_64::smp::{
        ApplicationCoreEntry,
        KernelCoreAllocator,
        KernelCoreRegistrar,
        start_application_cores,
    };
}

#[cfg(target_arch = "x86_64")]
pub mod ipi {
    pub use crate::x86_64::apic::lapic::{
        send_reschedule_ipi,
        send_tlb_shootdown_ipi,
    };
}

#[cfg(target_arch = "x86_64")]
pub mod context {
    pub use crate::x86_64::task::context::{
        ContextError,
        SyscallFrame,
        allocate_bootstrap_extended_context,
        deallocate_extended_context,
        init_bootstrap_thread_stack,
        init_thread_stack,
        reset_extended_context,
        switch_from_bootstrap,
        switch_threads,
        user_thread_entry_stack_pointer,
    };
}

#[cfg(target_arch = "x86_64")]
pub mod boot {
    pub use crate::x86_64::boot::{
        BootFramebuffer,
        BootMemoryKind,
        BootMemoryRegion,
        capture,
        check,
        direct_map_offset,
        for_each_memory_region,
        framebuffer,
        initrd,
        volume_boot_record,
    };
}

#[cfg(target_arch = "x86_64")]
pub mod platform {
    pub use crate::x86_64::platform::{
        PlatformInit,
        ecam_regions,
        init,
        init_early,
    };
}

#[cfg(target_arch = "x86_64")]
pub mod timer {
    pub use crate::x86_64::timer::{
        arm_relative_ns,
        arm_relative_ticks,
        counter_frequency,
        init,
        init_local,
        ns_to_ticks,
        read_counter,
        read_rtc,
        stop,
    };
}

#[cfg(target_arch = "x86_64")]
pub mod interrupts {
    pub use crate::x86_64::apic::ioapic::{
        init_ioapic as init_platform_interrupts,
        route_isa_irq,
    };
    pub use crate::x86_64::apic::lapic::{
        compose_msi_message,
        hardware_id_for_core,
    };
    pub use crate::x86_64::interrupts::{
        RESCHEDULE_IPI_VECTOR,
        TIMER_VECTOR,
        TLB_SHOOTDOWN_IPI_VECTOR,
        TrapFrame,
        disable_interrupts,
        enable_interrupts,
        init,
        interrupts_enabled,
        load_local,
        page_fault_address,
    };
}

#[cfg(target_arch = "x86_64")]
pub mod mmu {
    pub use crate::x86_64::mmu::*;
}

#[cfg(target_arch = "x86_64")]
pub mod io {
    pub use crate::x86_64::io::*;
}

#[cfg(target_arch = "x86_64")]
pub mod usercopy {
    pub use crate::x86_64::usercopy::*;
}
