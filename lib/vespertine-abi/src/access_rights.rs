pub use crate::bitflags;

bitflags! {
    #[repr(C)]
    pub struct AccessRights: u8 {
        const READ            = 1 << 0;
        const WRITE           = 1 << 1;
        const EXECUTE         = 1 << 2;
        const CREATE          = 1 << 3;
        const MUTATE          = 1 << 4;
        const TRAVERSE        = 1 << 5;
        const LIST            = 1 << 6;
        const REMOVE          = 1 << 7;
    }
}

pub const DUPLICATE_SAME: usize = usize::MAX;

impl core::fmt::Display for AccessRights {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let flags = [
            (Self::READ, "READ"),
            (Self::WRITE, "WRITE"),
            (Self::EXECUTE, "EXECUTE"),
            (Self::CREATE, "CREATE"),
            (Self::MUTATE, "MUTATE"),
            (Self::TRAVERSE, "TRAVERSE"),
            (Self::LIST, "LIST"),
            (Self::REMOVE, "REMOVE"),
        ];

        if self.is_empty() {
            return f.write_str("NONE");
        }

        let mut separator = "";
        for (flag, name) in flags {
            if self.contains(flag) {
                f.write_str(separator)?;
                f.write_str(name)?;
                separator = "|";
            }
        }
        Ok(())
    }
}

impl AccessRights {
    pub fn directory_operations(self) -> Self { self & (Self::TRAVERSE | Self::LIST | Self::CREATE | Self::REMOVE | Self::MUTATE) }

    pub const fn from_file_mode_bits(bits: u16) -> Self {
        let mut rights = Self::new();

        if bits & 0b100 != 0 {
            rights = rights.union(Self::READ);
        }
        if bits & 0b010 != 0 {
            rights = rights.union(Self::WRITE);
        }
        if bits & 0b001 != 0 {
            rights = rights.union(Self::EXECUTE);
        }

        rights
    }

    /// returns None if rights arent part of file mode
    pub const fn to_file_mode_bits(self) -> Option<u16> {
        let allowed = Self::READ.union(Self::WRITE).union(Self::EXECUTE);
        if !allowed.contains(self) {
            return None;
        }

        let mut bits = 0;

        if self.contains(Self::READ) {
            bits |= 0b100;
        }
        if self.contains(Self::WRITE) {
            bits |= 0b010;
        }
        if self.contains(Self::EXECUTE) {
            bits |= 0b001;
        }

        Some(bits)
    }
}
