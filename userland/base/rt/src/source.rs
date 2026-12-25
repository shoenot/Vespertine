use vespertine_abi::{
    FileStat,
    HandleID,
    ObjectType,
};
use vsys::{
    SysError,
    sys_describe,
    sys_read,
};

use crate::get_init_pkg;

#[derive(Clone, Copy)]
pub struct Source(HandleID);

impl Source {
    /// none if this process was launched without a source
    pub fn get() -> Option<Self> {
        let pkg = unsafe { get_init_pkg().as_ref() }?;
        (pkg.source_handle != HandleID::NONE).then_some(Self(pkg.source_handle))
    }

    /// files and devices hold plain bytes. every other source carries packets
    pub fn is_raw(self) -> bool {
        sys_describe::<FileStat>(self.0)
            .is_ok_and(|stat| stat.object_type == ObjectType::File as u32 || stat.object_type == ObjectType::Device as u32)
    }

    /// reads at the cursor. returns 0 at the end
    pub fn read(self, buf: &mut [u8]) -> Result<usize, SysError> { sys_read(self.0, buf.as_mut_ptr(), buf.len(), usize::MAX) }
}
