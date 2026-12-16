use alloc::vec::Vec;
use core::ptr::{
    copy_nonoverlapping,
    null,
};

use vespertine_abi::{
    AT_VESPERTINE_INITPKG,
    CapabilityGrant,
    ProcessInitPackage,
};
use vespertine_common::slab::PAGE_SIZE_4K;

use crate::memory::vmo::AnonymousVmo;
use crate::object::invoke::InvocationError;

const AUX_ENTRY_COUNT: usize = 9;
const AT_IGNORE: usize = 1;
const AT_EXECFN: usize = 31;

const USABLE_STACK: usize = 8 * 1024 * 1024; // 8mb stack

pub struct ProcessEnvironment;

#[repr(C)]
struct AuxEntry {
    a_type: usize,
    a_val: usize,
}

struct Layout {
    pkg: usize,
    capabilities: usize,
    strings: usize,
    startup: usize,
    size: usize,
}

const fn align16(offset: usize) -> usize { (offset + 15) & !15 }

impl Layout {
    // from the bottom: argc, argv pointers, NULL, envp pointers, NULL, auxv, then the init
    // package, the grants, the strings and the startup blob. The stack pointer starts at offset 0.
    fn new(capabilities_size: usize, strings_size: usize, startup_size: usize, argc: usize, envc: usize) -> Self {
        let sysv_size = (1 + (argc + 1) + (envc + 1)) * size_of::<usize>() + AUX_ENTRY_COUNT * size_of::<AuxEntry>();
        let pkg = align16(sysv_size);
        let capabilities = align16(pkg + size_of::<ProcessInitPackage>());
        let strings = align16(capabilities + capabilities_size);
        let startup = align16(strings + strings_size);
        Self { pkg, capabilities, strings, startup, size: align16(startup + startup_size) }
    }
}

fn count_strings(buffer: &[u8]) -> usize { buffer.iter().filter(|&&byte| byte == 0).count() }

fn put(payload: &mut [u8], at: usize, bytes: &[u8]) { payload[at..at + bytes.len()].copy_from_slice(bytes); }

fn put_word(payload: &mut [u8], at: usize, word: usize) { put(payload, at, &word.to_ne_bytes()); }

fn bytes_of<T>(values: &[T]) -> &[u8] {
    unsafe { core::slice::from_raw_parts(values.as_ptr().cast::<u8>(), core::mem::size_of_val(values)) }
}

impl ProcessEnvironment {
    pub fn stack_size(
        capabilities: &[CapabilityGrant],
        args_buffer: &[u8],
        argc: usize,
        env_buffer: &[u8],
        exec_path: &[u8],
        startup: &[u8],
    ) -> usize {
        let layout = Layout::new(
            core::mem::size_of_val(capabilities),
            args_buffer.len() + env_buffer.len() + exec_path.len(),
            startup.len(),
            argc,
            count_strings(env_buffer),
        );
        layout.size.next_multiple_of(PAGE_SIZE_4K) + USABLE_STACK
    }

    pub fn inject(
        stack_vmo: &AnonymousVmo,
        stack_vaddr: usize,
        stack_size: usize,
        capabilities: &[CapabilityGrant],
        args_buffer: &[u8],
        argc: usize,
        env_buffer: &[u8],
        exec_path: &[u8],
        startup: &[u8],
        mut initpkg: ProcessInitPackage,
        entry_point: usize,
        phdr_addr: usize,
        phnum: usize,
        base_addr: usize,
    ) -> Result<(usize, usize), InvocationError> {
        let envc = count_strings(env_buffer);
        let layout = Layout::new(
            core::mem::size_of_val(capabilities),
            args_buffer.len() + env_buffer.len() + exec_path.len(),
            startup.len(),
            argc,
            envc,
        );
        if layout.size > stack_size {
            return Err(InvocationError::OutOfMemory);
        }

        // stack_size is a whole number of pages and layout.size a multiple of 16,
        // so the payload starts 16-byte aligned, as the SysV ABI wants
        let base = stack_size - layout.size;
        let base_vaddr = stack_vaddr + base;

        let mut payload = Vec::new();
        payload.try_reserve_exact(layout.size).map_err(|_| InvocationError::OutOfMemory)?;
        payload.resize(layout.size, 0);

        put(&mut payload, layout.strings, args_buffer);
        put(&mut payload, layout.strings + args_buffer.len(), env_buffer);
        let exec_path_at = layout.strings + args_buffer.len() + env_buffer.len();
        put(&mut payload, exec_path_at, exec_path);
        put(&mut payload, layout.capabilities, bytes_of(capabilities));
        put(&mut payload, layout.startup, startup);        let mut at = 0;
        let mut word = |payload: &mut [u8], value: usize| {
            put_word(payload, at, value);
            at += size_of::<usize>();
        };
        word(&mut payload, argc);
        // the two pointer arrays refer to adjacent string blocks
        let mut string_vaddr = base_vaddr + layout.strings;
        for buffer in [args_buffer, env_buffer] {
            for entry in buffer.split_inclusive(|&byte| byte == 0) {
                word(&mut payload, string_vaddr);
                string_vaddr += entry.len();
            }
            word(&mut payload, 0);
        }

        let pkg_vaddr = base_vaddr + layout.pkg;
        let execfn = if exec_path.is_empty() { (AT_IGNORE, 0) } else { (AT_EXECFN, base_vaddr + exec_path_at) };
        let auxv = [
            (3, phdr_addr),    // AT_PHDR
            (4, 56),           // AT_PHENT
            (5, phnum),        // AT_PHNUM
            (6, PAGE_SIZE_4K), // AT_PAGESZ
            (7, base_addr),    // AT_BASE
            (9, entry_point),  // AT_ENTRY
            execfn,
            (AT_VESPERTINE_INITPKG, pkg_vaddr),
            (0, 0), // AT_NULL
        ];
        for (a_type, a_val) in auxv {
            word(&mut payload, a_type);
            word(&mut payload, a_val);
        }

        initpkg.capabilities_ptr = (base_vaddr + layout.capabilities) as *const CapabilityGrant;
        initpkg.argc = argc;
        initpkg.exec_path = if exec_path.is_empty() { core::ptr::null() } else { (base_vaddr + exec_path_at) as *const u8 };
        initpkg.argv = (base_vaddr + size_of::<usize>()) as *const *const u8;
        initpkg.envp = (base_vaddr + size_of::<usize>() * (argc + 2)) as *const *const u8;
        initpkg.startup_ptr = if startup.is_empty() { null() } else { (base_vaddr + layout.startup) as *const u8 };
        initpkg.startup_len = startup.len();
        put(&mut payload, layout.pkg, bytes_of(core::slice::from_ref(&initpkg)));

        let mut done = 0;
        while done < payload.len() {
            let offset = base + done;
            let in_page = offset % PAGE_SIZE_4K;
            let frame = stack_vmo.get_page(offset - in_page).map_err(|_| InvocationError::OutOfMemory)?;
            let len = (PAGE_SIZE_4K - in_page).min(payload.len() - done);
            unsafe { copy_nonoverlapping(payload.as_ptr().add(done), (frame.virt() + in_page) as *mut u8, len) };
            done += len;
        }

        Ok((pkg_vaddr, base_vaddr))
    }
}
