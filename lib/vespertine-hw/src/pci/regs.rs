use vespertine_common::bitflags;

// ------------------------------------------------------------------------------------------
// headers
// ------------------------------------------------------------------------------------------

/// offsets shared by every header type
pub mod header {
    pub const VENDOR_ID: u16 = 0x00;
    pub const DEVICE_ID: u16 = 0x02;
    pub const COMMAND: u16 = 0x04;
    pub const STATUS: u16 = 0x06;
    /// as a dword: class (31:24), subclass (23:16), prog-if (15:8), revision (7:0)
    pub const REVISION_ID: u16 = 0x08;
    pub const PROG_IF: u16 = 0x09;
    pub const SUBCLASS: u16 = 0x0A;
    pub const CLASS: u16 = 0x0B;
    pub const CACHE_LINE_SIZE: u16 = 0x0C;
    pub const LATENCY_TIMER: u16 = 0x0D;
    pub const HEADER_TYPE: u16 = 0x0E;
    pub const BIST: u16 = 0x0F;
    /// the BAR registers start here in type 0 and type 1 headers
    pub const BAR0: u16 = 0x10;
    pub const INTERRUPT_LINE: u16 = 0x3C;
    pub const INTERRUPT_PIN: u16 = 0x3D;
    /// end of the type 0 and type 1 headers; capabilities live above it
    pub const END: u16 = 0x40;
}

/// type 0: endpoints
pub mod type0 {
    pub const BAR_COUNT: usize = 6;
    pub const CARDBUS_CIS: u16 = 0x28;
    pub const SUBSYSTEM_VENDOR_ID: u16 = 0x2C;
    pub const SUBSYSTEM_ID: u16 = 0x2E;
    pub const EXPANSION_ROM: u16 = 0x30;
    pub const CAPABILITIES: u16 = 0x34;
    pub const MIN_GRANT: u16 = 0x3E;
    pub const MAX_LATENCY: u16 = 0x3F;
}

/// type 1: PCI-to-PCI bridges
pub mod type1 {
    pub const BAR_COUNT: usize = 2;
    /// as a dword: secondary latency timer (31:24), subordinate (23:16), secondary (15:8), primary (7:0)
    pub const PRIMARY_BUS: u16 = 0x18;
    pub const SECONDARY_BUS: u16 = 0x19;
    pub const SUBORDINATE_BUS: u16 = 0x1A;
    pub const SECONDARY_LATENCY_TIMER: u16 = 0x1B;
    pub const IO_BASE: u16 = 0x1C;
    pub const IO_LIMIT: u16 = 0x1D;
    pub const SECONDARY_STATUS: u16 = 0x1E;
    pub const MEMORY_BASE: u16 = 0x20;
    pub const MEMORY_LIMIT: u16 = 0x22;
    pub const PREFETCHABLE_BASE: u16 = 0x24;
    pub const PREFETCHABLE_LIMIT: u16 = 0x26;
    pub const PREFETCHABLE_BASE_UPPER: u16 = 0x28;
    pub const PREFETCHABLE_LIMIT_UPPER: u16 = 0x2C;
    pub const IO_BASE_UPPER: u16 = 0x30;
    pub const IO_LIMIT_UPPER: u16 = 0x32;
    pub const CAPABILITIES: u16 = 0x34;
    pub const EXPANSION_ROM: u16 = 0x38;
    pub const BRIDGE_CONTROL: u16 = 0x3E;
}

/// type 2: CardBus bridges
pub mod type2 {
    pub const BAR_COUNT: usize = 1;
    pub const SOCKET_BASE: u16 = 0x10;
    /// not 0x34: CardBus moves the capability pointer
    pub const CAPABILITIES: u16 = 0x14;
    pub const SECONDARY_STATUS: u16 = 0x16;
    pub const PCI_BUS: u16 = 0x18;
    pub const CARDBUS_BUS: u16 = 0x19;
    pub const SUBORDINATE_BUS: u16 = 0x1A;
    pub const CARDBUS_LATENCY_TIMER: u16 = 0x1B;
    pub const MEMORY_BASE_0: u16 = 0x1C;
    pub const MEMORY_LIMIT_0: u16 = 0x20;
    pub const MEMORY_BASE_1: u16 = 0x24;
    pub const MEMORY_LIMIT_1: u16 = 0x28;
    pub const IO_BASE_0: u16 = 0x2C;
    pub const IO_LIMIT_0: u16 = 0x30;
    pub const IO_BASE_1: u16 = 0x34;
    pub const IO_LIMIT_1: u16 = 0x38;
    pub const BRIDGE_CONTROL: u16 = 0x3E;
    pub const SUBSYSTEM_ID: u16 = 0x40;
    pub const SUBSYSTEM_VENDOR_ID: u16 = 0x42;
    pub const LEGACY_BASE: u16 = 0x44;
    pub const END: u16 = 0x48;
}

bitflags! {
    pub struct Command: u16 {
        const IO                      = 1 << 0;
        const MEMORY                  = 1 << 1;
        const BUS_MASTER              = 1 << 2;
        const SPECIAL_CYCLES          = 1 << 3;
        const MEMORY_WRITE_INVALIDATE = 1 << 4;
        const VGA_PALETTE_SNOOP       = 1 << 5;
        const PARITY_ERROR_RESPONSE   = 1 << 6;
        // bit 7 is hardwired 0 (formerly IDSEL stepping)
        const SERR                    = 1 << 8;
        const FAST_BACK_TO_BACK       = 1 << 9;
        const INTX_DISABLE            = 1 << 10;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevselTiming {
    Fast,
    Medium,
    Slow,
    Reserved,
}

impl DevselTiming {
    fn from_field(bits: u16) -> Self {
        match bits & 0b11 {
            0 => Self::Fast,
            1 => Self::Medium,
            2 => Self::Slow,
            _ => Self::Reserved,
        }
    }
}

bitflags! {
    pub struct Status: u16 {
        const IMMEDIATE_READINESS      = 1 << 0;
        const INTERRUPT                = 1 << 3;
        const CAPABILITIES             = 1 << 4;
        const CAPABLE_66MHZ            = 1 << 5;
        const FAST_BACK_TO_BACK        = 1 << 7;
        const MASTER_DATA_PARITY_ERROR = 1 << 8;
        const SIGNALED_TARGET_ABORT    = 1 << 11;
        const RECEIVED_TARGET_ABORT    = 1 << 12;
        const RECEIVED_MASTER_ABORT    = 1 << 13;
        const SIGNALED_SYSTEM_ERROR    = 1 << 14;
        const DETECTED_PARITY_ERROR    = 1 << 15;
    }
}

impl Status {
    pub const WRITE_1_TO_CLEAR: Self = Self(
        Self::MASTER_DATA_PARITY_ERROR.0 |
            Self::SIGNALED_TARGET_ABORT.0 |
            Self::RECEIVED_TARGET_ABORT.0 |
            Self::RECEIVED_MASTER_ABORT.0 |
            Self::SIGNALED_SYSTEM_ERROR.0 |
            Self::DETECTED_PARITY_ERROR.0,
    );

    pub fn devsel_timing(self) -> DevselTiming { DevselTiming::from_field(self.0 >> 9) }
}

bitflags! {
    /// type 1 and type 2 secondary status
    pub struct SecondaryStatus: u16 {
        const CAPABLE_66MHZ            = 1 << 5;
        const FAST_BACK_TO_BACK        = 1 << 7;
        const MASTER_DATA_PARITY_ERROR = 1 << 8;
        const SIGNALED_TARGET_ABORT    = 1 << 11;
        const RECEIVED_TARGET_ABORT    = 1 << 12;
        const RECEIVED_MASTER_ABORT    = 1 << 13;
        const RECEIVED_SYSTEM_ERROR    = 1 << 14;
        const DETECTED_PARITY_ERROR    = 1 << 15;
    }
}

impl SecondaryStatus {
    pub const WRITE_1_TO_CLEAR: Self = Self(
        Self::MASTER_DATA_PARITY_ERROR.0 |
            Self::SIGNALED_TARGET_ABORT.0 |
            Self::RECEIVED_TARGET_ABORT.0 |
            Self::RECEIVED_MASTER_ABORT.0 |
            Self::RECEIVED_SYSTEM_ERROR.0 |
            Self::DETECTED_PARITY_ERROR.0,
    );

    pub fn devsel_timing(self) -> DevselTiming { DevselTiming::from_field(self.0 >> 9) }
}

bitflags! {
    pub struct BridgeControl: u16 {
        const PARITY_ERROR_RESPONSE      = 1 << 0;
        const SERR                       = 1 << 1;
        const ISA                        = 1 << 2;
        const VGA                        = 1 << 3;
        const VGA_16BIT                  = 1 << 4;
        const MASTER_ABORT_MODE          = 1 << 5;
        const SECONDARY_BUS_RESET        = 1 << 6;
        const FAST_BACK_TO_BACK          = 1 << 7;
        const PRIMARY_DISCARD_TIMEOUT    = 1 << 8;
        const SECONDARY_DISCARD_TIMEOUT  = 1 << 9;
        const DISCARD_TIMER_STATUS       = 1 << 10;
        const DISCARD_TIMER_SERR         = 1 << 11;
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Bist(pub u8);

impl Bist {
    pub const START: u8 = 1 << 6;

    pub fn capable(self) -> bool { self.0 & (1 << 7) != 0 }

    pub fn running(self) -> bool { self.0 & Self::START != 0 }

    /// 0 means passed
    pub fn completion_code(self) -> u8 { self.0 & 0xF }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderLayout {
    Endpoint,
    Bridge,
    CardBus,
    Other(u8),
}

#[derive(Debug, Clone, Copy)]
pub struct HeaderType(pub u8);

impl HeaderType {
    pub fn multi_function(self) -> bool { self.0 & 0x80 != 0 }

    pub fn layout(self) -> HeaderLayout {
        match self.0 & 0x7F {
            0x00 => HeaderLayout::Endpoint,
            0x01 => HeaderLayout::Bridge,
            0x02 => HeaderLayout::CardBus,
            other => HeaderLayout::Other(other),
        }
    }

    /// where this layout keeps its capability pointer
    pub fn capabilities_pointer(self) -> Option<u16> {
        match self.layout() {
            HeaderLayout::Endpoint => Some(type0::CAPABILITIES),
            HeaderLayout::Bridge => Some(type1::CAPABILITIES),
            HeaderLayout::CardBus => Some(type2::CAPABILITIES),
            HeaderLayout::Other(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterruptPin {
    None,
    IntA,
    IntB,
    IntC,
    IntD,
    Reserved(u8),
}

impl From<u8> for InterruptPin {
    fn from(pin: u8) -> Self {
        match pin {
            0 => Self::None,
            1 => Self::IntA,
            2 => Self::IntB,
            3 => Self::IntC,
            4 => Self::IntD,
            other => Self::Reserved(other),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaseClass {
    Unclassified,
    MassStorage,
    Network,
    Display,
    Multimedia,
    Memory,
    Bridge,
    Communication,
    SystemPeripheral,
    Input,
    DockingStation,
    Processor,
    SerialBus,
    Wireless,
    IntelligentIo,
    SatelliteCommunication,
    Encryption,
    SignalProcessing,
    ProcessingAccelerator,
    NonEssentialInstrumentation,
    Coprocessor,
    Unassigned,
    Reserved(u8),
}

impl From<u8> for BaseClass {
    fn from(class: u8) -> Self {
        match class {
            0x00 => Self::Unclassified,
            0x01 => Self::MassStorage,
            0x02 => Self::Network,
            0x03 => Self::Display,
            0x04 => Self::Multimedia,
            0x05 => Self::Memory,
            0x06 => Self::Bridge,
            0x07 => Self::Communication,
            0x08 => Self::SystemPeripheral,
            0x09 => Self::Input,
            0x0A => Self::DockingStation,
            0x0B => Self::Processor,
            0x0C => Self::SerialBus,
            0x0D => Self::Wireless,
            0x0E => Self::IntelligentIo,
            0x0F => Self::SatelliteCommunication,
            0x10 => Self::Encryption,
            0x11 => Self::SignalProcessing,
            0x12 => Self::ProcessingAccelerator,
            0x13 => Self::NonEssentialInstrumentation,
            0x40 => Self::Coprocessor,
            0xFF => Self::Unassigned,
            other => Self::Reserved(other),
        }
    }
}

// ------------------------------------------------------------------------------------------
// BARs, expansion ROM and bridge windows
// ------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryBarType {
    Bits32,
    /// legacy: below 1 MiB
    Below1M,
    Bits64,
    Reserved,
}

/// one BAR register as read
#[derive(Debug, Clone, Copy)]
pub struct BarRegister(pub u32);

impl BarRegister {
    pub fn is_io(self) -> bool { self.0 & 1 != 0 }

    pub fn memory_type(self) -> MemoryBarType {
        match (self.0 >> 1) & 0b11 {
            0b00 => MemoryBarType::Bits32,
            0b01 => MemoryBarType::Below1M,
            0b10 => MemoryBarType::Bits64,
            _ => MemoryBarType::Reserved,
        }
    }

    pub fn prefetchable(self) -> bool { self.0 & (1 << 3) != 0 }

    pub fn memory_base(self) -> u32 { self.0 & !0xF }

    pub fn io_base(self) -> u32 { self.0 & !0x3 }
}

#[derive(Debug, Clone, Copy)]
pub struct ExpansionRom(pub u32);

impl ExpansionRom {
    pub const ENABLE: u32 = 1 << 0;

    pub fn enabled(self) -> bool { self.0 & Self::ENABLE != 0 }

    pub fn base(self) -> u32 { self.0 & !0x7FF }
}

#[derive(Debug, Clone, Copy)]
pub struct BridgeIoWindow(pub u8);

impl BridgeIoWindow {
    pub fn is_32bit(self) -> bool { self.0 & 0xF == 1 }

    /// address bits 15:12
    pub fn address_low(self) -> u32 { u32::from(self.0 & 0xF0) << 8 }
}

#[derive(Debug, Clone, Copy)]
pub struct BridgeMemoryWindow(pub u16);

impl BridgeMemoryWindow {
    pub fn is_64bit(self) -> bool { self.0 & 0xF == 1 }

    /// address bits 31:20
    pub fn address_low(self) -> u32 { u32::from(self.0 & 0xFFF0) << 16 }
}

// ------------------------------------------------------------------------------------------
// capability lists
// ------------------------------------------------------------------------------------------

pub const CAPABILITY_NEXT: u16 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PciCapability {
    Null,
    PowerManagement,
    Agp,
    VitalProductData,
    SlotIdentification,
    Msi,
    CompactPciHotSwap,
    PciX,
    HyperTransport,
    Vendor,
    DebugPort,
    CompactPciResourceControl,
    HotPlug,
    BridgeSubsystemVendorId,
    Agp8x,
    SecureDevice,
    PciExpress,
    Msix,
    SataConfig,
    AdvancedFeatures,
    EnhancedAllocation,
    FlatteningPortalBridge,
    Other(u8),
}

impl From<u8> for PciCapability {
    fn from(id: u8) -> Self {
        match id {
            0x00 => Self::Null,
            0x01 => Self::PowerManagement,
            0x02 => Self::Agp,
            0x03 => Self::VitalProductData,
            0x04 => Self::SlotIdentification,
            0x05 => Self::Msi,
            0x06 => Self::CompactPciHotSwap,
            0x07 => Self::PciX,
            0x08 => Self::HyperTransport,
            0x09 => Self::Vendor,
            0x0A => Self::DebugPort,
            0x0B => Self::CompactPciResourceControl,
            0x0C => Self::HotPlug,
            0x0D => Self::BridgeSubsystemVendorId,
            0x0E => Self::Agp8x,
            0x0F => Self::SecureDevice,
            0x10 => Self::PciExpress,
            0x11 => Self::Msix,
            0x12 => Self::SataConfig,
            0x13 => Self::AdvancedFeatures,
            0x14 => Self::EnhancedAllocation,
            0x15 => Self::FlatteningPortalBridge,
            other => Self::Other(other),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtendedPciCapability {
    Null,
    AdvancedErrorReporting,
    VirtualChannel,
    DeviceSerialNumber,
    PowerBudgeting,
    RootComplexLinkDeclaration,
    RootComplexInternalLinkControl,
    RootComplexEventCollectorAssociation,
    MultiFunctionVirtualChannel,
    VirtualChannelWithMfvc,
    RootComplexRegisterBlock,
    Vendor,
    ConfigurationAccessCorrelation,
    AccessControlServices,
    AlternativeRoutingId,
    AddressTranslationServices,
    SrIov,
    MrIov,
    Multicast,
    PageRequest,
    AmdReserved,
    ResizableBar,
    DynamicPowerAllocation,
    TphRequester,
    LatencyToleranceReporting,
    SecondaryPciExpress,
    ProtocolMultiplexing,
    ProcessAddressSpaceId,
    LnRequester,
    DownstreamPortContainment,
    L1PmSubstates,
    PrecisionTimeMeasurement,
    MPciExpress,
    FrsQueueing,
    ReadinessTimeReporting,
    DesignatedVendor,
    VfResizableBar,
    DataLinkFeature,
    PhysicalLayer16GT,
    LaneMargining,
    HierarchyId,
    EnclosureManagement,
    PhysicalLayer32GT,
    AlternateProtocol,
    SystemFirmwareIntermediary,
    ShadowFunctions,
    DataObjectExchange,
    Device3,
    IntegrityAndDataEncryption,
    PhysicalLayer64GT,
    FlitLogging,
    FlitPerformanceMeasurement,
    FlitErrorInjection,
    Other(u16),
}

impl From<u16> for ExtendedPciCapability {
    fn from(id: u16) -> Self {
        match id {
            0x0000 => Self::Null,
            0x0001 => Self::AdvancedErrorReporting,
            0x0002 => Self::VirtualChannel,
            0x0003 => Self::DeviceSerialNumber,
            0x0004 => Self::PowerBudgeting,
            0x0005 => Self::RootComplexLinkDeclaration,
            0x0006 => Self::RootComplexInternalLinkControl,
            0x0007 => Self::RootComplexEventCollectorAssociation,
            0x0008 => Self::MultiFunctionVirtualChannel,
            0x0009 => Self::VirtualChannelWithMfvc,
            0x000A => Self::RootComplexRegisterBlock,
            0x000B => Self::Vendor,
            0x000C => Self::ConfigurationAccessCorrelation,
            0x000D => Self::AccessControlServices,
            0x000E => Self::AlternativeRoutingId,
            0x000F => Self::AddressTranslationServices,
            0x0010 => Self::SrIov,
            0x0011 => Self::MrIov,
            0x0012 => Self::Multicast,
            0x0013 => Self::PageRequest,
            0x0014 => Self::AmdReserved,
            0x0015 => Self::ResizableBar,
            0x0016 => Self::DynamicPowerAllocation,
            0x0017 => Self::TphRequester,
            0x0018 => Self::LatencyToleranceReporting,
            0x0019 => Self::SecondaryPciExpress,
            0x001A => Self::ProtocolMultiplexing,
            0x001B => Self::ProcessAddressSpaceId,
            0x001C => Self::LnRequester,
            0x001D => Self::DownstreamPortContainment,
            0x001E => Self::L1PmSubstates,
            0x001F => Self::PrecisionTimeMeasurement,
            0x0020 => Self::MPciExpress,
            0x0021 => Self::FrsQueueing,
            0x0022 => Self::ReadinessTimeReporting,
            0x0023 => Self::DesignatedVendor,
            0x0024 => Self::VfResizableBar,
            0x0025 => Self::DataLinkFeature,
            0x0026 => Self::PhysicalLayer16GT,
            0x0027 => Self::LaneMargining,
            0x0028 => Self::HierarchyId,
            0x0029 => Self::EnclosureManagement,
            0x002A => Self::PhysicalLayer32GT,
            0x002B => Self::AlternateProtocol,
            0x002C => Self::SystemFirmwareIntermediary,
            0x002D => Self::ShadowFunctions,
            0x002E => Self::DataObjectExchange,
            0x002F => Self::Device3,
            0x0030 => Self::IntegrityAndDataEncryption,
            0x0031 => Self::PhysicalLayer64GT,
            0x0032 => Self::FlitLogging,
            0x0033 => Self::FlitPerformanceMeasurement,
            0x0034 => Self::FlitErrorInjection,
            other => Self::Other(other),
        }
    }
}

/// the 32-bit header every extended capability starts with
#[derive(Debug, Clone, Copy)]
pub struct ExtendedCapabilityHeader(pub u32);

impl ExtendedCapabilityHeader {
    pub fn id(self) -> ExtendedPciCapability { ExtendedPciCapability::from(self.0 as u16) }

    pub fn version(self) -> u8 { ((self.0 >> 16) & 0xF) as u8 }

    /// 0 ends the list
    pub fn next(self) -> u16 { ((self.0 >> 20) & 0xFFC) as u16 }
}

// ------------------------------------------------------------------------------------------
// Power Management
// ------------------------------------------------------------------------------------------

#[repr(u16)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerState {
    D0 = 0,
    D1 = 1,
    D2 = 2,
    D3Hot = 3,
}

bitflags! {
    pub struct PmeSupport: u16 {
        const D0     = 1 << 11;
        const D1     = 1 << 12;
        const D2     = 1 << 13;
        const D3_HOT  = 1 << 14;
        const D3_COLD = 1 << 15;
    }
}

/// power management capabilities, at the PM capability + 2
#[derive(Debug, Clone, Copy)]
pub struct PowerCapabilities(pub u16);

impl PowerCapabilities {
    pub const OFFSET: u16 = 2;

    pub fn version(self) -> u8 { (self.0 & 0b111) as u8 }

    pub fn pme_clock(self) -> bool { self.0 & (1 << 3) != 0 }

    pub fn immediate_readiness_on_d0(self) -> bool { self.0 & (1 << 4) != 0 }

    pub fn device_specific_init(self) -> bool { self.0 & (1 << 5) != 0 }

    /// 3.3Vaux current the function needs, in mA
    pub fn aux_current_ma(self) -> u16 { [0, 55, 100, 160, 220, 270, 320, 375][usize::from((self.0 >> 6) & 0b111)] }

    pub fn d1(self) -> bool { self.0 & (1 << 9) != 0 }

    pub fn d2(self) -> bool { self.0 & (1 << 10) != 0 }

    pub fn pme_support(self) -> PmeSupport { PmeSupport(self.0 & 0xF800) }
}

/// power management control/status, at the PM capability + 4
#[derive(Debug, Clone, Copy)]
pub struct PowerControl(pub u16);

impl PowerControl {
    pub const OFFSET: u16 = 4;
    pub const PME_ENABLE: u16 = 1 << 8;
    const STATE: u16 = 0b11;
    const NO_SOFT_RESET: u16 = 1 << 3;
    const PME_STATUS: u16 = 1 << 15; // write-1-to-clear

    pub fn state(self) -> PowerState {
        match self.0 & Self::STATE {
            0 => PowerState::D0,
            1 => PowerState::D1,
            2 => PowerState::D2,
            _ => PowerState::D3Hot,
        }
    }

    /// whether the device keeps its configuration across D3hot to D0
    pub fn no_soft_reset(self) -> bool { self.0 & Self::NO_SOFT_RESET != 0 }

    pub fn pme_enabled(self) -> bool { self.0 & Self::PME_ENABLE != 0 }

    pub fn data_select(self) -> u8 { ((self.0 >> 9) & 0xF) as u8 }

    pub fn data_scale(self) -> u8 { ((self.0 >> 13) & 0b11) as u8 }

    pub fn pme_status(self) -> bool { self.0 & Self::PME_STATUS != 0 }

    pub fn entering(self, state: PowerState) -> u16 { self.0 & !(Self::STATE | Self::PME_STATUS) | state as u16 }
}

/// PCI-to-PCI bridge support extensions, at the PM capability + 6
#[derive(Debug, Clone, Copy)]
pub struct PowerBridgeExtensions(pub u8);

impl PowerBridgeExtensions {
    pub const OFFSET: u16 = 6;

    pub fn b2_b3(self) -> bool { self.0 & (1 << 6) != 0 }

    pub fn bus_power_clock_control(self) -> bool { self.0 & (1 << 7) != 0 }
}

pub const POWER_DATA: u16 = 7;

// ------------------------------------------------------------------------------------------
// MSI
// ------------------------------------------------------------------------------------------

/// MSI message control, at the MSI capability + 2
#[derive(Debug, Clone, Copy)]
pub struct MsiControl(pub u16);

/// offsets of the MSI registers from the capability, which depend on the control flags
#[derive(Debug, Clone, Copy)]
pub struct MsiLayout {
    pub address_low: u16,
    pub address_high: Option<u16>,
    pub data: u16,
    pub extended_data: u16,
    pub mask: Option<u16>,
    pub pending: Option<u16>,
}

impl MsiControl {
    pub const OFFSET: u16 = 2;
    pub const ENABLE: u16 = 1 << 0;
    pub const EXTENDED_DATA_ENABLE: u16 = 1 << 10;
    const ENABLED_VECTORS: u16 = 0b111 << 4;

    pub fn enabled(self) -> bool { self.0 & Self::ENABLE != 0 }

    /// Multiple Message Capable: the vectors the device can use
    pub fn capable_vectors(self) -> u32 { 1 << ((self.0 >> 1) & 7) }

    /// Multiple Message Enable: the vectors the OS granted
    pub fn enabled_vectors(self) -> u32 { 1 << ((self.0 >> 4) & 7) }

    /// the value granting `log2` vectors (count = 1 << log2), keeping the other fields
    pub fn with_enabled_vectors(self, log2: u16) -> u16 { self.0 & !Self::ENABLED_VECTORS | (log2 & 7) << 4 }

    pub fn is_64bit(self) -> bool { self.0 & (1 << 7) != 0 }

    pub fn per_vector_masking(self) -> bool { self.0 & (1 << 8) != 0 }

    pub fn extended_data_capable(self) -> bool { self.0 & (1 << 9) != 0 }

    pub fn extended_data_enabled(self) -> bool { self.0 & Self::EXTENDED_DATA_ENABLE != 0 }

    pub fn layout(self) -> MsiLayout {
        let (address_high, data) = if self.is_64bit() { (Some(0x08), 0x0C) } else { (None, 0x08) };
        let (mask, pending) = if self.per_vector_masking() { (Some(data + 4), Some(data + 8)) } else { (None, None) };
        MsiLayout { address_low: 0x04, address_high, data, extended_data: data + 2, mask, pending }
    }

    /// bytes the capability spans
    pub fn capability_len(self) -> u16 {
        let layout = self.layout();
        layout.pending.map_or(layout.extended_data + 2, |pending| pending + 4)
    }
}

// ------------------------------------------------------------------------------------------
// MSI-X
// ------------------------------------------------------------------------------------------

/// MSI-X message control, at the MSI-X capability + 2
#[derive(Debug, Clone, Copy)]
pub struct MsixControl(pub u16);

impl MsixControl {
    pub const OFFSET: u16 = 2;
    pub const CAPABILITY_LEN: u16 = 12;
    const FUNCTION_MASK: u16 = 1 << 14;
    const ENABLE: u16 = 1 << 15;

    pub fn table_size(self) -> usize { (self.0 & 0x7FF) as usize + 1 }

    pub fn function_masked(self) -> bool { self.0 & Self::FUNCTION_MASK != 0 }

    pub fn enabled(self) -> bool { self.0 & Self::ENABLE != 0 }

    /// MSI-X on, function mask off
    pub fn enabling(self) -> u16 { (self.0 | Self::ENABLE) & !Self::FUNCTION_MASK }

    pub fn disabling(self) -> u16 { self.0 & !Self::ENABLE }

    pub fn masking(self) -> u16 { self.0 | Self::FUNCTION_MASK }
}

/// the table locator (cap + 4) or PBA locator (cap + 8): BAR index in bits 2:0, offset above
#[derive(Debug, Clone, Copy)]
pub struct MsixLocation(pub u32);

impl MsixLocation {
    pub const TABLE: u16 = 4;
    pub const PBA: u16 = 8;

    pub fn bar(self) -> usize { (self.0 & 7) as usize }

    pub fn offset(self) -> usize { (self.0 & !7) as usize }
}

/// one MSI-X table entry, in the device's BAR
pub mod msix_entry {
    pub const LEN: usize = 16;
    pub const ADDRESS_LOW: usize = 0;
    pub const ADDRESS_HIGH: usize = 4;
    pub const DATA: usize = 8;
    pub const VECTOR_CONTROL: usize = 12;
    /// in VECTOR_CONTROL
    pub const MASKED: u32 = 1 << 0;
}

// ------------------------------------------------------------------------------------------
// PCI Express capability
// ------------------------------------------------------------------------------------------

/// the length of a version 2 PCIe capability structure
pub const PCIE_CAPABILITY_LEN: u16 = 0x3C;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PciePortType {
    Endpoint,
    LegacyEndpoint,
    RootPort,
    UpstreamPort,
    DownstreamPort,
    PcieToPciBridge,
    PciToPcieBridge,
    RootComplexEndpoint,
    RootComplexEventCollector,
    Other(u8),
}

/// PCIe capabilities, at the PCIe capability + 2
#[derive(Debug, Clone, Copy)]
pub struct PcieFlags(pub u16);

impl PcieFlags {
    pub const OFFSET: u16 = 0x02;

    pub fn version(self) -> u8 { (self.0 & 0xF) as u8 }

    pub fn port_type(self) -> PciePortType {
        match ((self.0 >> 4) & 0xF) as u8 {
            0x0 => PciePortType::Endpoint,
            0x1 => PciePortType::LegacyEndpoint,
            0x4 => PciePortType::RootPort,
            0x5 => PciePortType::UpstreamPort,
            0x6 => PciePortType::DownstreamPort,
            0x7 => PciePortType::PcieToPciBridge,
            0x8 => PciePortType::PciToPcieBridge,
            0x9 => PciePortType::RootComplexEndpoint,
            0xA => PciePortType::RootComplexEventCollector,
            other => PciePortType::Other(other),
        }
    }

    pub fn slot_implemented(self) -> bool { self.0 & (1 << 8) != 0 }

    /// the MSI/MSI-X vector this capability's own events use
    pub fn interrupt_message(self) -> u8 { ((self.0 >> 9) & 0x1F) as u8 }
}

/// max payload size and max read request size share this encoding
#[repr(u16)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PayloadSize {
    B128 = 0,
    B256 = 1,
    B512 = 2,
    B1024 = 3,
    B2048 = 4,
    B4096 = 5,
}

impl PayloadSize {
    fn from_field(bits: u16) -> Option<Self> {
        Some(match bits & 0b111 {
            0 => Self::B128,
            1 => Self::B256,
            2 => Self::B512,
            3 => Self::B1024,
            4 => Self::B2048,
            5 => Self::B4096,
            _ => return None,
        })
    }

    pub fn bytes(self) -> usize { 128 << self as usize }
}

/// device capabilities, at the PCIe capability + 4
#[derive(Debug, Clone, Copy)]
pub struct PcieDeviceCapabilities(pub u32);

impl PcieDeviceCapabilities {
    pub const OFFSET: u16 = 0x04;

    pub fn max_payload(self) -> Option<PayloadSize> { PayloadSize::from_field(self.0 as u16) }

    pub fn phantom_functions(self) -> u8 { ((self.0 >> 3) & 0b11) as u8 }

    pub fn extended_tag(self) -> bool { self.0 & (1 << 5) != 0 }

    pub fn l0s_acceptable_latency(self) -> u8 { ((self.0 >> 6) & 0b111) as u8 }

    pub fn l1_acceptable_latency(self) -> u8 { ((self.0 >> 9) & 0b111) as u8 }

    pub fn role_based_error_reporting(self) -> bool { self.0 & (1 << 15) != 0 }

    pub fn err_cor_subclass(self) -> bool { self.0 & (1 << 16) != 0 }

    /// captured slot power limit, in milliwatts
    pub fn slot_power_limit_mw(self) -> u32 { ((self.0 >> 18) & 0xFF) * [1000, 100, 10, 1][((self.0 >> 26) & 0b11) as usize] }

    pub fn flr(self) -> bool { self.0 & (1 << 28) != 0 }
}

/// device control, at the PCIe capability + 8
#[derive(Debug, Clone, Copy)]
pub struct PcieDeviceControl(pub u16);

impl PcieDeviceControl {
    pub const OFFSET: u16 = 0x08;
    pub const CORRECTABLE_ERROR_REPORTING: u16 = 1 << 0;
    pub const NON_FATAL_ERROR_REPORTING: u16 = 1 << 1;
    pub const FATAL_ERROR_REPORTING: u16 = 1 << 2;
    pub const UNSUPPORTED_REQUEST_REPORTING: u16 = 1 << 3;
    pub const RELAXED_ORDERING: u16 = 1 << 4;
    pub const EXTENDED_TAG: u16 = 1 << 8;
    pub const PHANTOM_FUNCTIONS: u16 = 1 << 9;
    pub const AUX_POWER_PM: u16 = 1 << 10;
    pub const NO_SNOOP: u16 = 1 << 11;
    /// endpoints: Initiate FLR. Bridges: Bridge Configuration Retry Enable
    pub const INITIATE_FLR: u16 = 1 << Self::INITIATE_FLR_BIT;
    pub const INITIATE_FLR_BIT: u16 = 15;
    const MAX_PAYLOAD: u16 = 0b111 << 5;
    const MAX_READ_REQUEST: u16 = 0b111 << 12;

    pub fn max_payload(self) -> Option<PayloadSize> { PayloadSize::from_field(self.0 >> 5) }

    pub fn with_max_payload(self, size: PayloadSize) -> u16 { self.0 & !Self::MAX_PAYLOAD | (size as u16) << 5 }

    pub fn max_read_request(self) -> Option<PayloadSize> { PayloadSize::from_field(self.0 >> 12) }

    pub fn with_max_read_request(self, size: PayloadSize) -> u16 { self.0 & !Self::MAX_READ_REQUEST | (size as u16) << 12 }
}

bitflags! {
    /// device status, at the PCIe capability + 0xA
    pub struct PcieDeviceStatus: u16 {
        const CORRECTABLE_ERROR         = 1 << 0;
        const NON_FATAL_ERROR           = 1 << 1;
        const FATAL_ERROR               = 1 << 2;
        const UNSUPPORTED_REQUEST       = 1 << 3;
        const AUX_POWER                 = 1 << 4;
        const TRANSACTIONS_PENDING      = 1 << 5;
        const EMERGENCY_POWER_REDUCTION = 1 << 6;
    }
}

impl PcieDeviceStatus {
    pub const OFFSET: u16 = 0x0A;
    pub const WRITE_1_TO_CLEAR: Self = Self(
        Self::CORRECTABLE_ERROR.0 |
            Self::NON_FATAL_ERROR.0 |
            Self::FATAL_ERROR.0 |
            Self::UNSUPPORTED_REQUEST.0 |
            Self::EMERGENCY_POWER_REDUCTION.0,
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkSpeed {
    Gt2_5,
    Gt5,
    Gt8,
    Gt16,
    Gt32,
    Gt64,
    Other(u8),
}

impl LinkSpeed {
    fn from_field(bits: u32) -> Self {
        match bits & 0xF {
            1 => Self::Gt2_5,
            2 => Self::Gt5,
            3 => Self::Gt8,
            4 => Self::Gt16,
            5 => Self::Gt32,
            6 => Self::Gt64,
            other => Self::Other(other as u8),
        }
    }
}

bitflags! {
    pub struct Aspm: u8 {
        const L0S = 1 << 0;
        const L1  = 1 << 1;
    }
}

/// link capabilities, at the PCIe capability + 0xC
#[derive(Debug, Clone, Copy)]
pub struct PcieLinkCapabilities(pub u32);

impl PcieLinkCapabilities {
    pub const OFFSET: u16 = 0x0C;

    pub fn max_speed(self) -> LinkSpeed { LinkSpeed::from_field(self.0) }

    pub fn max_width(self) -> u8 { ((self.0 >> 4) & 0x3F) as u8 }

    pub fn aspm_support(self) -> Aspm { Aspm(((self.0 >> 10) & 0b11) as u8) }

    pub fn l0s_exit_latency(self) -> u8 { ((self.0 >> 12) & 0b111) as u8 }

    pub fn l1_exit_latency(self) -> u8 { ((self.0 >> 15) & 0b111) as u8 }

    pub fn clock_power_management(self) -> bool { self.0 & (1 << 18) != 0 }

    pub fn surprise_down_reporting(self) -> bool { self.0 & (1 << 19) != 0 }

    pub fn link_active_reporting(self) -> bool { self.0 & (1 << 20) != 0 }

    pub fn bandwidth_notification(self) -> bool { self.0 & (1 << 21) != 0 }

    pub fn aspm_optionality_compliance(self) -> bool { self.0 & (1 << 22) != 0 }

    pub fn port_number(self) -> u8 { (self.0 >> 24) as u8 }
}

/// link control, at the PCIe capability + 0x10
#[derive(Debug, Clone, Copy)]
pub struct PcieLinkControl(pub u16);

impl PcieLinkControl {
    pub const OFFSET: u16 = 0x10;
    pub const READ_COMPLETION_BOUNDARY_128: u16 = 1 << 3;
    pub const LINK_DISABLE: u16 = 1 << 4;
    pub const RETRAIN_LINK: u16 = 1 << 5;
    pub const COMMON_CLOCK: u16 = 1 << 6;
    pub const EXTENDED_SYNCH: u16 = 1 << 7;
    pub const CLOCK_POWER_MANAGEMENT: u16 = 1 << 8;
    pub const HARDWARE_AUTONOMOUS_WIDTH_DISABLE: u16 = 1 << 9;
    pub const BANDWIDTH_MANAGEMENT_INTERRUPT: u16 = 1 << 10;
    pub const AUTONOMOUS_BANDWIDTH_INTERRUPT: u16 = 1 << 11;
    const ASPM: u16 = 0b11;

    pub fn aspm(self) -> Aspm { Aspm((self.0 & Self::ASPM) as u8) }

    pub fn with_aspm(self, aspm: Aspm) -> u16 { self.0 & !Self::ASPM | u16::from(aspm.0) }

    pub fn drs_signaling(self) -> u8 { ((self.0 >> 14) & 0b11) as u8 }
}

/// link status, at the PCIe capability + 0x12
#[derive(Debug, Clone, Copy)]
pub struct PcieLinkStatus(pub u16);

impl PcieLinkStatus {
    pub const OFFSET: u16 = 0x12;
    pub const LINK_TRAINING: u16 = 1 << 11;
    pub const SLOT_CLOCK: u16 = 1 << 12;
    pub const LINK_ACTIVE: u16 = 1 << 13;
    /// write-1-to-clear
    pub const BANDWIDTH_MANAGEMENT: u16 = 1 << 14;
    /// write-1-to-clear
    pub const AUTONOMOUS_BANDWIDTH: u16 = 1 << 15;

    pub fn current_speed(self) -> LinkSpeed { LinkSpeed::from_field(u32::from(self.0)) }

    pub fn negotiated_width(self) -> u8 { ((self.0 >> 4) & 0x3F) as u8 }
}

/// attention and power indicator states
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndicatorState {
    Reserved,
    On,
    Blink,
    Off,
}

impl IndicatorState {
    fn from_field(bits: u16) -> Self {
        match bits & 0b11 {
            1 => Self::On,
            2 => Self::Blink,
            3 => Self::Off,
            _ => Self::Reserved,
        }
    }
}

/// slot capabilities, at the PCIe capability + 0x14
#[derive(Debug, Clone, Copy)]
pub struct PcieSlotCapabilities(pub u32);

impl PcieSlotCapabilities {
    pub const OFFSET: u16 = 0x14;

    pub fn attention_button(self) -> bool { self.0 & (1 << 0) != 0 }

    pub fn power_controller(self) -> bool { self.0 & (1 << 1) != 0 }

    pub fn mrl_sensor(self) -> bool { self.0 & (1 << 2) != 0 }

    pub fn attention_indicator(self) -> bool { self.0 & (1 << 3) != 0 }

    pub fn power_indicator(self) -> bool { self.0 & (1 << 4) != 0 }

    pub fn hot_plug_surprise(self) -> bool { self.0 & (1 << 5) != 0 }

    pub fn hot_plug_capable(self) -> bool { self.0 & (1 << 6) != 0 }

    pub fn slot_power_limit_mw(self) -> u32 { ((self.0 >> 7) & 0xFF) * [1000, 100, 10, 1][((self.0 >> 15) & 0b11) as usize] }

    pub fn electromechanical_interlock(self) -> bool { self.0 & (1 << 17) != 0 }

    pub fn no_command_completed(self) -> bool { self.0 & (1 << 18) != 0 }

    pub fn physical_slot_number(self) -> u16 { (self.0 >> 19) as u16 }
}

/// slot control, at the PCIe capability + 0x18
#[derive(Debug, Clone, Copy)]
pub struct PcieSlotControl(pub u16);

impl PcieSlotControl {
    pub const OFFSET: u16 = 0x18;
    pub const ATTENTION_BUTTON_ENABLE: u16 = 1 << 0;
    pub const POWER_FAULT_ENABLE: u16 = 1 << 1;
    pub const MRL_SENSOR_ENABLE: u16 = 1 << 2;
    pub const PRESENCE_DETECT_ENABLE: u16 = 1 << 3;
    pub const COMMAND_COMPLETED_ENABLE: u16 = 1 << 4;
    pub const HOT_PLUG_INTERRUPT_ENABLE: u16 = 1 << 5;
    /// 1 = power off
    pub const POWER_CONTROLLER: u16 = 1 << 10;
    pub const ELECTROMECHANICAL_INTERLOCK: u16 = 1 << 11;
    pub const LINK_STATE_CHANGED_ENABLE: u16 = 1 << 12;
    pub const AUTO_SLOT_POWER_LIMIT_DISABLE: u16 = 1 << 13;

    pub fn attention_indicator(self) -> IndicatorState { IndicatorState::from_field(self.0 >> 6) }

    pub fn power_indicator(self) -> IndicatorState { IndicatorState::from_field(self.0 >> 8) }
}

bitflags! {
    /// slot status, at the PCIe capability + 0x1A
    pub struct PcieSlotStatus: u16 {
        const ATTENTION_BUTTON_PRESSED = 1 << 0;
        const POWER_FAULT              = 1 << 1;
        const MRL_SENSOR_CHANGED       = 1 << 2;
        const PRESENCE_DETECT_CHANGED  = 1 << 3;
        const COMMAND_COMPLETED        = 1 << 4;
        const MRL_SENSOR_OPEN          = 1 << 5;
        const PRESENCE_DETECTED        = 1 << 6;
        const INTERLOCK_ENGAGED        = 1 << 7;
        const LINK_STATE_CHANGED       = 1 << 8;
    }
}

impl PcieSlotStatus {
    pub const OFFSET: u16 = 0x1A;
    pub const WRITE_1_TO_CLEAR: Self = Self(
        Self::ATTENTION_BUTTON_PRESSED.0 |
            Self::POWER_FAULT.0 |
            Self::MRL_SENSOR_CHANGED.0 |
            Self::PRESENCE_DETECT_CHANGED.0 |
            Self::COMMAND_COMPLETED.0 |
            Self::LINK_STATE_CHANGED.0,
    );
}

bitflags! {
    /// root control, at the PCIe capability + 0x1C
    pub struct PcieRootControl: u16 {
        const SERR_ON_CORRECTABLE   = 1 << 0;
        const SERR_ON_NON_FATAL     = 1 << 1;
        const SERR_ON_FATAL         = 1 << 2;
        const PME_INTERRUPT         = 1 << 3;
        const CRS_SOFTWARE_VISIBLE  = 1 << 4;
    }
}

impl PcieRootControl {
    pub const OFFSET: u16 = 0x1C;
}

bitflags! {
    /// root capabilities, at the PCIe capability + 0x1E
    pub struct PcieRootCapabilities: u16 {
        const CRS_SOFTWARE_VISIBILITY = 1 << 0;
    }
}

impl PcieRootCapabilities {
    pub const OFFSET: u16 = 0x1E;
}

/// root status, at the PCIe capability + 0x20
#[derive(Debug, Clone, Copy)]
pub struct PcieRootStatus(pub u32);

impl PcieRootStatus {
    pub const OFFSET: u16 = 0x20;
    /// write-1-to-clear
    pub const PME_STATUS: u32 = 1 << 16;
    pub const PME_PENDING: u32 = 1 << 17;

    pub fn pme_requester(self) -> u16 { self.0 as u16 }
}

/// device capabilities 2, at the PCIe capability + 0x24
#[derive(Debug, Clone, Copy)]
pub struct PcieDeviceCapabilities2(pub u32);

impl PcieDeviceCapabilities2 {
    pub const OFFSET: u16 = 0x24;

    pub fn completion_timeout_ranges(self) -> u8 { (self.0 & 0xF) as u8 }

    pub fn completion_timeout_disable(self) -> bool { self.0 & (1 << 4) != 0 }

    pub fn ari_forwarding(self) -> bool { self.0 & (1 << 5) != 0 }

    pub fn atomic_routing(self) -> bool { self.0 & (1 << 6) != 0 }

    pub fn atomic_completer_32(self) -> bool { self.0 & (1 << 7) != 0 }

    pub fn atomic_completer_64(self) -> bool { self.0 & (1 << 8) != 0 }

    pub fn atomic_completer_cas_128(self) -> bool { self.0 & (1 << 9) != 0 }

    pub fn no_relaxed_ordering_passing(self) -> bool { self.0 & (1 << 10) != 0 }

    pub fn ltr(self) -> bool { self.0 & (1 << 11) != 0 }

    pub fn tph_completer(self) -> u8 { ((self.0 >> 12) & 0b11) as u8 }

    pub fn ten_bit_tag_completer(self) -> bool { self.0 & (1 << 16) != 0 }

    pub fn ten_bit_tag_requester(self) -> bool { self.0 & (1 << 17) != 0 }

    pub fn obff(self) -> u8 { ((self.0 >> 18) & 0b11) as u8 }

    pub fn extended_fmt(self) -> bool { self.0 & (1 << 20) != 0 }

    pub fn end_end_tlp_prefix(self) -> bool { self.0 & (1 << 21) != 0 }

    pub fn max_end_end_tlp_prefixes(self) -> u8 { ((self.0 >> 22) & 0b11) as u8 }

    pub fn emergency_power_reduction(self) -> u8 { ((self.0 >> 24) & 0b11) as u8 }

    pub fn emergency_power_reduction_init_required(self) -> bool { self.0 & (1 << 26) != 0 }

    pub fn frs(self) -> bool { self.0 & (1 << 31) != 0 }
}

/// device control 2, at the PCIe capability + 0x28
#[derive(Debug, Clone, Copy)]
pub struct PcieDeviceControl2(pub u16);

impl PcieDeviceControl2 {
    pub const OFFSET: u16 = 0x28;
    pub const COMPLETION_TIMEOUT_DISABLE: u16 = 1 << 4;
    pub const ARI_FORWARDING: u16 = 1 << 5;
    pub const ATOMIC_REQUESTER: u16 = 1 << 6;
    pub const ATOMIC_EGRESS_BLOCKING: u16 = 1 << 7;
    pub const IDO_REQUEST: u16 = 1 << 8;
    pub const IDO_COMPLETION: u16 = 1 << 9;
    pub const LTR: u16 = 1 << 10;
    pub const EMERGENCY_POWER_REDUCTION_REQUEST: u16 = 1 << 11;
    pub const TEN_BIT_TAG_REQUESTER: u16 = 1 << 12;
    pub const END_END_TLP_PREFIX_BLOCKING: u16 = 1 << 15;

    pub fn completion_timeout(self) -> u8 { (self.0 & 0xF) as u8 }

    pub fn obff(self) -> u8 { ((self.0 >> 13) & 0b11) as u8 }
}

/// device status 2, at the PCIe capability + 0x2A: reserved in PCIe 6
pub const PCIE_DEVICE_STATUS_2: u16 = 0x2A;

/// link capabilities 2, at the PCIe capability + 0x2C
#[derive(Debug, Clone, Copy)]
pub struct PcieLinkCapabilities2(pub u32);

impl PcieLinkCapabilities2 {
    pub const OFFSET: u16 = 0x2C;

    /// bit n set: speed n+1 (LinkSpeed's encoding) is supported
    pub fn supported_speeds(self) -> u8 { ((self.0 >> 1) & 0x7F) as u8 }

    pub fn crosslink(self) -> bool { self.0 & (1 << 8) != 0 }

    pub fn lower_skp_generation_speeds(self) -> u8 { ((self.0 >> 9) & 0x7F) as u8 }

    pub fn lower_skp_reception_speeds(self) -> u8 { ((self.0 >> 16) & 0x7F) as u8 }

    pub fn retimer_presence_detect(self) -> bool { self.0 & (1 << 23) != 0 }

    pub fn two_retimers_presence_detect(self) -> bool { self.0 & (1 << 24) != 0 }

    pub fn drs(self) -> bool { self.0 & (1 << 31) != 0 }
}

/// link control 2, at the PCIe capability + 0x30
#[derive(Debug, Clone, Copy)]
pub struct PcieLinkControl2(pub u16);

impl PcieLinkControl2 {
    pub const OFFSET: u16 = 0x30;
    pub const ENTER_COMPLIANCE: u16 = 1 << 4;
    pub const HARDWARE_AUTONOMOUS_SPEED_DISABLE: u16 = 1 << 5;
    pub const SELECTABLE_DE_EMPHASIS: u16 = 1 << 6;
    pub const ENTER_MODIFIED_COMPLIANCE: u16 = 1 << 10;
    pub const COMPLIANCE_SOS: u16 = 1 << 11;
    const TARGET_SPEED: u16 = 0xF;

    pub fn target_speed(self) -> LinkSpeed { LinkSpeed::from_field(u32::from(self.0)) }

    /// `speed` in LinkSpeed's encoding (1 = 2.5 GT/s ...)
    pub fn with_target_speed(self, speed: u8) -> u16 { self.0 & !Self::TARGET_SPEED | u16::from(speed & 0xF) }

    pub fn transmit_margin(self) -> u8 { ((self.0 >> 7) & 0b111) as u8 }

    pub fn compliance_preset(self) -> u8 { ((self.0 >> 12) & 0xF) as u8 }
}

/// link status 2, at the PCIe capability + 0x32
#[derive(Debug, Clone, Copy)]
pub struct PcieLinkStatus2(pub u16);

impl PcieLinkStatus2 {
    pub const OFFSET: u16 = 0x32;
    pub const DE_EMPHASIS_3_5DB: u16 = 1 << 0;
    pub const EQUALIZATION_COMPLETE: u16 = 1 << 1;
    pub const EQUALIZATION_PHASE_1: u16 = 1 << 2;
    pub const EQUALIZATION_PHASE_2: u16 = 1 << 3;
    pub const EQUALIZATION_PHASE_3: u16 = 1 << 4;
    /// write-1-to-clear
    pub const EQUALIZATION_REQUEST: u16 = 1 << 5;
    pub const RETIMER_DETECTED: u16 = 1 << 6;
    pub const TWO_RETIMERS_DETECTED: u16 = 1 << 7;
    /// write-1-to-clear
    pub const DRS_MESSAGE_RECEIVED: u16 = 1 << 15;

    pub fn crosslink_resolution(self) -> u8 { ((self.0 >> 8) & 0b11) as u8 }

    pub fn downstream_presence(self) -> u8 { ((self.0 >> 12) & 0b111) as u8 }
}

/// slot capabilities 2, at the PCIe capability + 0x34
#[derive(Debug, Clone, Copy)]
pub struct PcieSlotCapabilities2(pub u32);

impl PcieSlotCapabilities2 {
    pub const OFFSET: u16 = 0x34;

    pub fn in_band_presence_detect_disable(self) -> bool { self.0 & (1 << 0) != 0 }
}

/// slot control 2, at the PCIe capability + 0x38
#[derive(Debug, Clone, Copy)]
pub struct PcieSlotControl2(pub u16);

impl PcieSlotControl2 {
    pub const OFFSET: u16 = 0x38;
    pub const IN_BAND_PRESENCE_DETECT_DISABLE: u16 = 1 << 0;
}

/// slot status 2, at the PCIe capability + 0x3A: reserved in PCIe 6
pub const PCIE_SLOT_STATUS_2: u16 = 0x3A;

// ------------------------------------------------------------------------------------------
// SR-IOV (extended)
// ------------------------------------------------------------------------------------------

/// offsets from the SR-IOV extended capability
pub mod sriov {
    pub const CAPABILITIES: u16 = 0x04;
    pub const CONTROL: u16 = 0x08;
    pub const STATUS: u16 = 0x0A;
    pub const INITIAL_VFS: u16 = 0x0C;
    pub const TOTAL_VFS: u16 = 0x0E;
    pub const NUM_VFS: u16 = 0x10;
    pub const FUNCTION_DEPENDENCY_LINK: u16 = 0x12;
    pub const FIRST_VF_OFFSET: u16 = 0x14;
    pub const VF_STRIDE: u16 = 0x16;
    pub const VF_DEVICE_ID: u16 = 0x1A;
    pub const SUPPORTED_PAGE_SIZES: u16 = 0x1C;
    pub const SYSTEM_PAGE_SIZE: u16 = 0x20;
    pub const VF_BAR0: u16 = 0x24;
    pub const VF_MIGRATION_STATE: u16 = 0x3C;
    pub const LEN: u16 = 0x40;
}

bitflags! {
    pub struct SrIovCapabilities: u32 {
        const VF_MIGRATION          = 1 << 0;
        const ARI_CAPABLE_HIERARCHY_PRESERVED = 1 << 1;
        const VF_10BIT_TAG_REQUESTER = 1 << 2;
    }
}

bitflags! {
    pub struct SrIovControl: u16 {
        const VF_ENABLE                = 1 << 0;
        const VF_MIGRATION_ENABLE      = 1 << 1;
        const VF_MIGRATION_INTERRUPT   = 1 << 2;
        const VF_MEMORY_SPACE          = 1 << 3;
        const ARI_CAPABLE_HIERARCHY    = 1 << 4;
        const VF_10BIT_TAG_REQUESTER   = 1 << 5;
    }
}

bitflags! {
    pub struct SrIovStatus: u16 {
        /// write-1-to-clear
        const VF_MIGRATION = 1 << 0;
    }
}

// ------------------------------------------------------------------------------------------
// Resizable BAR
// ------------------------------------------------------------------------------------------

/// one resizable BAR's capability register, at +4 + 8n
#[derive(Debug, Clone, Copy)]
pub struct ResizableBarCapability(pub u32);

impl ResizableBarCapability {
    pub const FIRST: u16 = 0x04;
    pub const ENTRY_LEN: u16 = 8;

    /// bit n set: a BAR size of 1 MiB << n is supported (n = 0..27, up to 128 TiB)
    pub fn supported_sizes(self) -> u32 { self.0 >> 4 }
}

/// one resizable BAR's control register, at +8 + 8n
#[derive(Debug, Clone, Copy)]
pub struct ResizableBarControl(pub u32);

impl ResizableBarControl {
    pub const FIRST: u16 = 0x08;
    const SIZE: u32 = 0x3F << 8;

    /// which BAR register this entry resizes
    pub fn bar(self) -> usize { (self.0 & 0b111) as usize }

    /// how many entries the capability has; valid in the first control register only
    pub fn count(self) -> u16 { ((self.0 >> 5) & 0b111) as u16 }

    /// current size as log2(MiB)
    pub fn size(self) -> u8 { ((self.0 >> 8) & 0x3F) as u8 }

    pub fn with_size(self, log2_mib: u8) -> u32 { self.0 & !Self::SIZE | u32::from(log2_mib & 0x3F) << 8 }

    /// bytes the capability spans
    pub fn capability_len(self) -> u16 { ResizableBarCapability::FIRST + ResizableBarCapability::ENTRY_LEN * self.count() }
}
