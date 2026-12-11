//! Vsync-paced, demand-driven frames for the Android loops.
//!
//! Both loops — [`jni::run_event_loop`](super::jni::run_event_loop) over
//! `android-activity` and the [`host`](super::host) render thread — used to
//! call [`AndroidWindow::request_frame`](super::window::AndroidWindow::request_frame)
//! on every iteration and pace themselves with a sleep, leaving the frame rate
//! to the swapchain: with `Mailbox` presentation a scrolling window was drawn
//! as fast as the CPU could lay it out, most of those frames were dropped by
//! the compositor, and an idle window still cost a wakeup every 500 µs.
//!
//! Now the loop draws only when GPUI asked for a frame *and* a vsync has
//! passed since:
//!
//! 1. GPUI raises demand through `PlatformWindow::frame_waker` /
//!    `schedule_frame` (both forwarded here by `AndroidPlatformWindow`), a
//!    surface swap or a resume raise it through [`resume`], and software
//!    keyboard input raises it from the UI thread through [`wake`].
//! 2. The first demand since the last frame asks the vsync thread to post
//!    one `AChoreographer` frame callback. When it fires, the vsync thread
//!    marks a frame due and wakes the loop's `ALooper`.
//! 3. The loop takes the due frame with [`take_frame`] and ticks GPUI once.
//!    A frame that left the window dirty (an animation, a fling) re-raises
//!    demand from inside the tick, which posts the next callback.
//!
//! Between frames the loop blocks on the looper for as long as
//! [`poll_timeout`] allows; input and lifecycle commands reach the looper
//! through their own file descriptors and main-thread tasks wake it with
//! `ALooper_wake`, so nothing is missed while it sleeps.
//!
//! The choreographer lives on its own thread rather than the loop's looper
//! because `android-activity` treats every looper source it did not register
//! as an error (`Spurious ALOOPER_POLL_CALLBACK`, logged on each delivery —
//! at 60 Hz that is a logcat flood); a plain `ALooper_wake` is the one signal
//! it accepts silently. The hop costs a few microseconds per frame.
//!
//! A host whose touches reach GPUI through the Java UI thread (the
//! [`host`](super::host) render thread) can opt into [`use_host_vsync`]: frame
//! requests then ask the activity's `Choreographer` for a frame callback,
//! which runs after that vsync's batched input was handed over, and the
//! callback reports back through [`host_vsync`]. With the separate vsync
//! thread, a touch and the vsync of the same frame raced to the loop, so
//! frames alternately saw no new touch and two of them during a pan.
//!
//! The pacing itself lives in the platform-neutral, unit-tested
//! [`FramePacer`]; this module is the thread-local instance plus the vsync
//! thread and `ALooper` glue around it. Without a choreographer (no looper
//! available to the vsync thread) the pacer spaces frames by a 60 Hz clock.

use std::{
    cell::{Cell, RefCell},
    ptr,
    sync::{
        atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering},
        mpsc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

use gpui::FrameRequestSource;

use crate::frame_pacer::FramePacer;

/// Longest the loop blocks with nothing due; a missed wakeup costs at most
/// this much latency instead of a frozen app.
const IDLE_POLL_CAP: Duration = Duration::from_secs(1);

/// Default refresh interval before the display mode reports the real refresh
/// period (60 Hz).
const DEFAULT_REFRESH_INTERVAL_NS: u64 = 16_666_667;

/// Current display refresh interval in nanoseconds, updated from the Android
/// `Display.Mode` on window init, resume, and configuration changes so
/// 60 / 90 / 120 / 144 Hz and ARR all pace accurately.
static LIVE_REFRESH_INTERVAL_NS: AtomicU64 = AtomicU64::new(DEFAULT_REFRESH_INTERVAL_NS);

/// Wall-clock `Instant` captured when the most recent `AChoreographer` vsync
/// callback fired, before waking the main looper.
static LAST_VSYNC_AT: Mutex<Option<Instant>> = Mutex::new(None);

thread_local! {
    /// The loop thread's pacer, installed by [`install`].
    static PACER: RefCell<Option<FramePacer>> = const { RefCell::new(None) };

    /// `gpuiRequestVsync`, with the activity generation whose class it was
    /// looked up on.
    static REQUEST_VSYNC: Cell<Option<(u64, jni::objects::JMethodID)>> = const { Cell::new(None) };
}

/// The loop thread's `ALooper`, for [`wake`] from other threads.
static MAIN_LOOPER: AtomicPtr<ndk_sys::ALooper> = AtomicPtr::new(ptr::null_mut());

/// The vsync thread's `ALooper`; null while it has no choreographer.
static VSYNC_LOOPER: AtomicPtr<ndk_sys::ALooper> = AtomicPtr::new(ptr::null_mut());

/// The vsync thread, spawned once per process; `true` if it found a
/// choreographer.
static VSYNC_THREAD: OnceLock<bool> = OnceLock::new();


/// Frame requests go to the activity's `Choreographer` instead of the vsync
/// thread (see [`use_host_vsync`]).
static HOST_VSYNC: AtomicBool = AtomicBool::new(false);

/// The loop asked the vsync thread to post a frame callback.
static POST_REQUESTED: AtomicBool = AtomicBool::new(false);

/// A frame callback fired and its frame has not been handed to the pacer yet.
static FRAME_DUE: AtomicBool = AtomicBool::new(false);

/// Demand raised from a thread that is not the loop thread; the loop turns it
/// into [`schedule_frame`] on its next iteration.
static OFF_THREAD_DEMAND: AtomicBool = AtomicBool::new(false);

/// Installs the pacer on the calling thread, which must own an `ALooper`
/// (`android-activity`'s native thread, or the host render thread after
/// `ALooper_prepare`). Idempotent; spawns the vsync thread on first use.
pub(crate) fn install() {
    // SAFETY: plain query of the calling thread's looper.
    let looper = unsafe { ndk_sys::ALooper_forThread() };
    MAIN_LOOPER.store(looper, Ordering::Release);

    let has_choreographer = *VSYNC_THREAD.get_or_init(spawn_vsync_thread);
    let interval = refresh_interval();
    PACER.with(|slot| {
        if slot.borrow().is_some() {
            return;
        }
        let pacer = if has_choreographer {
            FramePacer::with_vsync(
                Box::new(|| {
                    if HOST_VSYNC.load(Ordering::Acquire) && post_activity_vsync() {
                        return;
                    }
                    POST_REQUESTED.store(true, Ordering::Release);
                    wake_looper(&VSYNC_LOOPER);
                }),
                interval,
            )
        } else {
            log::warn!("frame_source: no AChoreographer available; pacing by clock");
            FramePacer::with_clock(interval)
        };
        *slot.borrow_mut() = Some(pacer);
    });
}

/// The active display refresh interval reported by Android's `Display.Mode`.
pub(crate) fn refresh_interval() -> Duration {
    Duration::from_nanos(LIVE_REFRESH_INTERVAL_NS.load(Ordering::Relaxed))
}

/// Seeds the pacer's refresh interval from an Android `Display.Mode` refresh
/// rate in Hz (clamped to `[24.0, 240.0]`).
pub(crate) fn set_refresh_rate_hz(hz: f32) {
    if let Some(interval) = crate::frame_pacer::interval_from_hz(hz) {
        LIVE_REFRESH_INTERVAL_NS.store(interval.as_nanos() as u64, Ordering::Relaxed);
    }
}

/// Returns the most recent hardware vsync signal timestamp and its source for
/// `RequestFrameOptions`.
pub(crate) fn take_vsync_signal() -> (Option<Instant>, FrameRequestSource) {
    let signal_at = LAST_VSYNC_AT.lock().ok().and_then(|mut slot| slot.take());
    let source = if signal_at.is_some() {
        FrameRequestSource::NativeCallback
    } else {
        FrameRequestSource::LocalSchedule
    };
    (signal_at, source)
}

/// Starts the vsync thread and waits until it reports whether it has a
/// choreographer, so the caller can pick the pacer to match.
fn spawn_vsync_thread() -> bool {
    let (ready_tx, ready_rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("gpui-vsync".into())
        .spawn(move || vsync_thread(ready_tx));
    match spawned {
        Ok(_) => ready_rx.recv().unwrap_or(false),
        Err(err) => {
            log::warn!("frame_source: could not spawn the vsync thread: {err}");
            false
        }
    }
}

fn vsync_thread(ready: mpsc::Sender<bool>) {
    // SAFETY: called once on this fresh thread; `AChoreographer_getInstance`
    // needs the looper to exist first and returns null otherwise.
    let (looper, choreographer) = unsafe {
        let looper = ndk_sys::ALooper_prepare(0);
        let choreographer = if looper.is_null() {
            ptr::null_mut()
        } else {
            ndk_sys::AChoreographer_getInstance()
        };
        (looper, choreographer)
    };
    if choreographer.is_null() {
        let _ = ready.send(false);
        return;
    }
    VSYNC_LOOPER.store(looper, Ordering::Release);
    let _ = ready.send(true);

    loop {
        if POST_REQUESTED.swap(false, Ordering::AcqRel) {
            // SAFETY: the choreographer belongs to this thread and lives as
            // long as it; the callback takes no data pointer.
            unsafe {
                ndk_sys::AChoreographer_postFrameCallback(
                    choreographer,
                    Some(on_vsync),
                    ptr::null_mut(),
                )
            };
        }
        // Returns on the frame callback (delivered through this looper) and on
        // a wake from `POST_REQUESTED`.
        // SAFETY: called only from the thread that owns this looper.
        unsafe { ndk_sys::ALooper_pollOnce(-1, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()) };
    }
}

unsafe extern "C" fn on_vsync(
    _frame_time_nanos: std::os::raw::c_long,
    _data: *mut std::ffi::c_void,
) {
    host_vsync();
}

/// Routes frame requests to the activity's `gpuiRequestVsync()`, which must
/// post a `Choreographer` frame callback ending in [`host_vsync`]. Without
/// the method, requests fall back to the vsync thread.
pub(crate) fn use_host_vsync() {
    HOST_VSYNC.store(true, Ordering::Release);
}

/// A vsync arrived; any thread. The loop draws its frame after [`latch_vsync`].
pub(crate) fn host_vsync() {
    let now = Instant::now();
    if let Ok(mut slot) = LAST_VSYNC_AT.lock() {
        *slot = Some(now);
    }
    FRAME_DUE.store(true, Ordering::Release);
    wake_looper(&MAIN_LOOPER);
}

/// Runs on every frame request, so the method is looked up once per activity.
fn post_activity_vsync() -> bool {
    let posted = super::jni::with_env(|env| {
        let (activity, generation) = super::jni::activity_with_generation(env)?;
        let method = match REQUEST_VSYNC.get() {
            Some((cached, method)) if cached == generation => method,
            _ => {
                let method = env.get_object_class(&activity).and_then(|class| {
                    env.get_method_id(
                        &class,
                        jni::jni_str!("gpuiRequestVsync"),
                        jni::jni_sig!("()V"),
                    )
                });
                let method = method.map_err(|error| {
                    env.exception_clear();
                    error.to_string()
                })?;
                REQUEST_VSYNC.set(Some((generation, method)));
                method
            }
        };
        // SAFETY: `method` is `void gpuiRequestVsync()`, looked up on the class
        // of this generation's activity, and is called without arguments.
        unsafe {
            env.call_method_unchecked(
                &activity,
                method,
                jni::signature::ReturnType::Primitive(jni::signature::Primitive::Void),
                &[],
            )
        }
        .map_err(|error| {
            env.exception_clear();
            error.to_string()
        })?;
        Ok(())
    });
    if let Err(error) = &posted {
        log::warn!("frame_source: gpuiRequestVsync failed ({error}); using the vsync thread");
        HOST_VSYNC.store(false, Ordering::Release);
    }
    posted.is_ok()
}

fn wake_looper(looper: &AtomicPtr<ndk_sys::ALooper>) {
    let looper = looper.load(Ordering::Acquire);
    if !looper.is_null() {
        // SAFETY: `ALooper_wake` is documented as safe to call from any thread.
        unsafe { ndk_sys::ALooper_wake(looper) };
    }
}

fn with_pacer<R>(f: impl FnOnce(&FramePacer) -> R) -> Option<R> {
    PACER.with(|slot| slot.borrow().as_ref().map(f))
}

/// Hands the pacer the vsync reported since the last call. A loop calls this
/// before it takes in input, so the frame a vsync makes due also sees every
/// touch delivered ahead of that vsync.
pub(crate) fn latch_vsync() {
    with_pacer(|pacer| {
        pacer.set_interval(refresh_interval());
        if FRAME_DUE.swap(false, Ordering::AcqRel) {
            pacer.on_vsync();
        }
    });
}

/// Asks for a frame at the next vsync. On the loop thread this posts the
/// callback (once); from any other thread it records the demand and wakes the
/// loop so it can post.
pub(crate) fn schedule_frame() {
    if with_pacer(|pacer| pacer.schedule(Instant::now())).is_none() {
        OFF_THREAD_DEMAND.store(true, Ordering::Release);
        wake();
    }
}

/// Re-posts the vsync callback after a surface swap or a resume: a callback
/// posted before the app went to the background may never fire.
pub(crate) fn resume() {
    if with_pacer(|pacer| pacer.resume(Instant::now())).is_none() {
        schedule_frame();
    }
}

/// Whether the loop should tick GPUI now. Call once per loop iteration,
/// only while the window can draw; a frame left untaken stays due.
pub(crate) fn take_frame() -> bool {
    if OFF_THREAD_DEMAND.swap(false, Ordering::AcqRel) {
        schedule_frame();
    }
    with_pacer(|pacer| pacer.take_frame(Instant::now())).unwrap_or(false)
}

/// How long the loop may block on its looper: zero with a frame due, up to
/// the next delayed dispatcher task or the fallback frame otherwise, and
/// never more than [`IDLE_POLL_CAP`]. `can_draw` is whether the loop would
/// take a frame right now; while the window is inactive a due frame stays
/// owed but must not keep the loop awake.
pub(crate) fn poll_timeout(next_delayed_task: Option<Instant>, can_draw: bool) -> Duration {
    let now = Instant::now();
    let mut timeout = IDLE_POLL_CAP;
    if let Some(due) = next_delayed_task {
        timeout = timeout.min(due.saturating_duration_since(now));
    }
    if can_draw {
        if let Some(Some(frame)) = with_pacer(|pacer| pacer.poll_timeout(now)) {
            timeout = timeout.min(frame);
        }
    }
    // The loops hand this to `ALooper_pollOnce` in whole milliseconds; round
    // up so a sub-millisecond remainder does not become a zero-timeout spin.
    Duration::from_millis(timeout.as_micros().div_ceil(1000) as u64)
}

/// Wakes the loop from any thread so it notices work that arrived outside
/// the looper's file descriptors (`TEXT_INPUT_DIRTY`, [`schedule_frame`]
/// from another thread). A no-op before [`install`].
pub(crate) fn wake() {
    wake_looper(&MAIN_LOOPER);
}
