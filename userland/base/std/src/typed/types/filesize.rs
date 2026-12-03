pub use vpacket::packet::types::filesize::*;

pub fn filesize_from_stat(stat: &vespertine_abi::FileStat) -> FileSizeValue {
    FileSizeValue { bytes: i128::from(stat.size) }
}
