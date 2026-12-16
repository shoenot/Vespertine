use crate::object::HandleAuthority;
use alloc::boxed::Box;
use alloc::sync::Arc;
use core::ptr;

use async_trait::async_trait;
use vespertine_abi::{
    AccessRights,
    InfoOp,
    Invocation,
    SYSINFO_SNAPSHOT_SIZE,
    SysInfoSnapshot,
};

use crate::memory::mem_stats;
use crate::object::help::RightsWrapper;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::obj::KernelObject;
use crate::object::volume::Volume;
use crate::time::get_uptime_ns;
use crate::{
    KERNEL_ARCHITECTURE,
    KERNEL_COMMIT,
    KERNEL_NAME,
    KERNEL_VERSION,
    cpu,
};

#[derive(Debug)]
pub struct System {
    system_volume: Arc<Volume>,
}

impl System {
    pub fn new(system_volume: Arc<Volume>) -> Self { Self { system_volume } }
}

fn encode_string<const N: usize>(value: &str) -> Option<([u8; N], u32)> {
    let bytes = value.as_bytes();
    let mut buffer = [0u8; N];

    buffer.get_mut(..bytes.len())?.copy_from_slice(bytes);
    Some((buffer, u32::try_from(bytes.len()).ok()?))
}

#[async_trait]
impl KernelObject for System {
    fn type_name(&self) -> &'static str { "SysInfo" }

    async fn invoke(&self, invocation: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> Result<usize, InvocationError> {
        let calling_rights = authority.rights;
        match invocation {
            Invocation::Info(InfoOp::GetSnapshot { buffer_ptr, len }) => {
                calling_rights.err_if_no(AccessRights::READ)?;
                if len < SYSINFO_SNAPSHOT_SIZE {
                    return Err(InvocationError::InvalidArgument);
                }
                let (kernel_version, kernel_version_len) = encode_string::<64>(KERNEL_VERSION).unwrap();
                let (kernel_commit, kernel_commit_len) =
                    if let Some(c) = KERNEL_COMMIT { encode_string::<64>(c).unwrap() } else { ([0; 64], 0) };
                let (kernel_name, kernel_name_len) = encode_string::<32>(KERNEL_NAME).unwrap();
                let (architecture, architecture_len) = encode_string::<16>(KERNEL_ARCHITECTURE).unwrap();

                let brand = hal::cpu::cpu_brand_bytes().unwrap();
                let end = brand.iter().position(|&byte| byte == 0).unwrap_or(brand.len());
                let model = str::from_utf8(&brand[..end]).unwrap_or("").trim();
                let (cpu_model, cpu_model_len) = encode_string::<128>(model).unwrap();

                let memory = mem_stats();
                let managed_memory_bytes = (memory.total_frames * 4096) as u64;
                let free_memory_bytes = (memory.free_frames * 4096) as u64;

                let root_disk_stats = self.system_volume.fs_stats().await?;
                let block_size = u64::from(root_disk_stats.block_size);
                let total = root_disk_stats.total_blocks * block_size;
                let used = root_disk_stats.total_blocks.saturating_sub(root_disk_stats.free_blocks) * block_size;

                let info = SysInfoSnapshot {
                    abi_version: 1,
                    struct_size: SYSINFO_SNAPSHOT_SIZE as u32,

                    online_logical_cpus: *cpu::NUM_CORES.get().unwrap() as u32,
                    kernel_name_len,
                    kernel_version_len,
                    kernel_commit_len,
                    architecture_len,
                    cpu_model_len,

                    uptime_ns: get_uptime_ns() as u64,
                    managed_memory_bytes,
                    free_memory_bytes,
                    total_root_bytes: total,
                    used_root_bytes: used,

                    kernel_name,
                    kernel_version,
                    kernel_commit,
                    architecture,
                    cpu_model,
                };
                let snapshot_size = size_of::<SysInfoSnapshot>();
                let snapshot_bytes = unsafe { core::slice::from_raw_parts(ptr::from_ref(&info).cast::<u8>(), snapshot_size) };
                unsafe { ctx.write_buffer(buffer_ptr, snapshot_bytes)? };
                Ok(snapshot_size)
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}
