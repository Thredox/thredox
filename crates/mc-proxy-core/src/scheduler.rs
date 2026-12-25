use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

/// Identifies the owner of a scheduled task so tasks can be cancelled selectively per plugin.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub enum TaskOwner {
    /// Core proxy infrastructure task unaffected by plugin unload or reload cycles.
    #[default]
    Core,
    /// Task owned by a specific WASM plugin identified by its resolved plugin ID.
    Plugin(String),
}

impl TaskOwner {
    /// Returns the owning plugin ID when this owner is `TaskOwner::Plugin`.
    pub fn plugin_id(&self) -> Option<&str> {
        match self {
            Self::Core => None,
            Self::Plugin(id) => Some(id.as_str()),
        }
    }
}

impl From<&str> for TaskOwner {
    fn from(id: &str) -> Self {
        Self::Plugin(id.to_owned())
    }
}

impl From<String> for TaskOwner {
    fn from(id: String) -> Self {
        Self::Plugin(id)
    }
}

/// Handle to a scheduled task allowing inspection and cancellation.
#[derive(Clone, Debug)]
pub struct TaskHandle {
    owner: TaskOwner,
    cancelled: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
}

impl TaskHandle {
    /// Returns the owner tag assigned to this scheduled task.
    pub fn owner(&self) -> &TaskOwner {
        &self.owner
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.cancel_notify.notify_waiters();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn is_active(&self) -> bool {
        !self.cancelled.load(Ordering::SeqCst) && !self.finished.load(Ordering::SeqCst)
    }
}

struct FinishGuard(Arc<AtomicBool>);

impl Drop for FinishGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Builder for constructing and scheduling delayed or repeating asynchronous tasks.
pub struct TaskBuilder<F> {
    delay: Option<Duration>,
    repeat: Option<Duration>,
    owner: TaskOwner,
    task: F,
}

impl<F> TaskBuilder<F> {
    pub fn new(task: F) -> Self {
        Self {
            delay: None,
            repeat: None,
            owner: TaskOwner::Core,
            task,
        }
    }

    /// Sets the initial delay before the first execution of the task.
    pub fn delay(mut self, delay: Duration) -> Self {
        self.delay = Some(delay);
        self
    }

    /// Sets the recurring interval between successive executions of the task.
    pub fn repeat(mut self, repeat: Duration) -> Self {
        self.repeat = Some(repeat);
        self
    }

    /// Sets the task owner used for scoped cancellation (defaults to `TaskOwner::Core`).
    pub fn owner(mut self, owner: impl Into<TaskOwner>) -> Self {
        self.owner = owner.into();
        self
    }
}

/// Asynchronous task scheduler with ownership-tracked task handles.
#[derive(Clone, Default)]
pub struct Scheduler {
    active_tasks: Arc<Mutex<Vec<TaskHandle>>>,
}

impl Scheduler {
    pub fn new() -> Self {
        Self {
            active_tasks: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Begins building an asynchronous task for execution.
    pub fn build_task<F, Fut>(task: F) -> TaskBuilder<F>
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        TaskBuilder::new(task)
    }

    fn register_handle(&self, handle: TaskHandle) -> TaskHandle {
        let mut list = self.active_tasks.lock().unwrap_or_else(|e| e.into_inner());
        list.retain(TaskHandle::is_active);
        list.push(handle.clone());
        handle
    }

    fn cancel_matching(&self, predicate: impl Fn(&TaskOwner) -> bool) -> usize {
        let mut list = self.active_tasks.lock().unwrap_or_else(|e| e.into_inner());
        let mut cancelled_count = 0usize;
        list.retain(|handle| {
            if predicate(&handle.owner) {
                if handle.is_active() {
                    cancelled_count += 1;
                }
                handle.cancel();
                false
            } else {
                handle.is_active()
            }
        });
        cancelled_count
    }

    /// Spawns a tracked task and returns a cancellable `TaskHandle`.
    pub async fn spawn<F, Fut>(&self, builder: TaskBuilder<F>) -> TaskHandle
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.schedule_tracked(builder)
    }

    /// Spawns a tracked task synchronously and returns a cancellable `TaskHandle`.
    pub fn schedule_tracked<F, Fut>(&self, builder: TaskBuilder<F>) -> TaskHandle
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let handle = builder.schedule();
        self.register_handle(handle)
    }

    /// Schedules a one-shot task owned by `TaskOwner::Core`.
    pub fn schedule<F, Fut>(&self, delay: Duration, task: F) -> TaskHandle
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.schedule_for_owner(TaskOwner::Core, delay, task)
    }

    /// Schedules a repeating task owned by `TaskOwner::Core`.
    pub fn schedule_repeating<F, Fut>(
        &self,
        delay: Duration,
        repeat: Duration,
        task: F,
    ) -> TaskHandle
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.schedule_repeating_for_owner(TaskOwner::Core, delay, repeat, task)
    }

    /// Schedules a one-shot task attributed to `owner`.
    pub fn schedule_for_owner<F, Fut>(
        &self,
        owner: impl Into<TaskOwner>,
        delay: Duration,
        task: F,
    ) -> TaskHandle
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let builder = Self::build_task(task).delay(delay).owner(owner);
        self.schedule_tracked(builder)
    }

    /// Schedules a repeating task attributed to `owner`.
    pub fn schedule_repeating_for_owner<F, Fut>(
        &self,
        owner: impl Into<TaskOwner>,
        delay: Duration,
        repeat: Duration,
        task: F,
    ) -> TaskHandle
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let builder = Self::build_task(task)
            .delay(delay)
            .repeat(repeat)
            .owner(owner);
        self.schedule_tracked(builder)
    }

    /// Cancels all active tasks belonging to plugin `owner` without touching other tasks.
    pub fn cancel_by_owner_sync(&self, owner: &str) -> usize {
        self.cancel_matching(|o| o.plugin_id() == Some(owner))
    }

    /// Cancels all active tasks belonging to plugin `owner`, returning how many were cancelled.
    pub async fn cancel_by_owner(&self, owner: &str) -> usize {
        self.cancel_by_owner_sync(owner)
    }

    /// Cancels all plugin-owned tasks synchronously while preserving `TaskOwner::Core` tasks.
    pub fn cancel_all_plugin_tasks_sync(&self) -> usize {
        self.cancel_matching(|o| matches!(o, TaskOwner::Plugin(_)))
    }

    /// Cancels all plugin-owned tasks while preserving `TaskOwner::Core` tasks.
    pub async fn cancel_all_plugin_tasks(&self) -> usize {
        self.cancel_all_plugin_tasks_sync()
    }

    /// Cancels all active tasks scheduled through this scheduler instance (used on proxy shutdown).
    pub async fn cancel_all(&self) {
        let _ = self.cancel_matching(|_| true);
    }

    /// Returns the number of currently active, non-cancelled scheduled tasks.
    pub fn active_count_sync(&self) -> usize {
        let mut list = self.active_tasks.lock().unwrap_or_else(|e| e.into_inner());
        list.retain(TaskHandle::is_active);
        list.len()
    }

    /// Returns the number of currently active tasks belonging to `owner`.
    pub fn active_count_for_owner(&self, owner: &TaskOwner) -> usize {
        let mut list = self.active_tasks.lock().unwrap_or_else(|e| e.into_inner());
        list.retain(TaskHandle::is_active);
        list.iter().filter(|h| &h.owner == owner).count()
    }
}

async fn wait_or_cancelled<F: Future>(
    fut: F,
    cancelled: &AtomicBool,
    cancel_notify: &Notify,
) -> bool {
    let notified = cancel_notify.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    if cancelled.load(Ordering::SeqCst) {
        return true;
    }
    tokio::select! {
        biased;
        _ = &mut notified => true,
        _ = fut => cancelled.load(Ordering::SeqCst),
    }
}

impl<F, Fut> TaskBuilder<F>
where
    F: Fn() -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    /// Spawns the task onto the Tokio runtime and returns a cancellable `TaskHandle`.
    pub fn schedule(self) -> TaskHandle {
        let cancelled = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let cancel_notify = Arc::new(Notify::new());
        let handle = TaskHandle {
            owner: self.owner,
            cancelled: cancelled.clone(),
            finished: finished.clone(),
            cancel_notify: cancel_notify.clone(),
        };

        let delay = self.delay;
        let repeat = self.repeat;
        let task = Arc::new(self.task);

        tokio::spawn(async move {
            let _finish_guard = FinishGuard(finished);
            if let Some(d) = delay {
                if wait_or_cancelled(tokio::time::sleep(d), &cancelled, &cancel_notify).await {
                    return;
                }
            }
            if cancelled.load(Ordering::SeqCst) {
                return;
            }

            if let Some(interval) = repeat {
                let mut ticker = tokio::time::interval(interval);
                // Consume the immediate first tick of interval since initial delay already ran.
                ticker.tick().await;
                loop {
                    if cancelled.load(Ordering::SeqCst) {
                        break;
                    }
                    task().await;
                    if cancelled.load(Ordering::SeqCst)
                        || wait_or_cancelled(ticker.tick(), &cancelled, &cancel_notify).await
                    {
                        break;
                    }
                }
            } else {
                task().await;
            }
        });

        handle
    }
}
