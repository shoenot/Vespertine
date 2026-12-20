use core::arch::asm;

// BYTE
#[inline(always)]
pub unsafe fn outb(port: u16, value: u8) {
    unsafe {
        asm!("out dx, al",
             in("dx") port,
             in("al") value)
    }
}

#[inline(always)]
pub unsafe fn inb(port: u16) -> u8 {
    let value: u8;
    unsafe {
        asm!("in al, dx",
             in("dx") port,
             out("al") value)
    }
    value
}

// WORD
#[inline(always)]
pub unsafe fn outw(port: u16, value: u16) {
    unsafe {
        asm!("out dx, ax",
             in("dx") port,
             in("ax") value)
    }
}

#[inline(always)]
pub unsafe fn inw(port: u16) -> u16 {
    let value: u16;
    unsafe {
        asm!("in ax, dx",
             in("dx") port,
             out("ax") value)
    }
    value
}

// LONG
#[inline(always)]
pub unsafe fn outl(port: u16, value: u32) {
    unsafe {
        asm!("out dx, eax",
             in("dx") port,
             in("eax") value)
    }
}

#[inline(always)]
pub unsafe fn inl(port: u16) -> u32 {
    let value: u32;
    unsafe {
        asm!("in eax, dx",
             in("dx") port,
             out("eax") value)
    }
    value
}

#[inline(always)]
pub unsafe fn read_cmos(index: u8) -> u8 {
    let idx_nmi = index | 0x80;
    unsafe {
        outb(0x70, idx_nmi);
        inb(0x71)
    }
}

#[inline(always)]
pub unsafe fn write_cmos(index: u8, value: u8) {
    let idx_nmi = (index & 0x3F) | 0x80;
    unsafe {
        outb(0x70, idx_nmi);
        outb(0x71, value);
    }
}

#[inline(always)]
pub unsafe fn ecam_read_32(ptr: *const u32) -> u32 {
    let value: u32;
    unsafe {
        asm!(
            "mov eax, dword ptr [{p}]",
            p = in(reg) ptr,
            out("eax") value,
            options(nostack, preserves_flags),
        )
    }
    value
}

#[inline(always)]
pub unsafe fn ecam_write_32(ptr: *mut u32, value: u32) {
    unsafe {
        asm!(
            "mov dword ptr [{p}], eax",
            p = in(reg) ptr,
            in("eax") value,
            options(nostack, preserves_flags),
        )
    }
}

#[inline(always)]
pub unsafe fn ecam_read_16(ptr: *const u16) -> u16 {
    let value: u16;
    unsafe {
        asm!(
            "mov ax, word ptr [{p}]",
            p = in(reg) ptr,
            out("eax") value,
            options(nostack, preserves_flags),
        )
    }
    value
}

#[inline(always)]
pub unsafe fn ecam_write_16(ptr: *mut u16, value: u16) {
    unsafe {
        asm!(
            "mov word ptr [{p}], ax",
            p = in(reg) ptr,
            in("eax") value,
            options(nostack, preserves_flags),
        )
    }
}

#[inline(always)]
pub unsafe fn ecam_read_8(ptr: *const u8) -> u8 {
    let value: u8;
    unsafe {
        asm!(
            "mov al, byte ptr [{p}]",
            p = in(reg) ptr,
            out("al") value,
            options(nostack, preserves_flags),
        )
    }
    value
}

#[inline(always)]
pub unsafe fn ecam_write_8(ptr: *mut u8, value: u8) {
    unsafe {
        asm!(
            "mov byte ptr [{p}], al",
            p = in(reg) ptr,
            in("al") value,
            options(nostack, preserves_flags),
        )
    }
}
