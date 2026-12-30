use vespertine_abi::PropertyKey;
use vstd::device::{
    DeviceNode,
    DeviceNodeExt,
};

pub fn address(node: &DeviceNode) -> Option<String> {
    let address = node.property(PropertyKey::PCI_ADDRESS)?;
    let (segment, bus, device, function) = (address >> 16, address >> 8 & 0xff, address >> 3 & 0x1f, address & 7);
    Some(match segment {
        0 => format!("{bus:02x}:{device:02x}.{function}"),
        _ => format!("{segment:04x}:{bus:02x}:{device:02x}.{function}"),
    })
}
