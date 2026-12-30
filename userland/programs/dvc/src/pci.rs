use std::fs;

use vstd::StdResult;
use vstd::env::bundle_data;

pub struct PciIds(String);

impl PciIds {
    pub fn load() -> StdResult<Self> { Ok(Self(fs::read_to_string(bundle_data("pci.ids")?)?)) }

    /// vendor and device names, where known
    pub fn names(&self, vendor: u16, device: u16) -> (Option<&str>, Option<&str>) {
        let (vendor, device) = (format!("{vendor:04x}  "), format!("\t{device:04x}  "));
        let mut lines = self.0.lines();
        let Some(vendor) = lines.find_map(|line| line.strip_prefix(vendor.as_str())) else { return (None, None) };
        let device = lines.take_while(|line| line.starts_with(['\t', '#'])).find_map(|line| line.strip_prefix(device.as_str()));
        (Some(vendor), device)
    }
}
