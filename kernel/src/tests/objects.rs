use vespertine_abi::op::MemPoolOp;
use vespertine_abi::{
    AccessRights,
    FileOp,
    HandleID,
    Invocation,
    ProcSignalSet,
    SpawnRequest,
    ImageRequest,
};

use crate::klogln;
use crate::object::invoke::InvokeContext;
use crate::object::vfs::kernel_invoke;
use crate::tests::support::disk_open;

/// any ext2 file a page or more long
const TEST_FILE: &str = "/System/Core/dawn";

pub(super) async fn run(disk: HandleID) {
    klogln!(Info, "Test/Object", "Handle authority and delegation");
    test_handle_delegation();
    klogln!(Info, "Test/Object", "Native VMO rights and 4 KiB protection");
    test_native_vmo_rights(disk).await;
    klogln!(Info, "Test/Object", "Mempool reservation follows VMO backing");
    test_pool_reservation_lifetime().await;
    klogln!(Info, "Test/Object", "Failed spawn releases the child");
    test_failed_spawn_releases_child().await;
}

async fn test_native_vmo_rights(disk: HandleID) {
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
    use crate::object::invoke::InvocationError::{
        AccessDenied,
        UnsupportedOperation,
    };
    use crate::object::vfs::{
        kernel_close,
        kernel_register_obj,
    };
    use crate::object::vmo::VmoObject;
    use crate::process::current_process;

    const USER: usize = 1 << 2;
    const RW: usize = USER | (1 << 0);
    const RX: usize = USER | (1 << 1);
    const NONE: usize = USER | (1 << 7);
    const SELF: HandleID = HandleID(1);

    let map = |vm_flags| Invocation::Vmo(VmoOp::MapIntoProc { vaddr: 0, len: PAGE, vm_flags });
    let protect = |vaddr, prot| Invocation::Proc(ProcOp::Mprotect { vaddr, len: PAGE, prot });
    let unmap = |vaddr| Invocation::Proc(ProcOp::Unmap { vaddr, len: PAGE });

    // Ext2 gives us a readable cache handle with mapping disabled.
    let file = disk_open(disk, TEST_FILE, AccessRights::READ).await.unwrap();
    let raw = HandleID(kernel_invoke(file, Invocation::File(FileOp::GetVmo), InvokeContext::kernel()).await.unwrap());
    assert_eq!(kernel_invoke(raw, map(USER), InvokeContext::kernel()).await, Err(AccessDenied));

    for offset in [0, PAGE] {
        let private_copy = || Invocation::File(FileOp::GetPrivateVmo { offset, len: PAGE });
        let get_page = || Invocation::Vmo(VmoOp::GetPage { offset: 0 });

        let first = HandleID(kernel_invoke(file, private_copy(), InvokeContext::kernel()).await.unwrap());
        let second = HandleID(kernel_invoke(file, private_copy(), InvokeContext::kernel()).await.unwrap());

        let addr = kernel_invoke(first, map(RW), InvokeContext::kernel()).await.unwrap();
        assert_eq!(kernel_invoke(first, map(RX), InvokeContext::kernel()).await, Err(AccessDenied));

        let first_phys = kernel_invoke(first, get_page(), InvokeContext::kernel()).await.unwrap();
        let second_phys = kernel_invoke(second, get_page(), InvokeContext::kernel()).await.unwrap();
        assert_ne!(first_phys, second_phys);

        let direct_map = *crate::memory::DIRECT_MAP_OFFSET;
        let first_ptr = (first_phys + direct_map) as *mut u8;
        let second_ptr = (second_phys + direct_map) as *const u8;
        let original = unsafe { second_ptr.read() };

        assert_eq!(unsafe { first_ptr.read() }, original);
        unsafe { first_ptr.write(original ^ 0xff) };
        assert_eq!(unsafe { second_ptr.read() }, original);

        let fresh = HandleID(kernel_invoke(file, private_copy(), InvokeContext::kernel()).await.unwrap());
        let fresh_phys = kernel_invoke(fresh, get_page(), InvokeContext::kernel()).await.unwrap();
        assert_eq!(unsafe { ((fresh_phys + direct_map) as *const u8).read() }, original);

        kernel_invoke(SELF, unmap(addr), InvokeContext::kernel()).await.unwrap();
        for handle in [first, second, fresh] {
            kernel_close(handle).unwrap();
        }
    }

    kernel_close(raw).unwrap();
    kernel_close(file).unwrap();

    // The in-memory file produces a mappable snapshot with attenuated rights.
    let bytes = b"read-only snapshot";
    let file = kernel_register_obj(Arc::new(FileObj::new(bytes.as_ptr(), bytes.len())), AccessRights::READ);
    let snapshot = HandleID(kernel_invoke(file, Invocation::File(FileOp::GetVmo), InvokeContext::kernel()).await.unwrap());
    kernel_close(file).unwrap();

    assert_eq!(kernel_invoke(snapshot, map(RW), InvokeContext::kernel()).await, Err(AccessDenied));
    assert_eq!(kernel_invoke(snapshot, map(RX), InvokeContext::kernel()).await, Err(AccessDenied));

    let resize = Invocation::Vmo(VmoOp::Resize { new_size: 0 });
    assert_eq!(kernel_invoke(snapshot, resize, InvokeContext::kernel()).await, Err(UnsupportedOperation));

    let clone = Invocation::Vmo(VmoOp::Clone { offset: 0, len: PAGE });
    let child = HandleID(kernel_invoke(snapshot, clone, InvokeContext::kernel()).await.unwrap());
    kernel_close(snapshot).unwrap();

    assert_eq!(kernel_invoke(child, map(RW), InvokeContext::kernel()).await, Err(AccessDenied));
    assert_eq!(kernel_invoke(child, map(RX), InvokeContext::kernel()).await, Err(AccessDenied));

    let addr = kernel_invoke(child, map(USER), InvokeContext::kernel()).await.unwrap();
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
    assert_eq!(fault(), Err(FaultError::AccessDenied));

    kernel_invoke(SELF, protect(addr, RW), InvokeContext::kernel()).await.unwrap();
    assert_eq!(fault(), Ok(()));
    assert_eq!(Arc::strong_count(&frame), 3);
    unsafe { (frame.virt() as *mut u8).write(0x5a) };

    kernel_invoke(SELF, protect(addr, NONE), InvokeContext::kernel()).await.unwrap();
    assert_eq!(Arc::strong_count(&frame), 2);
    assert_eq!(fault(), Err(FaultError::AccessDenied));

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
        vm_flags: 0b101, // USER | WRITE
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

async fn test_failed_spawn_releases_child() {
    use alloc::sync::Arc;

    use vespertine_abi::{
        CapabilityGrant, Delegation, GrantMode, GrantRequest, TransferFlags,
        CapabilityID,
        ProcManOp,
        SpawnCredentials,
    };

    use crate::memory::PAGE_SIZE_4K as PAGE;
    use crate::object::fs::directory::Directory;
    use crate::object::fs::file::FileObj;
    use crate::object::invoke::InvocationError;
    use crate::object::mempool::MemPool;
    use crate::object::vfs::{
        kernel_close,
        kernel_register_obj,
    };
    use crate::process::procman::ProcessManager;

    let pm = kernel_register_obj(Arc::new(ProcessManager {}), AccessRights::CREATE);
    // any valid ELF will do: the spawn fails later, while building the stack
    let image = hal::boot::initrd().expect("the boot module holds Dawn");
    let exec = kernel_register_obj(Arc::new(FileObj::new(image.as_ptr(), image.len())), AccessRights::READ | AccessRights::EXECUTE);

    // the child's table holds the marker as a capability, so its count shows whether the table was freed
    let marker = Arc::new(Directory::new());
    let marker_handle = kernel_register_obj(marker.clone(), AccessRights::TRAVERSE);
    let baseline = Arc::strong_count(&marker);
    let grants = [GrantRequest::new(
        CapabilityGrant::direct(marker_handle, AccessRights::TRAVERSE, CapabilityID(1)),
        GrantMode::Explicit,
        Delegation::Inheritable,
    )];

    // grants and arguments fit the spawn limit together, but not beside the init package on the stack
    let len = PAGE - core::mem::size_of_val(&grants);
    let mut args = alloc::vec![b'x'; len];
    args[len - 1] = 0;
    let name = "failed-spawn-rollback";

    let pool = kernel_register_obj(Arc::new(MemPool::new(None, None)), AccessRights::WRITE);

    let request = SpawnRequest {
        // the kernel's bootstrap view and its cwd, as Dawn gets them
        root_handle: HandleID(0),
        root_rights: AccessRights::TRAVERSE | AccessRights::LIST,
        root_descendant_rights: AccessRights::new(),
        cwd_rights: AccessRights::TRAVERSE | AccessRights::LIST,
        cwd_descendant_rights: AccessRights::new(),
        start_suspended: true,
        credentials: SpawnCredentials::Inherit,
        pool,
        task_group: HandleID::NONE,
        image: ImageRequest {
            name_ptr: name.as_ptr() as usize,
            name_len: name.len(),
            exec_handle: exec,
            interpreter: HandleID::NONE,
            cwd_handle: HandleID(5),
            source: HandleID(usize::MAX),
            sink: HandleID(usize::MAX),
            report: HandleID(usize::MAX),
            capabilities_ptr: grants.as_ptr() as usize,
            capabilities_len: grants.len(),
            invocation_name_ptr: name.as_ptr() as usize,
            invocation_name_len: name.len(),
            args_buffer_ptr: args.as_ptr() as usize,
            args_buffer_len: args.len(),
            env_buffer_ptr: 0,
            env_buffer_len: 0,
            startup_ptr: 0,
            startup_len: 0,
            caught: ProcSignalSet::EMPTY,
            exec_path_ptr: 0,
            exec_path_len: 0,
            transfer_flags: TransferFlags::new(),
        },
    };
    let op = ProcManOp::spawn(&request);

    assert_eq!(
        kernel_invoke(pm, Invocation::ProcessManager(op), InvokeContext::kernel()).await,
        Err(InvocationError::OutOfMemory),
        "spawn must fail during initial stack setup",
    );
    assert_eq!(Arc::strong_count(&marker), baseline, "failed spawn retained its child handle table",);

    for handle in [marker_handle, exec, pool, pm] {
        kernel_close(handle).unwrap();
    }
}


fn test_handle_delegation() {
    use vespertine_abi::{AccessRights as R, Delegation};

    use crate::object::handle::HandleTable;
    use crate::object::invoke::InvocationError;
    use crate::object::{HandleAuthority, HandleEntry};
    use crate::process::current_process;

    let process = current_process().expect("test process");
    let mut table = HandleTable::new();

    let original = HandleEntry::new(
        process.clone(),
        HandleAuthority::new(
            R::TRAVERSE | R::LIST,
            R::READ | R::WRITE,
            Delegation::Inheritable,
        ),
    );

    let explicit = original.derive(HandleAuthority::new(
        R::TRAVERSE,
        R::READ,
        Delegation::Explicit,
    )).unwrap();

    let local = explicit.derive(HandleAuthority::new(
        R::TRAVERSE,
        R::READ,
        Delegation::Local,
    )).unwrap();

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
        assert_eq!(
            local.derive(requested).unwrap_err(),
            InvocationError::AccessDenied,
        );
    }

    // Ordinary duplication must preserve local delegation.
    let source = table.insert_entry(local);
    let duplicate = table.duplicate_with_descendants(
        source,
        R::TRAVERSE,
        R::READ,
    ).unwrap();

    let copied = table.get(&duplicate).unwrap();

    assert_eq!(copied.authority.delegation, Delegation::Local);
    assert_eq!(copied.authority.rights, R::TRAVERSE);
    assert_eq!(copied.authority.descendant_rights, R::READ);
}
