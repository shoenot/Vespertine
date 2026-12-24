use crate::{
    AccessRights,
    CapabilityID,
    HandleID,
    ProcSignalSet,
    Signal,
    SysError,
    UserID,
    VmFlags,
};

const BAD: SysError = SysError::InvalidArgument;

/// A value decoded from untrusted invocation bytes at a byte offset.
/// Derive it with `#[derive(Wire)]`; implement it by hand for leaf types that need validation.
pub trait WireField: Sized {
    fn decode(bytes: &[u8], at: usize) -> Result<Self, SysError>;
}

fn read<const N: usize>(bytes: &[u8], at: usize) -> Result<[u8; N], SysError> {
    bytes.get(at..at.checked_add(N).ok_or(BAD)?).and_then(|b| b.try_into().ok()).ok_or(BAD)
}

macro_rules! int_field {
    ($($t:ty),*) => {$(
        impl WireField for $t {
            fn decode(b: &[u8], at: usize) -> Result<Self, SysError> {
                Ok(<$t>::from_le_bytes(read(b, at)?))
            }
        }
    )*};
}
int_field!(u8, u16, u32, u64, i64);

impl WireField for usize {
    fn decode(b: &[u8], at: usize) -> Result<Self, SysError> { usize::try_from(u64::decode(b, at)?).map_err(|_| BAD) }
}

impl WireField for bool {
    fn decode(b: &[u8], at: usize) -> Result<Self, SysError> {
        match u8::decode(b, at)? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(BAD),
        }
    }
}

impl WireField for HandleID {
    fn decode(b: &[u8], at: usize) -> Result<Self, SysError> { Ok(HandleID(usize::decode(b, at)?)) }
}
impl WireField for CapabilityID {
    fn decode(b: &[u8], at: usize) -> Result<Self, SysError> { Ok(CapabilityID(usize::decode(b, at)?)) }
}
impl WireField for UserID {
    fn decode(b: &[u8], at: usize) -> Result<Self, SysError> { Ok(UserID(u16::decode(b, at)?)) }
}
impl WireField for AccessRights {
    fn decode(b: &[u8], at: usize) -> Result<Self, SysError> { Ok(AccessRights(u8::decode(b, at)?)) }
}
impl WireField for Signal {
    fn decode(b: &[u8], at: usize) -> Result<Self, SysError> {
        let bits = u32::decode(b, at)?;
        if bits & !Signal::all().bits() != 0 {
            return Err(BAD);
        }
        Ok(Signal(bits))
    }
}

impl WireField for VmFlags {
    fn decode(b: &[u8], at: usize) -> Result<Self, SysError> {
        let flags = VmFlags(usize::decode(b, at)?);
        let access = VmFlags::WRITE | VmFlags::EXECUTE;
        if flags.bits() & !VmFlags::all().bits() != 0 || (flags.contains(VmFlags::GUARD) && !(flags & access).is_empty()) {
            return Err(BAD);
        }
        Ok(flags)
    }
}

/// Unknown bits are dropped, not rejected.
impl WireField for ProcSignalSet {
    fn decode(b: &[u8], at: usize) -> Result<Self, SysError> { Ok(ProcSignalSet::from_bits_truncate(u64::decode(b, at)?)) }
}

pub const MAX_EXTRA_HANDLES: usize = 3;

#[derive(Debug, Clone, Copy)]
pub struct ExtraHandles {
    items: [(HandleID, AccessRights); MAX_EXTRA_HANDLES],
    len: usize,
}

impl ExtraHandles {
    pub const fn new() -> Self { Self { items: [(HandleID::NONE, AccessRights::new()); MAX_EXTRA_HANDLES], len: 0 } }
    pub fn push(&mut self, handle: HandleID, rights: AccessRights) {
        self.items[self.len] = (handle, rights);
        self.len += 1;
    }
    pub fn as_slice(&self) -> &[(HandleID, AccessRights)] { &self.items[..self.len] }
}

pub trait Invoke {
    fn required_rights(&self) -> AccessRights;
    fn extra_handles(&self) -> ExtraHandles;
}
