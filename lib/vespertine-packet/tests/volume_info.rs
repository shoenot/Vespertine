use vespertine_abi::PartitionGuid;
use vespertine_packet::volume::{VolumeInfo, VOLUME_INFO_SIZE};

#[test]
fn describe_v1_round_trip() {
    let guid = PartitionGuid([0x33, 0x22, 0x11, 0x00, 0x55, 0x44, 0x77, 0x66,
                              0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff]);
    let text = "00112233-4455-6677-8899-aabbccddeeff";
    assert_eq!(guid.to_string(), text);
    assert_eq!(PartitionGuid::parse_uuid(text), Some(guid));
    let info = VolumeInfo {
        attachment: 7,
        unique_guid: guid,
        type_guid: PartitionGuid([0x91; 16]),
        start_sector: 2048,
        total_sectors: 12345,
    };
    let mut bytes = info.encode().unwrap();
    assert_eq!(bytes.len(), VOLUME_INFO_SIZE);
    assert_eq!(VolumeInfo::decode(&bytes).unwrap(), info);
    assert!(VolumeInfo::decode(&bytes[1..]).is_err());
    bytes.push(0);
    assert!(VolumeInfo::decode(&bytes).is_err());
    bytes.pop();
    bytes[0] ^= 1;
    assert!(VolumeInfo::decode(&bytes).is_err());
    bytes[0] ^= 1;
    let guid_start = bytes.windows(36).position(|s| s == text.as_bytes()).unwrap();
    bytes[guid_start] = b'z';
    assert!(VolumeInfo::decode(&bytes).is_err());
}
