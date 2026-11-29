use core::ptr::{self, from_raw_parts};

use alloc::boxed::Box;

use async_trait::async_trait;
use vespertine_abi::op::ClockOp;
use vespertine_abi::protocol::{SYSINFO_SNAPSHOT_SIZE, SysInfoSnapshot};
use vespertine_abi::{
    AccessRights, FileOp, InfoOp, Invocation
};

use crate::{KERNEL_ARCHITECTURE, KERNEL_COMMIT, KERNEL_NAME, KERNEL_VERSION, cpu};
use crate::executor::async_sleep::sleep_async_ns;
use crate::object::help::RightsWrapper;
use crate::object::invoke::{InvocationError, InvokeContext};
use crate::object::obj::KernelObject;
use crate::time::{
    get_realtime,
    sleep,
};

#[derive(Debug)]
pub struct SysInfo {}

fn encode_string<const N: usize>(value: &str) -> Option<([u8; N], u32)> {
    let bytes = value.as_bytes();
    let mut buffer = [0u8; N];

    buffer.get_mut(..bytes.len())?.copy_from_slice(bytes);
    Some((buffer, u32::try_from(bytes.len()).ok()?))
}

#[async_trait]
impl KernelObject for SysInfo {
    fn type_name(&self) -> &'static str { "SysInfo" }

    async fn invoke(&self, invocation: Invocation, calling_rights: AccessRights, ctx: InvokeContext<'_>) -> Result<usize, InvocationError> {
        match invocation {
            Invocation::Info(InfoOp::GetSnapshot { buffer_ptr, len }) => {
                calling_rights.err_if_no(AccessRights::READ)?;
                let (kernel_version, kernel_version_len) = encode_string::<64>(KERNEL_VERSION).unwrap();
                let (kernel_commit, kernel_commit_len) = if let Some(c) = KERNEL_COMMIT { encode_string::<64>(c).unwrap() } else { ([0; 64], 0) };
                let (kernel_name, kernel_name_len) = encode_string::<32>(KERNEL_NAME).unwrap();
                let (architecture, architecture_len) = encode_string::<16>(KERNEL_ARCHITECTURE).unwrap();

                let brand = hal::cpu::cpu_brand_bytes().unwrap_or_default();
                let end = brand.iter().position(|&byte| byte == 0).unwrap_or(brand.len());
                let model = str::from_utf8(&brand[..end]).unwrap_or("").trim();
                let (cpu_model, cpu_model_len) = encode_string::<128>(model).unwrap();

                let info = SysInfoSnapshot {
                    abi_version: 1,
                    struct_size: SYSINFO_SNAPSHOT_SIZE as u32,

                    online_logical_cpus: *cpu::NUM_CORES.get().unwrap() as u32,
                    kernel_name_len,
                    kernel_version_len,
                    kernel_commit_len,
                    architechture_len,
                    cpu_model_len,

                    uptime_ns: 0,
                    managed_memory_bytes: 0,
                    free_memory_bytes: 0,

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
