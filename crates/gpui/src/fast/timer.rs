//! [`BackgroundExecutor::timer`] without a trip through the background pool.
//!
//! Upstream spawns the scheduler's timer future on the background executor
//! to make a [`Task`] of it: the pool polls it once to register its waker,
//! and again when the timer fires, to wake whoever awaits the task. Both
//! polls are a dispatch to a worker thread for a future that does nothing but
//! wait on a oneshot. Here the future is polled where it is woken instead,
//! first on the thread that makes the timer and then on the dispatcher's
//! timer thread, as it fires or is dropped. The oneshot stays, so a timer
//! whose runnable a dispatcher drops unrun still resolves.

use std::{panic::Location, time::Duration};

use async_task::Runnable;
use scheduler::{Instant, RunnableMeta, SpawnTime, Task};

use crate::BackgroundExecutor;

/// A task that completes after `duration`. Under the test scheduler the
/// timer is spawned on the background executor as upstream does, so that
/// tests keep their deterministic order.
#[track_caller]
pub(crate) fn timer(executor: &BackgroundExecutor, duration: Duration) -> Task<()> {
    if duration.is_zero() {
        return Task::ready(());
    }
    let timer = executor.inner.scheduler().timer(duration);
    if executor.is_test() {
        return executor.spawn(timer);
    }
    let (runnable, task) = async_task::Builder::new()
        .metadata(RunnableMeta {
            location: Location::caller(),
            spawned: SpawnTime(Instant::now()),
        })
        .spawn(
            move |_| timer,
            |runnable: Runnable<RunnableMeta>| {
                runnable.run();
            },
        );
    runnable.schedule();
    Task::from_async_task(task)
}
