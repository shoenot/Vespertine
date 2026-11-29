# System Calls 

Each system call has a number and up to two logical arguments. Calls that return report a status code, where 0 means success. The result is defined only on success.

| Syscall Number | Call                 | First Argument                            | Second Argument                            | Result on success         |
| -------------- | -------------------- | ----------------------------------------- | ------------------------------------------ | ------------------------- |
| 0              | Invoke an object     | Target Handle ID                          | Userspace address to the Invocation packet | Operation specific result |
| 1              | Close a handle       | Target Handle ID                          | --                                         | 0                         |
| 2              | Exit current thread  | 32-bit exit code                          | --                                         | Does not return           |
| 3              | Yield current thread | --                                        | --                                         | 0                         |
| 4              | Wait on a futex      | Address of a 4-byte aligned userspace u32 | Expected u32 value                         | 0                         |
| 5              | Wake futex waiter    | Address of a 4-byte aligned userspace u32 | Max number of waiters to create            | 0                         |
Futexes are scoped to the calling process. A futex wait returns immediately if the word differs from the expected value. A futex wake's result is always zero on success, including when it wakes with no threads. 

## Invocation Packets
The `invoke` syscall takes the target handle separately from the request. The kernel copies a **136 byte, little endian packet** from the address passed in the second argument, and then decodes it. The packet structure is detailed below.

| Byte offset | Size      | Value                                                            |
| ----------- | --------- | ---------------------------------------------------------------- |
| 0           | 4 bytes   | Invocation family tag (u32)                                      |
| 4           | 4 bytes   | Padding                                                          |
| 8           | 4 bytes   | Operation tag (u32)                                              |
| 12          | 4 bytes   | Padding                                                          |
| 16          | 120 bytes | Operation specific arguments (See ABI documentation for details) |
As an example, here is what a file read would look like:

| Byte offset | Type | Value                       |
| ----------- | ---- | --------------------------- |
| 0           | u32  | 4 (Invocation::File)        |
| 8           | u32  | 0 (FileOp::Read)            |
| 16          | u64  | File offset                 |
| 24          | u64  | Destination buffer address  |
| 32          | u64  | Max number of bytes to read |
## Architecture Specifics
The architecture specific syscall details are provided in tables below.
### x86_64

| Value           | x86_64 Register |
| --------------- | --------------- |
| Syscall number  | RAX             |
| First argument  | RDI             |
| Second argument | RSI             |
| Returned status | RAX             |
| Success result  | RDX             |
