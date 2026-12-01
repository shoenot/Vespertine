use vespertine_abi::protocol::SysInfoSnapshot;
use vespertine_abi::tag::CAP_SYSINFO;
use vespertine_abi::{
    AccessRights,
    HandleID,
    InfoOp,
    Invocation,
};
use vrt::once::OnceCell;
use vsys::sys_invoke;

use crate::Error;
use crate::broker::Broker;
use crate::fs::{
    Path,
    resolve,
};

static SYSTEM_OBJ: OnceCell<SystemService> = OnceCell::new();

// low level capability api
pub struct SystemService {
    handle: HandleID,
}

impl SystemService {
    fn connect() -> Result<Self, Error> {
        let broker_handle = resolve(&Path::new("/System/Services/System"), AccessRights::READ).map_err(Error::from)?;
        let broker = Broker::from_handle(broker_handle);
        let handle = broker.request(CAP_SYSINFO, AccessRights::READ)?;
        Ok(Self { handle })
    }

    fn get_snapshot(&self) -> Result<SysInfoSnapshot, Error> {
        let mut info = SysInfoSnapshot::zeroed();
        let op = InfoOp::GetSnapshot { buffer_ptr: &mut info as *mut _ as usize, len: size_of::<SysInfoSnapshot>() };
        sys_invoke(self.handle, &Invocation::Info(op))?;
        Ok(info)
    }
}

// high level functions
pub struct SystemInformation;

impl SystemInformation {
    pub fn snapshot() -> Result<SysInfoSnapshot, Error> {
        let sys = SYSTEM_OBJ.get_or_init(|| SystemService::connect().expect("Missing the sysinfo capability"));
        sys.get_snapshot()
    }
}
