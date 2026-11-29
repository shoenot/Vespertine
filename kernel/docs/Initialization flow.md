# Boot initialization steps

1. Start logging
2. Initialize the physical allocator, and set aside a 2 MiB block for bootstrap allocations
3. Initialize the interrupt and platform hardware
4. Create the kernel process
5. Start the BSP's scheduler and timer daemon
6. Bring remaining CPUs online
7. Enumerate PCI, initialize the block device driver and register the block device
8. Set realtime clock
9. Configure PS2 keyboard IRQ
10. Enable interrupts and hand off to the kernel initializer thread
11. Start reaper thread
12. Create PS2 Keyboard socket pair
13. Start executor thread, which runs the rest of initialization
14. Mount the root partition at `/`
15. Mount in memory directories and publish kernel devices and services
16. Start `Hesper`(init) as the system user and hand off 
