# Namespace, mounts, and permissions

Vespertine's filesystem namespace is a tree of named kernel objects. Directories implement `KernelDirectory` to look up children. A child can be an ext2 file, another directory, a device, or a service. Resolving a path gives the caller a handle to the object at that path. 
### Resolving a path
The native library invokes `DirectoryOp::Resolve` on the process's root handle and passes its working directory handle as the starting point for relative paths. Absolute paths start at the supplied root. Eventually scoped namespaces for userspace apps similar to plan9 are planned, which this system fully supports.
### Mounts
A mount pairs a covered directory object with a mounted root directory object. The mount table is global and keyed by object identity. When lookup reaches a covered directory, the resolver follows the mount to its root. The mounted root takes the covered directory's place in that path, so `..` from that location leads back to the parent of the mount point. 

At boot, the kernel mounts ext2 at `/` and then mounts in-memory directories at /Devices and /System/Services. This allows for objects such as the framebuffer and the process manager to live in the same namespace as files on disk. 
### Permissions
For Resolve, the rights available at each step are the intersection of the rights on the root handle user for the invocation, and the filesystem rights the current user has on the object being checked. The resolver requires `TRAVERSE` on each directory it looks up a child in. At the final object, it checks all the rights the caller requested. On success, the returned handle carries exactly those requested rights. 
