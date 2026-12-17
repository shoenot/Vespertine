use common::once::KernelOnceCell as OnceCell;
use limine::mp::{
    MpGotoFunction,
    MpInfo,
};
use limine::request::{
    FramebufferRequest,
    HhdmRequest,
    MemmapRequest,
    ModulesRequest,
    MpRequest,
    RsdpRequest,
};
use limine::{
    BaseRevision,
    RequestsEndMarker,
    RequestsStartMarker,
};

use crate::cpu::CpuLocalPtr;
use crate::x86_64::boot::{
    ApplicationProcessor,
    ApplicationProcessorEntry,
    BootFramebuffer,
    BootMemoryKind,
    BootMemoryRegion,
};
use crate::x86_64::platform::acpi::rsdp::Rsdp;

const MAX_BOOT_REGIONS: usize = 256;

struct BootSnapshot {
    regions: [BootMemoryRegion; MAX_BOOT_REGIONS],
    region_count: usize,
    direct_map_offset: usize,
    rsdp: Rsdp,
    framebuffer: Option<BootFramebuffer>,
    modules: Option<(&'static [u8], &'static [u8])>,
}

static SNAPSHOT: OnceCell<BootSnapshot> = OnceCell::new();

fn snapshot() -> &'static BootSnapshot { SNAPSHOT.get().expect("boot info read before hal::boot::capture") }

#[used]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".requests")]
pub static BASE_REVISION: BaseRevision = BaseRevision::with_revision(6 as u64);

#[used]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".requests")]
pub static FRAMEBUFFER_REQUEST: FramebufferRequest = FramebufferRequest::new();

#[used]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".requests")]
pub static MEMMAP_REQUEST: MemmapRequest = MemmapRequest::new();

#[used]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".requests")]
pub static HHDM_REQUEST: HhdmRequest = HhdmRequest::new();

#[used]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".requests")]
pub static RSDP_REQUEST: RsdpRequest = RsdpRequest::new();

#[used]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".requests")]
pub static MP_REQUEST: MpRequest = MpRequest::new(1);

#[used]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".requests")]
pub static MODULE_REQUEST: ModulesRequest = ModulesRequest::new();

#[used]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".requests_start")]
static _START_MARKER: RequestsStartMarker = RequestsStartMarker::new();

#[used]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".requests_end")]
static _END_MARKER: RequestsEndMarker = RequestsEndMarker::new();

static APPLICATION_PROCESSOR_ENTRY: OnceCell<ApplicationProcessorEntry> = OnceCell::new();

pub fn check() -> bool { BASE_REVISION.is_supported() }

pub fn direct_map_offset() -> usize { snapshot().direct_map_offset }

pub fn acpi_rsdp_addr() -> Rsdp { snapshot().rsdp }

extern "C" fn ap_trampoline(mp_info: &MpInfo) -> ! {
    let cpu_local = mp_info.extra_argument() as CpuLocalPtr;
    let entry = APPLICATION_PROCESSOR_ENTRY.get().expect("application processor entry was not installed");
    entry(cpu_local)
}

pub(crate) fn for_each_ap(mut f: impl FnMut(ApplicationProcessor)) {
    let mp_response = MP_REQUEST.response().expect("failed to get MP response from bootloader");
    let bsp_id = mp_response.bsp_lapic_id;
    for core in mp_response.cpus() {
        if core.lapic_id == bsp_id {
            continue;
        }
        f(ApplicationProcessor { hardware_id: core.lapic_id as usize });
    }
}

pub(crate) fn start_ap(processor: ApplicationProcessor, entry: ApplicationProcessorEntry, cpu_local: CpuLocalPtr) {
    APPLICATION_PROCESSOR_ENTRY.get_or_init(|| entry);
    let mp_response = MP_REQUEST.response().expect("failed to get MP response from bootloader");
    for core in mp_response.cpus() {
        if core.lapic_id as usize == processor.hardware_id {
            let trampoline = ap_trampoline as MpGotoFunction;
            core.bootstrap(trampoline, cpu_local as u64);
            return;
        }
    }
    panic!("failed to find application processor with hardware id {}", processor.hardware_id);
}

pub fn framebuffer() -> Option<BootFramebuffer> { snapshot().framebuffer }

fn read_framebuffer(direct_map_offset: usize) -> Option<BootFramebuffer> {
    let fb_response = FRAMEBUFFER_REQUEST.response()?;
    let fb = *fb_response.framebuffers().first()?;

    let virtual_address = fb.address() as usize;
    let physical_address = virtual_address - direct_map_offset;

    Some(BootFramebuffer {
        virtual_address,
        physical_address,
        width: fb.width as usize,
        height: fb.height as usize,
        pitch: fb.pitch as usize,
        bpp: fb.bpp as usize,
    })
}

fn convert_memory_kind(kind: u64) -> BootMemoryKind {
    match kind {
        limine::memmap::MEMMAP_USABLE => BootMemoryKind::Usable,
        limine::memmap::MEMMAP_BOOTLOADER_RECLAIMABLE => BootMemoryKind::BootloaderReclaimable,
        limine::memmap::MEMMAP_EXECUTABLE_AND_MODULES => BootMemoryKind::ExecutableAndModules,
        limine::memmap::MEMMAP_RESERVED => BootMemoryKind::Reserved,
        _ => BootMemoryKind::Other,
    }
}

pub fn for_each_memory_region(mut f: impl FnMut(BootMemoryRegion)) {
    for &region in &snapshot().regions[..snapshot().region_count] {
        f(region);
    }
}

fn boot_modules() -> Option<(&'static [u8], &'static [u8])> {
    let response = MODULE_REQUEST.response()?;
    let [dawn, config] = response.modules() else { return None };
    Some((dawn.data(), config.data()))
}

pub fn initrd() -> Option<&'static [u8]> {
    snapshot().modules.map(|(dawn, _)| dawn)
}

pub fn volume_boot_record() -> Option<&'static [u8]> {
    let (_, record) = snapshot().modules.expect("could not get boot volume record from bootloader");
    (record.len() == 20 && record.starts_with(b"VBR1")).then_some(record)
}

pub fn capture() {
    SNAPSHOT.get_or_init(|| {
        let entries = MEMMAP_REQUEST.response().expect("failed to get memory map from bootloader").entries();
        assert!(entries.len() <= MAX_BOOT_REGIONS, "boot memory map has {} regions", entries.len());
        let mut regions = [BootMemoryRegion { base: 0, length: 0, kind: BootMemoryKind::Other }; MAX_BOOT_REGIONS];
        for (slot, entry) in regions.iter_mut().zip(entries) {
            *slot = BootMemoryRegion { base: entry.base, length: entry.length, kind: convert_memory_kind(entry.type_) };
        }
        let rsdp_ptr = RSDP_REQUEST.response().expect("failed to get RSDP address from bootloader").address as usize;
        let hhdm = HHDM_REQUEST.response().expect("failed to get direct map offset from bootloader").offset as usize;
        BootSnapshot {
            regions,
            region_count: entries.len(),
            direct_map_offset: hhdm,
            rsdp: Rsdp::get(rsdp_ptr),
            framebuffer: read_framebuffer(hhdm),
            modules: boot_modules(),
        }
    });
}
