# Memory Management

## Model
Address -> VMA (describes the range and what access it permits)-> VMO (supplies the backing pages) -> PTE (tells the cpu where a particular virtual page currently points) -> 
Physical Address.

Physical frames are 4 KiB blocks, but the PMM is capable of allocating 2 MiB huge pages, which are currently unimplemented at the higher levels. Virtual address is calculated via a direct map offset, HHDM in the case of x86 for now. 

```rust
Frame4K::allocate() -> // allocates a frame
Frame4K::allocate_zeroed() -> // allocates a zeroed frame
Frame4K::phys() -> physical addr
Frame4K::virt() -> virt addr
```

A Page Table Entry (PTE) identifies the physical page that a virtual address points to and also controls access via hardware flags. When a process first touches a page, the CPU page-faults if the translation hasn't been installed yet. The `VirtMemManager` then looks up the addr in the process's VMA tree and checks whether the VMA permits the access. If allowed, it asks the backing object for the page, installs a 4 KiB translation, and lets the instruction retry. 
## VirtMemManager
Manages one process's address space via a range map. There are two ways to create a mapping:

```rust
VirtMemManager::reserve() -> // rounds up the requested range length, searches for an aligned gap starting at USER_DYNAMIC_BASE, and inserts a VMA. 
VirtMemManager::map_at() -> // takes an explicit address and a MapBehavior. RequireVacant inserts into an empty range, while ReplaceContained replaces a range inside an existing VMA and removes any installed translations in the replaced portion. 
```

A Virtual Memory Area (VMA) describes a contiguous range in one address space. It records the current permissions, the permission ceiling, the page size (4kb for now) and any backing object and offset. A VMA can reserve addresses for later use.
## VMO
A Virtual Memory Object (VMO) describes the memory that a mapping can draw from. The VMM asks the backing object for a page by byte offset. Two mappings that refer to the same backing object and offset can reach the same physical frame even if their virt addrs and permissions differ. 

Types of VMOs:
- `Anonymous`: fixed logical size and allocates zeroed frames as pages are requested.
- `Device`: provides physical addrs from an existing device mapping
- `FileVmo`: file page cache. Private file mappings copy file data into anonymous backing.

Cloning the range of an anonymous VMO creates a separate anonymous object from the caller's default pool, and copies the already allocated pages in that range. 

Closing a VMO handle leaves existing mappings alive because their VMAs also hold references to the backing. Unmapping removes the translation and releases the mapping's frame reference after a TLB shootdown completes. If a handle or another VMA still keeps the anonymous backing alive, it retains its allocated pages and pool charge. The charge is released when the backing is dropped, and each physical frame only returns to the allocator when the last reference goes away. 
