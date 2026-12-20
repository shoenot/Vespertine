/// a function's configuration space. offsets must be aligned to the access width
pub trait ConfigSpace {
    type Error;

    fn read_u8(&self, offset: u16) -> Result<u8, Self::Error>;
    fn read_u16(&self, offset: u16) -> Result<u16, Self::Error>;
    fn read_u32(&self, offset: u16) -> Result<u32, Self::Error>;
    fn write_u16(&self, offset: u16, value: u16) -> Result<(), Self::Error>;
    fn write_u32(&self, offset: u16, value: u32) -> Result<(), Self::Error>;
}
