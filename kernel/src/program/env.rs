use core::ptr::{
    self, copy_nonoverlapping,
};

use vespertine_abi::{
    AT_VESPERTINE_INITPKG,
    CapabilityGrant,
    ProcessInitPackage,
};
use vespertine_common::slab::PAGE_SIZE_4K;

use crate::object::invoke::InvocationError;
use crate::memory::vmo::{
    AnonymousVmo
};

const AUX_ENTRY_COUNT: usize = 8;

pub struct ProcessEnvironment;

#[repr(C)]
struct AuxEntry {
    a_type: usize,
    a_val: usize,
}

impl ProcessEnvironment {
    pub fn inject(
        stack_vmo: &AnonymousVmo,
        stack_vaddr: usize,
        stack_size: usize,
        capabilities: &[CapabilityGrant],
        args_buffer: &[u8],
        argc: usize,
        env_buffer: &[u8],
        mut initpkg: ProcessInitPackage,
        entry_point: usize,
        phdr_addr: usize,
        phnum: usize,
        base_addr: usize,
    ) -> Result<(usize, usize), InvocationError> {
        let envc = env_buffer.iter().filter(|&&byte| byte == 0).count();
        let strings_size = args_buffer.len() + env_buffer.len();
        let initpkg_size = size_of::<ProcessInitPackage>();
        let capabilities_size = core::mem::size_of_val(capabilities);

        // argc, argv pointers, NULL, envp pointers, NULL, auxv
        let sysv_words = 1 + (argc + 1) + (envc + 1);
        let sysv_size = sysv_words * size_of::<usize>()
            + AUX_ENTRY_COUNT * size_of::<AuxEntry>();

        // reserve padding for the three aligned sections after the stack header
        let payload_size =
            sysv_size + 16 + initpkg_size + 16 + capabilities_size + 16 + strings_size;
        if payload_size > PAGE_SIZE_4K {
            return Err(InvocationError::OutOfMemory);
        }

        let sysv_offset = (PAGE_SIZE_4K - payload_size) & !0xF;
        let pkg_offset = (sysv_offset + sysv_size + 15) & !0xF;
        let capabilities_offset = (pkg_offset + initpkg_size + 15) & !0xF;
        let strings_offset = (capabilities_offset + capabilities_size + 15) & !0xF;

        let top_page_offset = stack_size - PAGE_SIZE_4K;
        let frame = stack_vmo
            .get_page(top_page_offset)
            .map_err(|_| InvocationError::OutOfMemory)?;
        let direct_map_addr = frame.virt();

        let strings_ptr = (direct_map_addr + strings_offset) as *mut u8;
        let capabilities_ptr =
            (direct_map_addr + capabilities_offset) as *mut CapabilityGrant;
        let pkg_ptr = (direct_map_addr + pkg_offset) as *mut ProcessInitPackage;
        let mut sysv_ptr = (direct_map_addr + sysv_offset) as *mut usize;

        let page_vaddr = stack_vaddr + top_page_offset;
        let sysv_vaddr = page_vaddr + sysv_offset;
        let pkg_vaddr = page_vaddr + pkg_offset;
        let capabilities_vaddr = page_vaddr + capabilities_offset;
        let strings_vaddr = page_vaddr + strings_offset;

        unsafe {
            copy_nonoverlapping(args_buffer.as_ptr(), strings_ptr, args_buffer.len());
            copy_nonoverlapping(
                env_buffer.as_ptr(),
                strings_ptr.add(args_buffer.len()),
                env_buffer.len(),
            );
            copy_nonoverlapping(capabilities.as_ptr(), capabilities_ptr, capabilities.len());

            ptr::write(sysv_ptr, argc);
            sysv_ptr = sysv_ptr.add(1);

            // the two pointer arrays refer to adjacent string blocks
            let mut string_vaddr = strings_vaddr;
            for buffer in [args_buffer, env_buffer] {
                for entry in buffer.split_inclusive(|&byte| byte == 0) {
                    ptr::write(sysv_ptr, string_vaddr);
                    sysv_ptr = sysv_ptr.add(1);
                    string_vaddr += entry.len();
                }

                ptr::write(sysv_ptr, 0);
                sysv_ptr = sysv_ptr.add(1);
            }

            let aux_ptr = sysv_ptr as *mut AuxEntry;
            ptr::write(aux_ptr.add(0), AuxEntry { a_type: 3, a_val: phdr_addr }); // AT_PHDR
            ptr::write(aux_ptr.add(1), AuxEntry { a_type: 4, a_val: 56 }); // AT_PHENT
            ptr::write(aux_ptr.add(2), AuxEntry { a_type: 5, a_val: phnum }); // AT_PHNUM
            ptr::write(aux_ptr.add(3), AuxEntry { a_type: 6, a_val: PAGE_SIZE_4K }); // AT_PAGESZ
            ptr::write(aux_ptr.add(4), AuxEntry { a_type: 7, a_val: base_addr }); // AT_BASE
            ptr::write(aux_ptr.add(5), AuxEntry { a_type: 9, a_val: entry_point }); // AT_ENTRY
            ptr::write(
                aux_ptr.add(6),
                AuxEntry { a_type: AT_VESPERTINE_INITPKG, a_val: pkg_vaddr },
            );
            ptr::write(aux_ptr.add(7), AuxEntry { a_type: 0, a_val: 0 }); // AT_NULL

            initpkg.capabilities_ptr = capabilities_vaddr as *const CapabilityGrant;
            initpkg.argc = argc;
            initpkg.argv = (sysv_vaddr + size_of::<usize>()) as *const *const u8;
            ptr::write(pkg_ptr, initpkg);
        }

        Ok((pkg_vaddr, sysv_vaddr))
    }
}
