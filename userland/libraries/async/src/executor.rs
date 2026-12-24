use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::rc::Rc;
use alloc::sync::Arc;
use alloc::task::Wake;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::future::Future;
use core::pin::Pin;
use core::sync::atomic::{
    AtomicBool,
    Ordering,
};
use core::task::{
    Context,
    Waker,
};

use vstd::StdResult;
use vstd::sync::RwLock;
use vstd::time::get_monotonic_time;
use vsys::NO_DEADLINE;

use crate::reactor::Reactor;
use crate::time::Timers;

type ReadyQueue = RwLock<VecDeque<usize>>;

struct TaskWaker {
    id: usize,
    scheduled: AtomicBool,
    ready: Arc<ReadyQueue>,
}

impl Wake for TaskWaker {
    fn wake(self: Arc<Self>) { self.wake_by_ref() }

    fn wake_by_ref(self: &Arc<Self>) {
        if !self.scheduled.swap(true, Ordering::AcqRel) {
            self.ready.write().push_back(self.id);
        }
    }
}

struct Task {
    /// none while the executor is polling it
    future: Option<Pin<Box<dyn Future<Output = ()>>>>,
    state: Arc<TaskWaker>,
    waker: Waker,
}

pub(crate) struct Inner {
    tasks: RefCell<Vec<Option<Task>>>,
    free: RefCell<Vec<usize>>,
    ready: Arc<ReadyQueue>,
    pub(crate) reactor: Reactor,
    pub(crate) timers: Timers,
}

impl Inner {
    /// pops in its own function so the lock guard is gone before the task runs and wakes itself
    fn next_ready(&self) -> Option<usize> { self.ready.write().pop_front() }

    fn run(&self, id: usize) {
        let (mut future, waker) = {
            let mut tasks = self.tasks.borrow_mut();
            let Some(Some(task)) = tasks.get_mut(id) else { return };
            let Some(future) = task.future.take() else { return };
            task.state.scheduled.store(false, Ordering::Release);
            (future, task.waker.clone())
        };

        let done = future.as_mut().poll(&mut Context::from_waker(&waker)).is_ready();

        let mut tasks = self.tasks.borrow_mut();
        if done {
            tasks[id] = None;
            self.free.borrow_mut().push(id);
        } else if let Some(task) = tasks[id].as_mut() {
            task.future = Some(future);
        }
    }
}

#[derive(Clone)]
pub struct Handle {
    pub(crate) inner: Rc<Inner>,
}

impl Handle {
    pub fn spawn(&self, future: impl Future<Output = ()> + 'static) {
        let inner = &self.inner;
        let reused = inner.free.borrow_mut().pop();
        let id = reused.unwrap_or_else(|| {
            let mut tasks = inner.tasks.borrow_mut();
            tasks.push(None);
            tasks.len() - 1
        });
        let state = Arc::new(TaskWaker { id, scheduled: AtomicBool::new(true), ready: Arc::clone(&inner.ready) });
        let waker = Waker::from(Arc::clone(&state));
        inner.tasks.borrow_mut()[id] = Some(Task { future: Some(Box::pin(future)), state, waker });
        inner.ready.write().push_back(id);
    }
}

pub struct Runtime {
    handle: Handle,
}

impl Runtime {
    pub fn new(capacity: usize) -> StdResult<Self> {
        let inner = Inner {
            tasks: RefCell::new(Vec::new()),
            free: RefCell::new(Vec::new()),
            ready: Arc::new(RwLock::new(VecDeque::new())),
            reactor: Reactor::new(capacity)?,
            timers: Timers::new(),
        };
        Ok(Self { handle: Handle { inner: Rc::new(inner) } })
    }

    pub fn handle(&self) -> &Handle { &self.handle }

    pub fn block_on<T: 'static>(&self, future: impl Future<Output = T> + 'static) -> StdResult<T> {
        let output = Rc::new(RefCell::new(None));
        let slot = Rc::clone(&output);
        self.handle.spawn(async move { *slot.borrow_mut() = Some(future.await) });

        let inner = &self.handle.inner;
        loop {
            while let Some(id) = inner.next_ready() {
                inner.run(id);
                if let Some(value) = output.borrow_mut().take() {
                    return Ok(value);
                }
            }
            if inner.timers.fire(get_monotonic_time()? as u64) {
                continue;
            }
            let deadline = inner.timers.next_deadline().unwrap_or(NO_DEADLINE);
            inner.reactor.wait(deadline)?;
        }
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        let tasks = core::mem::take(&mut *self.handle.inner.tasks.borrow_mut());
        drop(tasks);
    }
}
