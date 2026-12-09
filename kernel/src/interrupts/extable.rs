use hal::interrupts::TrapFrame;

unsafe extern "C" {
    static __extable_start: u8;
    static __extable_end: u8;
}

fn find_fixup(fault_rip: u64) -> Option<usize> {
    let start_ptr = unsafe { &__extable_start as *const u8 as usize };
    let end_ptr = unsafe { &__extable_end as *const u8 as usize };

    let mut ptr = start_ptr;
    while ptr < end_ptr {
        let fault_addr = unsafe { *(ptr as *const usize) };
        let fixup_addr = unsafe { *((ptr + 8) as *const usize) };
        if fault_rip == fault_addr as u64 {
            return Some(fixup_addr);
        }
        ptr += 16;
    }
    None
}

pub fn fixup_exception(frame: &mut TrapFrame) -> bool {
    let Some(fixup) = find_fixup(frame.instruction_pointer) else { return false };
    frame.instruction_pointer = fixup as u64;
    true
}

pub fn is_usercopy_fault(frame: &TrapFrame) -> bool { find_fixup(frame.instruction_pointer).is_some() }
