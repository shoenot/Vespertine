use alloc::boxed::Box;
use alloc::sync::Arc;
use core::ptr;

use async_trait::async_trait;
use vespertine_abi::{
    Invocation,
    SYSINFO_SNAPSHOT_SIZE,
    SysInfoSnapshot,
    View,
};

use crate::memory::mem_stats;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::obj::KernelObject;
use crate::object::volume::Volume;
use crate::object::{
    HandleAuthority,
    reply,
};
use crate::time::get_uptime_ns;
use crate::{
    KERNEL_ARCHITECTURE,
    KERNEL_COMMIT,
    KERNEL_NAME,
    KERNEL_VERSION,
    cpu,
};

#[derive(Debug)]
pub struct System;

fn encode_string<const N: usize>(value: &str) -> Option<([u8; N], u32)> {
    let bytes = value.as_bytes();
    let mut buffer = [0u8; N];

    buffer.get_mut(..bytes.len())?.copy_from_slice(bytes);
    Some((buffer, u32::try_from(bytes.len()).ok()?))
}

#[async_trait]
impl KernelObject for System {
    fn type_name(&self) -> &'static str { "SysInfo" }

    async fn invoke(&self, invocation: Invocation, _authority: HandleAuthority, ctx: InvokeContext<'_>) -> Result<usize, InvocationError> {
        match invocation {
            Invocation::Describe { view: View::System, buffer_ptr, len } => {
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

                    kernel_name,
                    kernel_version,
                    kernel_commit,
                    architecture,
                    cpu_model,
                };
                let snapshot_size = size_of::<SysInfoSnapshot>();
                let snapshot_bytes = unsafe { core::slice::from_raw_parts(ptr::from_ref(&info).cast::<u8>(), snapshot_size) };
                unsafe { reply(ctx, buffer_ptr, len, snapshot_bytes) }
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}
