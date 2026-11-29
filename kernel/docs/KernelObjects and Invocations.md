# KernelObjects and Invocations

Vespertine presents all kernel resources as invokable objects. A file, process, socket endpoint, mempool etc. all expose different operations through the same interface. To use one, a process supplies a **handle** identifying the object and an **invocation** describing what to do with it. The same FileOp::Read operation can read bytes from an ext2 file or a socket. The object behind the handle determines what 'read' means.

The objects implement the KernelObject trait. The main entry point is: 

```rust 
async fn invoke(
    &self,
    invocation: Invocation,
    calling_rights: AccessRights,
    ctx: InvokeContext<'_>,
) -> Result<usize, InvocationError>;
```

The trait also implements other hooks for various mechanisms that some objects might implement while others might not. A directory can expose a `KernelDirectory` interface for child lookup and mutation. A waitable object can report signals and register wakers for changes. 

Each process has a handle table, keyed by `HandleID`, with each entry containing an `Arc<dyn KernelObject>` and an `AccessRights` mask. The object holds the resource's state, and the handle entry says what the holder can do with the resource. Several entries can reference the same object with different rights. Duplicating a handle creates a new entry with the same object reference and a rights mask that must fit within the original rights mask. Closing the handle removes that entry and releases its reference. Other handles and invocations can still keep the object alive.

On syscall entry, the kernel copies and decodes the invocation, then looks up the handle in the calling process's table. It checks that the handle grants rights required by the operation, clones the object reference, and drops the table lock before calling `invoke`. The object receives the handle's full rights mask and can apply further checks.

`InvokeContext` tells an object whether the request’s buffer addresses refer to userspace or kernel memory. It can also carry the calling thread’s termination token. A handler can use ctx.wait(future) to make a wait interruptible at a point where it can safely unwind.
