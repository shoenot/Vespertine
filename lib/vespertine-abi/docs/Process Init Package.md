# ProcessInitPackage

The kernel places a `ProcessInitPackage` on the new process's initial user stack. It contains the startup handles, named capability grants, and command line args. An ELF runtime can locate it through the AT_VESPERTINE_INITPKG auxiliary-vector entry (0x6fff_0001). The entry's value is the package's address inside the new process. The package is 88 bytes total, and 8-byte aligned.

| Byte Offset | Field                              | Meaning                                                                                                                                             |
| ----------- | ---------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------- |
| 0           | root_handle                        | HandleID 0, the namespace root                                                                                                                      |
| 8           | self_handle                        | HandleID 1, referring to the process itself                                                                                                         |
| 16          | source_handle                      | HandleID 2, the input source, when supplied                                                                                                         |
| 24          | sink_handle                        | HandleID 3, the output sink, when supplied                                                                                                          |
| 32          | memory_pool_handle                 | HandleID 4, the default memory pool                                                                                                                 |
| 40          | cwd_handle                         | HandleID 5, the initial working directory                                                                                                           |
| 48, 56      | capabilities_ptr, capabilities_len | Address and element count of the `CapabilityGrant` array. Each entry associates a `CapabilityID` with a handle in the child and its granted rights. |
| 64, 72      | argc, argv                         | Argument count and address of the null-terminated pointer array. Each argument is a NUL-terminated byte string.                                     |
| 80          | envp                               | Reserved for environment variables. Not currently implemented.                                                                                      |
