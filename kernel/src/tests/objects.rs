use vespertine_abi::op::{
    MemPoolOp,
    VmFlags,
};
use vespertine_abi::{
    AccessRights,
    FileOp,
    HandleID,
    Invocation,
    DirectoryOp,
};

use crate::klogln;
use crate::object::invoke::InvokeContext;
use crate::object::vfs::kernel_invoke;
pub(super) async fn run() {
    klogln!(Info, "Test/Object", "Handle authority and delegation");
    test_handle_delegation();
    klogln!(Info, "Test/Object", "Native VMO rights and 4 KiB protection");
    test_native_vmo_rights().await;
    klogln!(Info, "Test/Object", "Mempool reservation follows VMO backing");
    test_pool_reservation_lifetime().await;
    klogln!(Info, "Test/Object", "File cursors");
    test_file_cursors().await;
}

async fn test_native_vmo_rights() {
    use alloc::sync::Arc;

    use vespertine_abi::{
        ProcOp,
        VmoOp,
    };

    use crate::memory::vmo::AnonymousVmo;
    use crate::memory::{
        FaultError,
        PAGE_SIZE_4K as PAGE,
    };
    use crate::object::fs::file::FileObj;
    use crate::object::invoke::InvocationError::AccessDenied;
    use crate::object::vfs::{
        kernel_close,
        kernel_register_obj,
    };
    use crate::object::vmo::VmoObject;
    use crate::process::current_process;

    const USER: usize = 1 << 2;
    const RW: VmFlags = VmFlags::WRITE;
    const RX: VmFlags = VmFlags::EXECUTE;
    const NONE: VmFlags = VmFlags::GUARD;
    const SELF: HandleID = HandleID(1);

    let map = |vm_flags| Invocation::Vmo(VmoOp::MapIntoProc { vaddr: 0, len: PAGE, vm_flags });
    let protect = |vaddr, prot| Invocation::Proc(ProcOp::Mprotect { vaddr, len: PAGE, prot });
    let unmap = |vaddr| Invocation::Proc(ProcOp::Unmap { vaddr, len: PAGE });

    // The in-memory file produces a mappable snapshot with attenuated rights.
    let bytes = b"read-only snapshot";
    let file = kernel_register_obj(Arc::new(FileObj::new(bytes)), AccessRights::READ);
    let snapshot = HandleID(kernel_invoke(file, Invocation::File(FileOp::GetVmo), InvokeContext::kernel()).await.unwrap());
    kernel_close(file).unwrap();

    assert_eq!(kernel_invoke(snapshot, map(RW), InvokeContext::kernel()).await, Err(AccessDenied));
    assert_eq!(kernel_invoke(snapshot, map(RX), InvokeContext::kernel()).await, Err(AccessDenied));

    let clone = Invocation::Vmo(VmoOp::Clone { offset: 0, len: PAGE });
    let child = HandleID(kernel_invoke(snapshot, clone, InvokeContext::kernel()).await.unwrap());
    kernel_close(snapshot).unwrap();

    assert_eq!(kernel_invoke(child, map(RW), InvokeContext::kernel()).await, Err(AccessDenied));
    assert_eq!(kernel_invoke(child, map(RX), InvokeContext::kernel()).await, Err(AccessDenied));

    let addr = kernel_invoke(child, map(VmFlags::from(0)), InvokeContext::kernel()).await.unwrap();
    kernel_close(child).unwrap();
    assert_eq!(kernel_invoke(SELF, protect(addr, RW), InvokeContext::kernel()).await, Err(AccessDenied));
    assert_eq!(kernel_invoke(SELF, protect(addr, RX), InvokeContext::kernel()).await, Err(AccessDenied));
    kernel_invoke(SELF, unmap(addr), InvokeContext::kernel()).await.unwrap();

    // A backed no-access mapping keeps the RW ceiling after handle closure.
    let backing = AnonymousVmo::new(PAGE);
    let frame = backing.get_page(0).unwrap();
    let vmo = kernel_register_obj(Arc::new(VmoObject::new(backing)), AccessRights::READ | AccessRights::WRITE | AccessRights::MUTATE);
    let addr = kernel_invoke(vmo, map(NONE), InvokeContext::kernel()).await.unwrap();
    kernel_close(vmo).unwrap();

    let proc = current_process().unwrap();
    let fault = || {
        let slot = proc.vmm.read();
        slot.as_ref().expect("test process has no address space").handle_page_fault(addr, USER)
    };
    assert_eq!(fault(), Err(FaultError::GuardPage));

    kernel_invoke(SELF, protect(addr, RW), InvokeContext::kernel()).await.unwrap();
    assert_eq!(fault(), Ok(()));
    assert_eq!(Arc::strong_count(&frame), 3);
    unsafe { (frame.virt() as *mut u8).write(0x5a) };

    kernel_invoke(SELF, protect(addr, NONE), InvokeContext::kernel()).await.unwrap();
    assert_eq!(Arc::strong_count(&frame), 2);
    assert_eq!(fault(), Err(FaultError::GuardPage));

    kernel_invoke(SELF, protect(addr, RW), InvokeContext::kernel()).await.unwrap();
    assert_eq!(fault(), Ok(()));
    assert_eq!(unsafe { (frame.virt() as *const u8).read() }, 0x5a);

    kernel_invoke(SELF, unmap(addr), InvokeContext::kernel()).await.unwrap();
    assert_eq!(Arc::strong_count(&frame), 1);
}

async fn test_pool_reservation_lifetime() {
    use alloc::sync::Arc;

    use vespertine_abi::{
        ProcOp,
        VmoOp,
    };

    use crate::memory::PAGE_SIZE_4K as PAGE;
    use crate::object::invoke::InvocationError;
    use crate::object::mempool::MemPool;
    use crate::object::vfs::{
        kernel_close,
        kernel_register_obj,
    };
    use crate::process::current_process;

    let parent = kernel_register_obj(Arc::new(MemPool::new(Some(PAGE), None)), AccessRights::WRITE | AccessRights::CREATE);
    let new_subpool = || Invocation::MemPool(MemPoolOp::CreateSubPool { limit: PAGE });
    let left = HandleID(kernel_invoke(parent, new_subpool(), InvokeContext::kernel()).await.unwrap());
    let right = HandleID(kernel_invoke(parent, new_subpool(), InvokeContext::kernel()).await.unwrap());

    let allocate = || Invocation::MemPool(MemPoolOp::AllocateVmo { size: 1 });
    let vmo = HandleID(kernel_invoke(left, allocate(), InvokeContext::kernel()).await.unwrap());

    let map = Invocation::Vmo(VmoOp::MapIntoProc {
        vaddr: 0,
        len: 1,
        vm_flags: VmFlags::WRITE, // USER | WRITE
    });
    let addr = kernel_invoke(vmo, map, InvokeContext::kernel()).await.unwrap();

    // Install a writable PTE so unmap also goes through frame retirement.
    {
        let slot = current_process().unwrap().vmm.read();
        slot.as_ref().expect("test process has no address space").handle_page_fault(addr, 0b110).unwrap();
    }

    kernel_close(vmo).unwrap();
    assert_eq!(
        kernel_invoke(right, allocate(), InvokeContext::kernel()).await,
        Err(InvocationError::PoolExhausted),
        "the live mapping still owns the parent's page reservation",
    );

    let unmap = Invocation::Proc(ProcOp::Unmap { vaddr: addr, len: PAGE });
    kernel_invoke(HandleID(1), unmap, InvokeContext::kernel()).await.unwrap();

    let recycled = HandleID(kernel_invoke(right, allocate(), InvokeContext::kernel()).await.unwrap());
    kernel_close(recycled).unwrap();

    // Check that the original leaf pool got its quota back too.
    let recycled = HandleID(kernel_invoke(left, allocate(), InvokeContext::kernel()).await.unwrap());
    kernel_close(recycled).unwrap();

    for handle in [left, right, parent] {
        kernel_close(handle).unwrap();
    }
}

fn test_handle_delegation() {
    use vespertine_abi::{
        AccessRights as R,
        Delegation,
    };

    use crate::object::handle::HandleTable;
    use crate::object::invoke::InvocationError;
    use crate::object::{
        HandleAuthority,
        HandleEntry,
    };
    use crate::process::current_process;

    let process = current_process().expect("test process");
    let mut table = HandleTable::new();

    let original =
        HandleEntry::new(process.clone(), HandleAuthority::new(R::TRAVERSE | R::LIST, R::READ | R::WRITE, Delegation::Inheritable));

    let explicit = original.derive(HandleAuthority::new(R::TRAVERSE, R::READ, Delegation::Explicit)).unwrap();

    let local = explicit.derive(HandleAuthority::new(R::TRAVERSE, R::READ, Delegation::Local)).unwrap();

    // Narrowing delegation must preserve the other restrictions.
    assert_eq!(local.authority.rights, R::TRAVERSE);
    assert_eq!(local.authority.descendant_rights, R::READ);

    // Neither delegation nor access rights can be recovered.
    for requested in [
        HandleAuthority::new(R::TRAVERSE, R::READ, Delegation::Explicit),
        HandleAuthority::new(R::TRAVERSE, R::READ, Delegation::Inheritable),
        HandleAuthority::new(R::TRAVERSE | R::LIST, R::READ, Delegation::Local),
        HandleAuthority::new(R::TRAVERSE, R::READ | R::WRITE, Delegation::Local),
    ] {
        assert_eq!(local.derive(requested).unwrap_err(), InvocationError::AccessDenied,);
    }

    // Ordinary duplication must preserve local delegation.
    let source = table.insert_entry(local);
    let duplicate = table.duplicate_with_descendants(source, R::TRAVERSE, R::READ).unwrap();

    let copied = table.get(&duplicate).unwrap();

    assert_eq!(copied.authority.delegation, Delegation::Local);
    assert_eq!(copied.authority.rights, R::TRAVERSE);
    assert_eq!(copied.authority.descendant_rights, R::READ);
}

async fn test_file_cursors() {
    use alloc::sync::Arc;

    use crate::object::fs::directory::Directory;
    use crate::object::vfs::{
        kernel_close,
        kernel_register_obj,
    };

    let root = Directory::new();
    root.add_file("file", b"contents").unwrap();
    let root = kernel_register_obj(Arc::new(root), AccessRights::TRAVERSE);

    for _ in 0..2 {
        let lookup = Invocation::Directory(DirectoryOp::Lookup { name: "file".as_ptr() as usize, name_len: 4 });
        let file = HandleID(kernel_invoke(root, lookup, InvokeContext::kernel()).await.unwrap());

        let mut buffer = [0u8; 8];
        let read = Invocation::Read { offset: usize::MAX, buffer_ptr: buffer.as_mut_ptr() as usize, len: buffer.len() };
        assert_eq!(kernel_invoke(file, read, InvokeContext::kernel()).await, Ok(8));
        assert_eq!(&buffer, b"contents");
        kernel_close(file).unwrap();
    }
    kernel_close(root).unwrap();
}
