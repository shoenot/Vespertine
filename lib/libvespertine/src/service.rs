use core::ffi::c_ulong;

use vespertine_abi::{
    AccessRights, BrokerOp, CapabilityID, DirectoryOp, HandleID, Invocation,
    ProcessInitPackage, SysError, AT_VESPERTINE_INITPKG,
};
use vsys::{sys_close, sys_invoke};

unsafe extern "C" {
    fn getauxval(kind: c_ulong) -> c_ulong;
}

fn init_package() -> Result<&'static ProcessInitPackage, SysError> {
    let address = unsafe { getauxval(AT_VESPERTINE_INITPKG as c_ulong) };

    unsafe { (address as *const ProcessInitPackage).as_ref() }
        .ok_or(SysError::NotFound)
}

fn resolve_path(package: &ProcessInitPackage, path: &str, rights: AccessRights) -> Result<HandleID, SysError> {
    let op = Invocation::Directory(DirectoryOp::Resolve {
        start: package.cwd_handle,
        path_ptr: path.as_ptr() as usize,
        path_len: path.len(),
        rights,
    });
    sys_invoke(package.root_handle, &op).map(HandleID)
}

fn request_service(package: &ProcessInitPackage, path: &str, capability: CapabilityID, rights: AccessRights) -> Result<HandleID, SysError> {
    let broker = resolve_path(package, path, AccessRights::READ)?;
    let op = Invocation::Broker(BrokerOp::Request { capability, requested_rights: rights });
    let result = sys_invoke(broker, &op);
    let _ = sys_close(broker);
    result.map(HandleID)
}

/// use a service handle for the duration of an operation
/// callback borrows the service and leaves it open
pub(crate) fn with_service<T>(
    path: &str,
    capability: CapabilityID,
    rights: AccessRights,
    operation: impl FnOnce(HandleID) -> Result<T, SysError>,
) -> Result<T, SysError> {
    let package = init_package()?;
    if package.capabilities_len != 0 {
        if let Some(grant) = package.capabilities().iter().find(|grant| {
            grant.capability == capability && grant.rights.contains(rights)
        }) {
            return operation(grant.id);
        }
    }
    let handle = request_service(package, path, capability, rights)?;
    let result = operation(handle);
    let _ = sys_close(handle);
    result
}
