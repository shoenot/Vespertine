use crate::access_rights::AccessRights;
use crate::op::*;

#[repr(C)]
#[derive(Debug)]
pub enum Invocation {
    Local(LocalOp),
    Info(InfoOp),
    Directory(DirectoryOp),
    File(FileOp),
    Vmo(VmoOp),
    Proc(ProcOp),
    Thread(ThreadOp),
    ProcessManager(ProcManOp),
    MemoryManager(MemManOp),
    MemPool(MemPoolOp),
    Socket(SocketOp),
    Portal(PortalOp),
    Wait(WaitOp),
    Notification(NotificationOp),
    IoQueue(IoQueueOp),
    SetEvent { signals: crate::Signal },
    Volume(VolumeOp),
    TaskGroup(TaskGroupOp),
    VolumeInventory(VolumeInventoryOp),
}

impl Invocation {
    /// Returns the minimum rights checked before dispatch.
    pub fn required_rights(&self) -> AccessRights {
        match self {
            Invocation::Local(..) => AccessRights::new(),
            Invocation::Info(InfoOp::GetSnapshot { .. }) => AccessRights::READ,
            Invocation::Directory(DirectoryOp::Lookup { .. }) => AccessRights::TRAVERSE,
            Invocation::Directory(DirectoryOp::Resolve { .. }) => AccessRights::TRAVERSE,
            Invocation::Directory(DirectoryOp::ExportTree { .. }) => AccessRights::new(),
            Invocation::Directory(DirectoryOp::List { .. }) => AccessRights::LIST,
            Invocation::Directory(DirectoryOp::Link { .. }) => AccessRights::CREATE,
            Invocation::Directory(DirectoryOp::CreateFile { .. }) => AccessRights::CREATE,
            Invocation::Directory(DirectoryOp::CreateDir { .. }) => AccessRights::CREATE,
            Invocation::Directory(DirectoryOp::Unlink { .. }) => AccessRights::REMOVE,
            Invocation::Directory(DirectoryOp::RemoveDir { .. }) => AccessRights::REMOVE,
            Invocation::Directory(DirectoryOp::Rename { .. }) => AccessRights::REMOVE,
            Invocation::Directory(
                DirectoryOp::EditPath { .. } |
                DirectoryOp::RenamePath { .. } |
                DirectoryOp::OpenTyped { .. } |
                DirectoryOp::OpenDirectory { .. } |
                DirectoryOp::OpenBeneath { .. } |
                DirectoryOp::OpenAny { .. } |
                DirectoryOp::ViewPath { .. },
            ) => AccessRights::TRAVERSE,
            Invocation::File(FileOp::Read { .. }) => AccessRights::READ,
            Invocation::File(FileOp::Write { .. }) => AccessRights::WRITE,
            Invocation::File(FileOp::Stat { .. }) => AccessRights::new(),
            Invocation::File(FileOp::GetVmo) => AccessRights::READ,
            Invocation::File(FileOp::Seek { .. }) => AccessRights::new(),
            Invocation::File(FileOp::Truncate { .. }) => AccessRights::WRITE,
            Invocation::File(FileOp::GetPrivateVmo { .. }) => AccessRights::READ,
            Invocation::File(FileOp::Sync) => AccessRights::WRITE,
            Invocation::File(FileOp::SubmitReadAt { .. }) => AccessRights::READ,
            Invocation::File(FileOp::SubmitWriteAt { .. }) => AccessRights::WRITE,
            Invocation::File(FileOp::ChangePermissions { .. }) => AccessRights::MUTATE,
            Invocation::File(FileOp::ChangeOwner { .. }) => AccessRights::MUTATE,
            Invocation::File(FileOp::SetAppend { .. }) => AccessRights::WRITE,
            Invocation::File(FileOp::FilesystemStat { .. }) => AccessRights::new(),
            Invocation::File(FileOp::SetTimes { .. }) => AccessRights::MUTATE,
            Invocation::Vmo(VmoOp::GetPage { .. }) => AccessRights::READ,
            Invocation::Vmo(VmoOp::Resize { .. }) => AccessRights::MUTATE,
            Invocation::Vmo(VmoOp::Clone { .. }) => AccessRights::CREATE,
            Invocation::Vmo(VmoOp::MapIntoProc { .. }) => AccessRights::MUTATE,
            Invocation::Proc(ProcOp::Resume | ProcOp::ResumeAsChild) => AccessRights::WRITE,
            Invocation::Proc(ProcOp::Terminate { .. } | ProcOp::Exit { .. }) => AccessRights::WRITE,
            Invocation::Proc(ProcOp::GetInfo { .. }) => AccessRights::READ,
            Invocation::Proc(ProcOp::SpawnThread { .. }) => AccessRights::CREATE,
            Invocation::Proc(ProcOp::InsertHandle { .. }) => AccessRights::MUTATE,
            Invocation::Proc(ProcOp::SetFsBase { .. }) => AccessRights::WRITE,
            Invocation::Proc(ProcOp::Unmap { .. }) => AccessRights::MUTATE,
            Invocation::Proc(ProcOp::Mprotect { .. }) => AccessRights::MUTATE,
            Invocation::Proc(ProcOp::SendSignal { .. }) => AccessRights::WRITE,
            Invocation::Proc(ProcOp::ClaimNotifications { .. }) => AccessRights::WRITE,
            Invocation::Proc(ProcOp::Abort { .. }) => AccessRights::WRITE,
            Invocation::Proc(ProcOp::Execute { .. }) => AccessRights::MUTATE,
            Invocation::Thread(ThreadOp::Kill) => AccessRights::WRITE,
            Invocation::Thread(ThreadOp::Join) => AccessRights::READ,
            Invocation::Thread(ThreadOp::GetID) => AccessRights::READ,
            Invocation::ProcessManager(ProcManOp::Spawn { .. }) => AccessRights::CREATE,
            Invocation::ProcessManager(ProcManOp::List { .. }) => AccessRights::LIST,
            Invocation::ProcessManager(ProcManOp::Open { .. }) => AccessRights::READ,
            Invocation::ProcessManager(ProcManOp::CreateNamespace { .. }) => AccessRights::CREATE,
            Invocation::MemoryManager(MemManOp::CreatePool { .. }) => AccessRights::CREATE,
            Invocation::MemPool(MemPoolOp::AllocateVmo { .. }) => AccessRights::CREATE,
            Invocation::MemPool(MemPoolOp::CreateSubPool { .. }) => AccessRights::CREATE,
            Invocation::MemPool(MemPoolOp::RequestExpansion { .. }) => AccessRights::MUTATE,
            Invocation::MemPool(MemPoolOp::CreateIoQueue { .. }) => AccessRights::CREATE,
            Invocation::Socket(SocketOp::TryRead { .. }) => AccessRights::READ,
            Invocation::Socket(SocketOp::PublishPacket { .. }) => AccessRights::WRITE,
            Invocation::Portal(PortalOp::Connect { .. }) => AccessRights::READ,
            Invocation::Portal(..) => AccessRights::WRITE,
            Invocation::Wait(..) => AccessRights::READ,
            Invocation::Notification(NotificationOp::TakeNotification) => AccessRights::READ,
            Invocation::Notification(NotificationOp::SetMask { .. }) => AccessRights::READ,
            Invocation::IoQueue(IoQueueOp::Pop { .. }) => AccessRights::READ,
            Invocation::SetEvent { .. } => AccessRights::MUTATE,
            Invocation::Volume(VolumeOp::GetDiskUsage { .. }) => AccessRights::READ,
            Invocation::Volume(VolumeOp::Mount { .. } | VolumeOp::ExportSubtree { .. }) => AccessRights::CREATE,
            Invocation::VolumeInventory(VolumeInventoryOp::Count | VolumeInventoryOp::Describe { .. }) => AccessRights::READ,
            Invocation::VolumeInventory(VolumeInventoryOp::Acquire { .. } | VolumeInventoryOp::CreateSystemInfo { .. }) => AccessRights::CREATE,
            Invocation::TaskGroup(TaskGroupOp::Signal { .. } | TaskGroupOp::Terminate { .. }) => AccessRights::WRITE,
            Invocation::TaskGroup(TaskGroupOp::Assign { .. }) => AccessRights::MUTATE,
            Invocation::TaskGroup(TaskGroupOp::GetInfo { .. }) => AccessRights::READ,
        }
    }
}
