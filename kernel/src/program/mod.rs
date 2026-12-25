pub mod env;
pub mod tls;
use crate::memory::pool::PoolState;
pub mod parser;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;

use hal::mmu::PageSize;
use parser::*;
use vespertine_abi::AccessRights;

use crate::klogln;
use crate::memory::PAGE_SIZE_4K;
use crate::memory::vmm::{
    CachePolicy,
    MapBehavior,
    USER_IMAGE_BASE,
    USER_INTERPRETER_BASE,
    USER_NULL_GUARD_END,
    USER_SPACE_LIMIT,
    VirtMemManager,
    VmOptions,
    VmPermissions,
    VmaBacking,
    VmaChargeKind,
};
use crate::memory::vmo::{
    AnonymousVmo,
    PagedBackingStore,
    PrivateFileVmo,
};
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::obj::KernelObject;
use crate::object::{
    HandleAuthority,
    KObj,
    stat_of,
};
use crate::sync::RwLock;

#[derive(Debug)]
pub enum LoaderError {
    InvalidBuffer,
    InvalidMagicNumbers,
    NotAWashingMachine,
    Not64BitElf,
    UnsupportedElfType(u16),
    UnsupportedArch(u16),
    UnsupportedABI(u8),
    FileReadError,
    Terminating,
    OutOfMemory,
    MissingInterpreter,
    InvalidInterpreter,
}

impl fmt::Display for LoaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoaderError::InvalidBuffer => write!(f, "InvalidBuffer"),
            LoaderError::InvalidMagicNumbers => write!(f, "Invalid ELF Magic numbers"),
            LoaderError::NotAWashingMachine => write!(f, "Big endian not supported"),
            LoaderError::Not64BitElf => write!(f, "32 bit programs not supported"),
            LoaderError::UnsupportedElfType(t) => write!(f, "Unsupported ELF type: 0x{:X}", t),
            LoaderError::UnsupportedArch(t) => write!(f, "Unsupported architechture: 0x{:X}", t),
            LoaderError::UnsupportedABI(t) => write!(f, "Unsupported ABI: 0x{:X}", t),
            LoaderError::Terminating => write!(f, "Calling thread is terminating"),
            LoaderError::FileReadError => write!(f, "File read or map error"),
            LoaderError::OutOfMemory => write!(f, "Out of memory"),
            LoaderError::MissingInterpreter => write!(f, "Dynamically linked image needs an interpreter"),
            LoaderError::InvalidInterpreter => write!(f, "Interpreter must be a self-contained shared object"),
        }
    }
}

impl From<InvocationError> for LoaderError {
    fn from(value: InvocationError) -> Self {
        match value {
            InvocationError::OutOfMemory => Self::OutOfMemory,
            InvocationError::Terminating => Self::Terminating,
            _ => Self::FileReadError,
        }
    }
}

impl From<LoaderError> for InvocationError {
    fn from(value: LoaderError) -> Self {
        match value {
            LoaderError::OutOfMemory => InvocationError::OutOfMemory,
            LoaderError::Terminating => InvocationError::Terminating,
            LoaderError::FileReadError => InvocationError::Io,
            _ => InvocationError::NotExecutable,
        }
    }
}

pub struct ElfLoadResult {
    pub tls: Option<Arc<tls::StaticTls>>,
    pub entry_point: usize,
    pub phdr_addr: usize,
    pub phnum: usize,
    pub base_addr: usize,
    pub interpreter_entry: Option<usize>,
}

async fn read_elf_header(file_obj: &Arc<dyn KernelObject>, ctx: InvokeContext<'_>) -> Result<(Vec<u8>, Elf64_Ehdr), LoaderError> {
    let stat = stat_of(file_obj.as_ref(), HandleAuthority::local(AccessRights::READ), ctx).await.map_err(|error| {
        if error == InvocationError::Terminating {
            return LoaderError::Terminating;
        }
        klogln!("[ERROR] read_elf_header: Stat failed: {:?}", error);
        LoaderError::FileReadError
    })?;

    let file_size = stat.size as usize;
    let header_len = file_size.min(PAGE_SIZE_4K);
    if header_len == 0 {
        return Err(LoaderError::InvalidBuffer);
    }

    let backing = AnonymousVmo::new(header_len);
    file_obj.copy_file_into_vmo(0, header_len, &backing).await.map_err(|error| {
        klogln!("[ERROR] read_elf_header: Copy failed: {:?}", error);
        LoaderError::FileReadError
    })?;

    let frame = backing.get_page(0).map_err(|_| LoaderError::FileReadError)?;
    let header_bytes = unsafe { core::slice::from_raw_parts(frame.virt() as *const u8, header_len) }.to_vec();

    let header = Elf64_Ehdr::from_bytes(&header_bytes)?;
    Ok((header_bytes, header))
}

async fn map_elf_segments(
    file_obj: &Arc<dyn KernelObject>, header: &Elf64_Ehdr, file_bytes: &[u8], vmm: &RwLock<Option<VirtMemManager>>, load_base: usize,
) -> Result<usize, LoaderError> {
    let page = PAGE_SIZE_4K;
    let ph_iter = header.prog_headers(file_bytes).ok_or(LoaderError::InvalidBuffer)?;
    let mut phdr_addr = 0;

    for ph in ph_iter {
        if ph.p_type == P_Type::PT_PHDR as u32 {
            phdr_addr = load_base.checked_add(ph.p_vaddr as usize).ok_or(LoaderError::InvalidBuffer)?;
        }
        if ph.p_type != P_Type::PT_LOAD as u32 {
            continue;
        }

        let file_size = ph.p_filesz as usize;
        let mem_size = ph.p_memsz as usize;
        if file_size > mem_size {
            return Err(LoaderError::InvalidBuffer);
        }
        if mem_size == 0 {
            continue;
        }

        let vaddr = load_base.checked_add(ph.p_vaddr as usize).ok_or(LoaderError::InvalidBuffer)?;
        let file_offset = ph.p_offset as usize;
        let page_offset = vaddr % page;

        if file_offset % page != page_offset {
            return Err(LoaderError::InvalidBuffer);
        }

        let aligned_vaddr = vaddr - page_offset;
        let aligned_file_offset = file_offset - page_offset;
        let map_size = page_offset
            .checked_add(mem_size)
            .and_then(|size| size.checked_add(page - 1))
            .map(|size| size & !(page - 1))
            .ok_or(LoaderError::InvalidBuffer)?;

        let map_end = aligned_vaddr.checked_add(map_size).ok_or(LoaderError::InvalidBuffer)?;
        if aligned_vaddr < USER_NULL_GUARD_END || map_end > USER_SPACE_LIMIT {
            return Err(LoaderError::InvalidBuffer);
        }

        let backing: Arc<dyn PagedBackingStore> = match file_obj.page_cache() {
            Some(cache) => {
                // without bss, the last page may show the file bytes after the segment, like any file page
                // with bss they must read as zero, so that page gets a private copy
                let file_bytes = match (file_size, mem_size > file_size) {
                    (0, _) => 0,
                    (_, true) => page_offset + file_size,
                    (_, false) => map_size,
                };
                PrivateFileVmo::new_executable(cache, aligned_file_offset, file_bytes, map_size).ok_or(LoaderError::FileReadError)?
            },
            // initrd files have no page cache (dawn): copy as before
            None => {
                let backing = AnonymousVmo::new(map_size);
                if file_size != 0 {
                    let copy_bytes = page_offset + file_size;
                    file_obj.copy_file_into_vmo(aligned_file_offset, copy_bytes, &backing).await.map_err(|error| {
                        klogln!("[ERROR] load_elf: Copy at file offset {:#x} failed: {:?}", aligned_file_offset, error);
                        LoaderError::FileReadError
                    })?;
                }
                backing
            },
        };

        let mut permissions = VmPermissions::USER;
        if ph.p_flags & PF_W != 0 {
            permissions = permissions | VmPermissions::WRITE;
        }
        if ph.p_flags & PF_X != 0 {
            permissions = permissions | VmPermissions::EXECUTE;
        }

        let options = VmOptions {
            permissions,
            max_permissions: permissions,
            cache: CachePolicy::Normal,
            page_size: PageSize::Size4K,
            charge: VmaChargeKind::Private,
        };

        let mut slot = vmm.write();
        let vmm = slot.as_mut().ok_or(LoaderError::InvalidBuffer)?;
        vmm.map_at(aligned_vaddr, map_size, options, VmaBacking::Vmo(backing), 0, MapBehavior::RequireVacant).map_err(|error| {
            klogln!("[ERROR] load_elf: Map at {:#x} failed: {:?}", aligned_vaddr, error,);
            LoaderError::FileReadError
        })?;
    }

    if phdr_addr == 0 {
        let ph_iter = header.prog_headers(file_bytes).ok_or(LoaderError::InvalidBuffer)?;
        for ph in ph_iter {
            if ph.p_type == P_Type::PT_LOAD as u32 && ph.p_offset == 0 {
                phdr_addr = load_base
                    .checked_add(ph.p_vaddr as usize)
                    .and_then(|a| a.checked_add(header.e_phoff as usize))
                    .ok_or(LoaderError::InvalidBuffer)?;
                break;
            }
        }
    }

    Ok(phdr_addr)
}

pub async fn load_elf(
    file_obj: &KObj, interpreter: Option<KObj>, vmm: &RwLock<Option<VirtMemManager>>, pool: &Arc<PoolState>, ctx: InvokeContext<'_>,
) -> Result<ElfLoadResult, LoaderError> {
    let result = load_elf_inner(file_obj, interpreter, vmm, pool, ctx).await;
    if let Err(error) = &result &&
        !matches!(error, LoaderError::Terminating)
    {
        klogln!(Warn, "loader", "{}", error);
    }
    result
}

pub async fn load_elf_inner(
    file_obj: &KObj, interpreter: Option<KObj>, vmm: &RwLock<Option<VirtMemManager>>, pool: &Arc<PoolState>, ctx: InvokeContext<'_>,
) -> Result<ElfLoadResult, LoaderError> {
    let (file_bytes, header) = read_elf_header(&file_obj, ctx).await?;
    let dynamic = header.prog_headers(&file_bytes).ok_or(LoaderError::InvalidBuffer)?.any(|ph| ph.p_type == P_Type::PT_INTERP as u32);

    let exec_base = if header.e_type == 3 { USER_IMAGE_BASE } else { 0 }; // ET_DYN: PIE
    let phdr_addr = map_elf_segments(&file_obj, &header, &file_bytes, vmm, exec_base).await?;
    let mut result = ElfLoadResult {
        tls: if dynamic { None } else { tls::StaticTls::load(file_obj, &header, &file_bytes, pool).await? },
        entry_point: exec_base + header.e_entry as usize,
        phdr_addr,
        phnum: header.e_phnum as usize,
        base_addr: 0,
        interpreter_entry: None,
    };

    let Some(interpreter) = interpreter.filter(|_| dynamic) else {
        return if dynamic { Err(LoaderError::MissingInterpreter) } else { Ok(result) };
    };

    let (interp_bytes, interp_header) = read_elf_header(&interpreter, ctx).await?;
    let nested =
        interp_header.prog_headers(&interp_bytes).ok_or(LoaderError::InvalidBuffer)?.any(|ph| ph.p_type == P_Type::PT_INTERP as u32);
    if interp_header.e_type != 3 || nested {
        return Err(LoaderError::InvalidInterpreter);
    }

    map_elf_segments(&interpreter, &interp_header, &interp_bytes, vmm, USER_INTERPRETER_BASE).await?;
    result.base_addr = USER_INTERPRETER_BASE;
    result.interpreter_entry = Some(USER_INTERPRETER_BASE + interp_header.e_entry as usize);
    Ok(result)
}
