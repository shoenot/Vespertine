# Vespertine

Vespertine is an experimental operating system being developed to explore the 
possibilities of a capability based, object-oriented operating system. The end 
goal is to provide modern semantics that allow for an ergonomic user experience, 
with proper permissions management, sandboxing, and all that jazz.  
   
A core idea is to avoid 'stringly typed' semantics wherever possible, and as such
the native `dusk` shell is fully typed/object oriented, being able to emit and
pipe objects between applications. The number of types supported currently are
minimal, but will grow with future development.  
    
As far as application compatibility goes, Vespertine should be a first-class 
POSIX-ish source target. The eventual goal is to support unpatched BSD source code, 
and maybe some GNU/Linux. A number of apps have been ported already and can be found at
[vespertine-ports](https://github.com/shoenot/vespertine-ports). They all build against 
[mlibc](https://github.com/shoenot/mlibc) on the 'vespertine' branch and are all untouched
source files. Binary compatibility is neither planned nor something I really care to support.
  
The kernel is hybrid in nature. Drivers currently all run in ring 0, but the 
plan is to move everything except the performance critical drivers into userspace 
eventually. The ABI and everything is still very volatile so the documentation is sparse.
If there is anything you'd like clarified please feel free to ask!

## Compiling and running
Vespertine uses a custom xtask build system for building/staging/running everything.
Commands and their descriptions are provided below. If you want to build/use mlibc and/or the ports,
please also clone [vespertine-ports](https://github.com/shoenot/vespertine-ports) and 
[mlibc](https://github.com/shoenot/mlibc) as necesssary. mlibc should be on the 'vespertine' branch. 
Then please define VESPERTINE_PORTS_DIR and VESPERTINE_MLIBC_DIR in xtask. 

```bash
# builds the kernel and native userland, stages ext2 disk image, and creates the bootable iso
cargo x prep

# boots the existing iso and disk in QEMU. Defaults to KVM, two vCPUs and 2 GiB of RAM
# use --smp and --mem to change those settings. --debug starts paused with a GDB stub 
# and writes interrupt logs to qemu_idt.log
cargo x run

# builds the kernel and native userland
# pass --kernel or --userland or --ports to build just those units 
# or -p <package> to build just one package
cargo x build

# builds mlibc and installs its headers and libraries onto assets/disk
cargo x mlibc 

# builds mlibc, zlib, and ncurses, then packages the available ports
cargo x ports

# rebuilds native userland and replaces the ext2 partition with an updated one 
# this is also how you put newly built ports onto the disk image
cargo x update-disk

# builds the kernel and packages it into the iso. pass --diagnostics to enable boot diagnostic tests
cargo x iso

# builds and runs the kernel diagnostics and the vtest tests in QEMU with 1 and 4 vCPUs
# per-run serial logs saved at target/build/diagnostics/
cargo x diagnostics

# lists commands or shows help for an individual command 
cargo x --help 
cargo x <command> --help
```

## Documentation 

### Kernel

- [Initialization flow](kernel/docs/Initialization%20flow.md)
- [Memory management](kernel/docs/Memory%20Management.md)
- [Scheduler](kernel/docs/Scheduler.md)
- [Kernel objects and invocations](kernel/docs/KernelObjects%20and%20Invocations.md)
- [Namespace, mounts, and permissions](kernel/docs/Namespace%2C%20mounts%2C%20and%20permissions.md)
- [Process and thread lifecycle](kernel/docs/Process%20and%20Thread%20lifecycle.md)

### ABI

- [System calls](lib/vespertine-abi/docs/System%20Calls.md)
- [Process initialization package](lib/vespertine-abi/docs/Process%20Init%20Package.md)
- rustdoc ABI reference can be generated with `cargo doc --no-deps -p vespertine-abi`

### Runtime and Standard Library 

*Coming soon!*

## Credits
Managarm team: for providing [mlibc](https://github.com/managarm/mlibc), which acts as Vespertine's primary POSIX compatibility layer 

## Third-Party Licenses

This project includes third-party assets subject to their own license terms:

### Linux Console Fonts (.psf)
* **Author:** Copyright © 2004–24, John Zaitseff.
* **License:** GNU General Public License (GPL) version 3.0 or later.
* **Source:** Distributed as part of the Linux Console Fonts package.

As the font package does not ship with a standalone license file, the author's official distribution terms are reproduced below:

> "The Linux Console Fonts package is free software that is distributed under the terms of the GNU General Public License. You can redistribute it and/or modify it under the terms of that License as published by the Free Software Foundation, either version 3 or (at your option) any later version. This font package is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE."

The full text of the GNU General Public License v3.0 can be found online at: https://www.gnu.org/licenses/gpl-3.0.txt
