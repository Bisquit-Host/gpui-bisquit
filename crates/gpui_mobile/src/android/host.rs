//! Host-driven Android entry point: a plain Java `Activity` owns a `SurfaceView`,
//! and GPUI runs on a **process-lived** render thread of our own.
//!
//! # Why this exists next to [`super::jni`]
//!
//! The `android-activity` path in `jni.rs` spawns a fresh native thread per Activity
//! and blocks the Java `onDestroy` until that thread stops ([`notify_destroyed`]).
//! A recreated Activity therefore always runs on a *new* thread, while
//! `AndroidDispatcher::new()` captured `ALooper_forThread()` of the *old* one — so
//! GPUI's `App::new_app` trips `assert!(is_main_thread(), "must construct App on main
//! thread")` and the screen goes black with nothing but a log line.
//!
//! Here the render thread is created once and outlives every Activity. Surfaces are
//! handed in and taken back through [`surface_created`] / [`surface_destroyed`], which
//! is the same mechanism the background/foreground cycle already uses
//! (`AndroidWindow::term_window` keeps the renderer and its atlas alive, `init_window`
//! re-attaches a new surface to it).
//!
//! This module is **additive**: the `android-activity` path is untouched, so both
//! entry points can coexist while hosts migrate.
//!
//! # What the host has to do
//!
//! From the Java UI thread, in this order:
//!
//! 1. In `Activity.onCreate` — every time, recreation included — call
//!    [`super::jni::set_host_activity`] from a JNI entry point, then [`start`] (a no-op
//!    after the first call).
//! 2. From `SurfaceHolder.Callback`: [`surface_created`] in both `surfaceCreated` and
//!    `surfaceChanged`, [`surface_destroyed`] in `surfaceDestroyed`.
//! 3. From `onResume` / `onPause`: [`resumed`] / [`paused`].
//! 4. From `onTouchEvent`, `dispatchKeyEvent` and the `InputConnection`:
//!    [`motion_event`], [`key`], [`ime_event`].
//!
//! The Activity must also expose the Java methods `jni.rs` calls back into for the IME
//! (`gpuiShowKeyboard`, `gpuiHideKeyboard`, `gpuiResetComposition`); `GpuiInputActivity`
//! in the example project is the reference implementation.
//!
//! # Threading contract
//!
//! - `render thread` — owns the `ALooper`, the `AndroidPlatform`, GPUI's `App` and the
//!   `ApplicationHandle` that keeps it alive. Everything GPUI touches stays here. It
//!   sleeps on the looper between commands and draws once per vsync that GPUI asked
//!   for (see [`super::frame_source`]).
//! - `Java UI thread` — calls the functions below. They only touch the command queue
//!   and a few atomics, never GPUI state.
//! - [`surface_destroyed`] **blocks** until the render thread has stopped using the
//!   surface. That wait is mandatory: destroying a `Surface` while a thread sits inside
//!   `ANativeWindow_lock` is a use-after-free.

use std::{
    sync::{
        atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::Duration,
};

use gpui::{App, Application, ApplicationHandle};
use ndk::native_window::NativeWindow;

use super::platform::{AndroidPlatform, SharedPlatform};
use crate::android::{AndroidKeyEvent, TouchPoint};

/// Commands posted from the Java UI thread, drained on the render thread.
static COMMANDS: Mutex<Vec<Command>> = Mutex::new(Vec::new());

/// Set once the render thread is running; guards against a second spawn.
static STARTED: OnceLock<()> = OnceLock::new();

/// Cleared by the render thread once it has released the outgoing surface.
static SURFACE_RELEASED: AtomicBool = AtomicBool::new(true);

/// Scale factor of the current surface (`f32` bits), for the platform-view hit test
/// in [`motion_event`], which runs on the Java UI thread and must not touch the window.
static SCALE_BITS: AtomicU32 = AtomicU32::new(0);

/// The `ANativeWindow` the renderer is currently attached to.
///
/// `SurfaceHolder.Callback` fires `surfaceCreated` **and** `surfaceChanged` for the
/// same `Surface`, and Vulkan allows only one surface per `ANativeWindow`: building a
/// second one fails with `ERROR_NATIVE_WINDOW_IN_USE_KHR`. So a repeat of the window
/// we already hold is treated as a resize, not as a re-attach.
static CURRENT_SURFACE: AtomicPtr<ndk_sys::ANativeWindow> = AtomicPtr::new(std::ptr::null_mut());

/// The GPU context built by [`prewarm_gpu`], joined when the first surface arrives.
#[cfg(not(feature = "native-gles-only"))]
static PREWARMED_GPU: Mutex<Option<std::thread::JoinHandle<Option<gpui_renderer_wgpu::WgpuContext>>>> =
    Mutex::new(None);

#[cfg(not(feature = "native-gles-only"))]
#[derive(Debug)]
struct AndroidDisplay;

#[cfg(not(feature = "native-gles-only"))]
impl raw_window_handle::HasDisplayHandle for AndroidDisplay {
    fn display_handle(
        &self,
    ) -> Result<raw_window_handle::DisplayHandle<'_>, raw_window_handle::HandleError> {
        let raw = raw_window_handle::RawDisplayHandle::Android(
            raw_window_handle::AndroidDisplayHandle::new(),
        );
        // SAFETY: the Android display handle carries no data and no lifetime.
        Ok(unsafe { raw_window_handle::DisplayHandle::borrow_raw(raw) })
    }
}

/// Starts building the GPU device and compiling the renderer's shaders on a
/// thread of their own. Both take tens of milliseconds on a phone and need
/// neither a surface nor an Activity.
///
/// [`start`] does this itself. A host that can run native code before its first
/// Activity exists, in `Application.onCreate` for one, calls this there so the
/// work overlaps with Android creating the Activity. Later calls do nothing.
pub fn prewarm() {
    #[cfg(not(feature = "native-gles-only"))]
    {
        static PREWARMED: OnceLock<()> = OnceLock::new();
        PREWARMED.get_or_init(prewarm_gpu);
    }
}

#[cfg(not(feature = "native-gles-only"))]
fn prewarm_gpu() {
    let spawned = std::thread::Builder::new()
        .name("gpu-prewarm".into())
        .spawn(|| {
            let instance = gpui_renderer_wgpu::WgpuContext::instance(Some(Box::new(AndroidDisplay)));
            match gpui_renderer_wgpu::WgpuContext::new_without_surface(instance) {
                Ok(context) => {
                    log::info!("gpu-prewarm: device ready");
                    context.prewarm_shaders();
                    log::info!("gpu-prewarm: shaders ready");
                    Some(context)
                }
                Err(error) => {
                    log::warn!("gpu-prewarm: {error:#}");
                    None
                }
            }
        });
    match spawned {
        Ok(handle) => *PREWARMED_GPU.lock().expect("poisoned") = Some(handle),
        Err(error) => log::warn!("gpu-prewarm: could not spawn: {error}"),
    }
}

/// Installs the prewarmed context on the platform. Returns whether one was installed.
#[cfg(not(feature = "native-gles-only"))]
fn install_prewarmed_gpu(platform: &AndroidPlatform) -> bool {
    let Some(handle) = PREWARMED_GPU.lock().expect("poisoned").take() else {
        return false;
    };
    let Ok(Some(context)) = handle.join() else {
        return false;
    };
    let gpu = platform.gpu_context();
    let mut gpu = gpu.borrow_mut();
    if gpu.is_some() {
        return false;
    }
    *gpu = Some(context);
    true
}

enum Command {
    SurfaceCreated {
        owner: u64,
        window: NativeWindow,
        scale: f32,
    },
    SurfaceDestroyed {
        owner: u64,
    },
    Resumed,
    Paused,
    /// Input arrives on the Java UI thread but GPUI may only be touched from the
    /// render thread, so both go through the queue like everything else.
    Touch(TouchPoint),
    Key(AndroidKeyEvent),
}

/// `MotionEvent.getActionMasked()` values.
const ACTION_DOWN: u32 = 0;
const ACTION_UP: u32 = 1;
const ACTION_MOVE: u32 = 2;
const ACTION_CANCEL: u32 = 3;
const ACTION_POINTER_DOWN: u32 = 5;
const ACTION_POINTER_UP: u32 = 6;

/// One pointer of a `MotionEvent`, in physical pixels relative to the surface.
#[derive(Debug, Clone, Copy)]
pub struct Pointer {
    /// `MotionEvent.getPointerId(i)`.
    pub id: i32,
    pub x: f32,
    pub y: f32,
}

type Launch = Box<dyn FnOnce(&mut App) + Send>;
/// Applied to the `Application` before `run_embedded`, so a host can register things
/// that must exist before the first frame — an asset source, most importantly.
type Configure = Box<dyn FnOnce(Application) -> Application + Send>;

/// Set by [`start_with_assets`], consumed when the app is built.
static CONFIGURE: Mutex<Option<Configure>> = Mutex::new(None);

/// GPUI's application, owned by the render thread.
struct HostApp {
    /// Consumed when the first surface arrives.
    launch: Option<Launch>,
    /// Keeps the `App` alive: `Platform::run` returns immediately on this path, so
    /// nothing else holds the `Rc<AppCell>`.
    handle: Option<ApplicationHandle>,
}

/// Queues `command` and wakes the render thread, unless commands were already
/// queued: the wake for the first of them is still to reach the looper, and the
/// drain that follows it takes them all.
fn post(command: Command) {
    let mut commands = COMMANDS.lock().expect("poisoned");
    let was_empty = commands.is_empty();
    commands.push(command);
    drop(commands);
    if was_empty {
        super::frame_source::wake();
    }
}

/// Wake the process-lived render thread after host state changes.
pub fn wake() {
    super::frame_source::wake();
}

/// Convert a live Java Surface to an owned native-window reference.
///
/// # Safety
/// Both pointers must belong to the current JNI call and remain live until this
/// function returns. NativeWindow acquires its own reference for the render queue.
pub unsafe fn java_surface_created(
    env: *mut jni::sys::JNIEnv,
    surface: jni::sys::jobject,
    scale: f32,
) {
    // SAFETY: forwarded unchanged from this function's JNI contract.
    unsafe { java_surface_created_for_owner(env, surface, scale, 0) };
}

/// Like [`java_surface_created`], with a monotonically increasing Activity owner.
///
/// # Safety
/// The same JNI pointer lifetimes as [`java_surface_created`] apply.
pub unsafe fn java_surface_created_for_owner(
    env: *mut jni::sys::JNIEnv,
    surface: jni::sys::jobject,
    scale: f32,
    owner: u64,
) {
    // SAFETY: guaranteed by the caller; from_surface acquires the native window.
    if let Some(window) = unsafe { NativeWindow::from_surface(env.cast(), surface.cast()) } {
        surface_created_for_owner(window, scale, owner);
    }
}

/// Like [`start`], but also registers an [`gpui::AssetSource`] on the `Application`
/// GPUI builds on the render thread.
///
/// `Application::with_assets` consumes the builder before `run_embedded`, so a host that
/// only gets `&mut App` in its launch closure has no way to install one — anything
/// resolved through the asset source (icons, SVGs) would silently come back empty.
pub fn start_with_assets<A, F>(assets: A, launch: F)
where
    A: gpui::AssetSource,
    F: FnOnce(&mut App) + Send + 'static,
{
    if STARTED.get().is_some() {
        return;
    }
    *CONFIGURE.lock().expect("poisoned") = Some(Box::new(move |application: Application| {
        application.with_assets(assets)
    }));
    start(launch);
}

/// Start the render thread. Idempotent — later calls are no-ops, which is what makes
/// an Activity recreation cheap: the thread, the platform and the GPUI `App` all survive.
///
/// `launch` runs **on the render thread** once the first surface is available, with
/// the same `&mut App` an `Application::run` closure gets. The application is built
/// with `Application::run_embedded` and kept alive by this module.
pub fn start<F>(launch: F)
where
    F: FnOnce(&mut App) + Send + 'static,
{
    let mut launch: Option<Launch> = Some(Box::new(launch));
    STARTED.get_or_init(move || {
        prewarm();
        std::thread::Builder::new()
            .name("gpui-main".into())
            .spawn(move || render_thread(launch.take().expect("launch closure")))
            .expect("spawn gpui-main");
    });
}

fn render_thread(launch: Launch) {
    // SAFETY: called once, on this thread, before anything registers with the looper.
    let looper = unsafe { ndk_sys::ALooper_prepare(0) };
    assert!(
        !looper.is_null(),
        "ALooper_prepare failed; AndroidDispatcher requires a looper on this thread"
    );
    log::info!("gpui-main: render thread started, looper={looper:p}");
    super::frame_source::install();

    // The platform must be built **here**: `AndroidDispatcher::new()` captures
    // `ALooper_forThread()`, and GPUI compares it against the calling thread forever after.
    let platform = Arc::new(AndroidPlatform::new(false));
    super::jni::set_host_platform(Arc::clone(&platform));

    let mut app = HostApp {
        launch: Some(launch),
        handle: None,
    };
    let mut surface_owner = crate::activity_owner::ActivityOwner::default();
    let mut commands = Vec::new();

    loop {
        // Drain into a local first: a `for` over `COMMANDS.lock()…` would keep the
        // guard alive for the whole loop body (temporaries in the iterator expression
        // live until the loop ends), blocking every `post()` from the Java UI thread
        // while surfaces are rebuilt or the UI is first constructed.
        // Before the drain: the UI thread hands over a vsync's touches ahead
        // of the vsync itself, so a frame due now has all of its input queued.
        super::frame_source::latch_vsync();
        std::mem::swap(&mut commands, &mut COMMANDS.lock().expect("poisoned"));
        for command in commands.drain(..) {
            match command {
                Command::SurfaceCreated {
                    owner,
                    window,
                    scale,
                } => {
                    if surface_owner.attach(owner) {
                        on_surface_created(&platform, window, scale, &mut app);
                    }
                }
                Command::SurfaceDestroyed { owner } => {
                    if surface_owner.owns(owner) {
                        if let Some(win) = platform.primary_window() {
                            // Keeps the renderer (and its atlas) alive; only the surface goes.
                            win.term_window();
                        }
                        CURRENT_SURFACE.store(std::ptr::null_mut(), Ordering::SeqCst);
                        log::info!(
                            "gpui-main: surface detached windows={} surfaces=0",
                            platform.window_count()
                        );
                    } else {
                        log::info!("gpui-main: ignored stale surface destroy owner={owner} current={surface_owner:?}");
                    }
                    SURFACE_RELEASED.store(true, Ordering::SeqCst);
                }
                Command::Resumed => {
                    platform.did_become_active();
                    if let Some(win) = platform.primary_window() {
                        win.set_active(true);
                    }
                }
                Command::Paused => {
                    platform.did_enter_background();
                    if let Some(win) = platform.primary_window() {
                        win.set_active(false);
                    }
                }
                Command::Touch(point) => match platform.primary_window() {
                    Some(win) => win.handle_touch(point),
                    None => log::warn!("gpui-main: touch dropped — no window"),
                },
                Command::Key(event) => {
                    if let Some(win) = platform.primary_window() {
                        win.handle_key_event(event);
                    }
                }
            }
        }

        platform.tick();
        platform.flush_main_thread_tasks();
        // Queued software-keyboard events are applied by the frame callback;
        // text for a `set_text_input_callback` client bypasses GPUI's
        // invalidator, and the callback turns it into a forced render.
        let text_pending = crate::TEXT_INPUT_PENDING.swap(false, Ordering::AcqRel);
        if text_pending || crate::TEXT_INPUT_DIRTY.load(Ordering::Acquire) {
            super::frame_source::schedule_frame();
        }
        let window = platform.primary_window();
        let can_draw = window.as_ref().is_some_and(|win| win.is_active());
        if can_draw && super::frame_source::take_frame() {
            if let Some(win) = &window {
                win.request_frame();
            }
        }

        // Sleep on the looper until a command, a dispatcher task or the vsync
        // callback for a wanted frame arrives; the timeout only covers delayed
        // dispatcher tasks and the clock fallback without a choreographer.
        let timeout = super::frame_source::poll_timeout(platform.next_delayed_due(), can_draw);
        // SAFETY: called only from the thread that owns this looper.
        unsafe {
            ndk_sys::ALooper_pollOnce(
                timeout.as_millis().min(i32::MAX as u128) as i32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
    }
}

fn on_surface_created(
    platform: &Arc<AndroidPlatform>,
    window: NativeWindow,
    scale: f32,
    app: &mut HostApp,
) {
    SCALE_BITS.store(scale.to_bits(), Ordering::Relaxed);
    SURFACE_RELEASED.store(false, Ordering::SeqCst);

    let incoming = window.ptr().as_ptr();
    if CURRENT_SURFACE.load(Ordering::SeqCst) == incoming {
        // `surfaceChanged` for a surface we are already rendering into: the size may
        // have changed, but the Vulkan surface must not be rebuilt.
        if let Some(existing) = platform.primary_window() {
            existing.handle_resize();
        }
        return;
    }
    super::jni::NATIVE_INITIALIZED.store(false, Ordering::Release);

    if let Some(existing) = platform.primary_window() {
        // Recreated Activity (or a resumed one): re-attach the new surface to the
        // renderer we already have. GPUI's scene cache and the texture atlas survive.
        let gpu = platform.gpu_context();
        match existing.init_window(window, gpu) {
            Ok(()) => {
                CURRENT_SURFACE.store(incoming, Ordering::SeqCst);
                log::info!(
                    "gpui-main: surface reattached windows={} surfaces=1",
                    platform.window_count()
                );
                // The Java `InputProxy` died with the old Activity while GPUI still
                // considers the same field focused; ask the new Activity for the IME.
                super::jni::restore_keyboard();
            }
            Err(err) => log::error!("gpui-main: init_window failed: {err:#}"),
        }
        existing.set_active(true);
        return;
    }

    // First surface: create the window, then let the host build its UI.
    #[cfg(not(feature = "native-gles-only"))]
    let prewarmed = install_prewarmed_gpu(platform);
    #[cfg(feature = "native-gles-only")]
    let prewarmed = false;
    let mut opened = platform.open_window(window.clone(), scale, false);
    if prewarmed {
        if let Err(err) = &opened {
            // The surface-tested path below also falls back to GL.
            log::warn!("gpui-main: prewarmed GPU rejected the surface: {err:#}");
            *platform.gpu_context().borrow_mut() = None;
            opened = platform.open_window(window, scale, false);
        }
    }
    match opened {
        Ok(win) => {
            CURRENT_SURFACE.store(incoming, Ordering::SeqCst);
            win.set_active(true);
            log::info!("gpui-main: first window opened");
            if let Some(launch) = app.launch.take() {
                // Without an `AndroidApp` to drive, `AndroidPlatform::run` invokes the
                // callback immediately and returns — the shape `run_embedded` expects.
                // The handle is what keeps the `App` alive afterwards.
                let mut application =
                    Application::with_platform(SharedPlatform::new(Arc::clone(platform)).into_rc());
                if let Some(configure) = CONFIGURE.lock().expect("poisoned").take() {
                    application = configure(application);
                }
                app.handle = Some(application.run_embedded(launch));
            }
        }
        Err(err) => log::error!("gpui-main: open_window failed: {err:#}"),
    }
}

/// Hand a `Surface` to the render thread. Call from both `surfaceCreated` and
/// `surfaceChanged`; a repeat of the surface already held is treated as a resize.
pub fn surface_created(window: NativeWindow, scale: f32) {
    surface_created_for_owner(window, scale, 0);
}

/// Attach only if this Activity is at least as new as the current surface owner.
pub fn surface_created_for_owner(window: NativeWindow, scale: f32, owner: u64) {
    post(Command::SurfaceCreated {
        owner,
        window,
        scale,
    });
}

/// Take the surface back and **block until the render thread has let go of it**.
///
/// Call this from `SurfaceHolder.Callback.surfaceDestroyed` before returning to the
/// framework, otherwise the `Surface` is torn down underneath a thread that may be
/// inside `ANativeWindow_lock`.
pub fn surface_destroyed() {
    surface_destroyed_for_owner(0);
}

/// Release this Activity's surface, acknowledging late callbacks from older
/// Activities without detaching a newer Activity's surface.
pub fn surface_destroyed_for_owner(owner: u64) {
    // Mark pending before posting, including when create and destroy are queued
    // before the render thread has handled its first surface.
    SURFACE_RELEASED.store(false, Ordering::SeqCst);
    post(Command::SurfaceDestroyed { owner });

    // Bounded wait: a stuck render thread must not turn into an ANR. 2 s is far below
    // the 5 s input-dispatch timeout while being far above a worst-case frame.
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !SURFACE_RELEASED.load(Ordering::SeqCst) {
        if std::time::Instant::now() >= deadline {
            log::error!(
                "gpui-main: timed out waiting for the render thread to release the surface"
            );
            return;
        }
        std::thread::sleep(Duration::from_micros(200));
    }
}

/// Deliver a whole `MotionEvent`.
///
/// `action` is `getActionMasked()`, `action_index` is `getActionIndex()`, and
/// `pointers` lists every pointer in index order (`getPointerId(i)`, `getX(i)`,
/// `getY(i)`), in physical pixels relative to the surface. The per-pointer fan-out
/// (`POINTER_DOWN`/`POINTER_UP` collapsed to `DOWN`/`UP` for the affected pointer
/// only) is the same one [`super::jni`] applies on the `android-activity` path.
///
/// Returns `false` when the touch lands on a platform view. The host should then
/// return `false` from `onTouchEvent` so the Java view hierarchy handles it.
pub fn motion_event(action: u32, action_index: usize, pointers: &[Pointer]) -> bool {
    let registry = crate::platform_view::PlatformViewRegistry::global();
    if registry.active_view_count() > 0 {
        let primary_index = match action {
            ACTION_POINTER_DOWN | ACTION_POINTER_UP => action_index,
            _ => 0,
        };
        if let Some(primary) = pointers.get(primary_index) {
            let scale = f32::from_bits(SCALE_BITS.load(Ordering::Relaxed)).max(f32::EPSILON);
            if registry.hit_test(primary.x / scale, primary.y / scale) {
                log::debug!("gpui-main: touch hits platform view, skipping GPUI dispatch");
                return false;
            }
        }
    }

    for (index, pointer) in pointers.iter().enumerate() {
        let touch_action = match action {
            ACTION_DOWN => ACTION_DOWN,
            ACTION_UP => ACTION_UP,
            ACTION_MOVE => ACTION_MOVE,
            ACTION_CANCEL => ACTION_CANCEL,
            ACTION_POINTER_DOWN if index == action_index => ACTION_DOWN,
            ACTION_POINTER_UP if index == action_index => ACTION_UP,
            _ => continue,
        };
        post(Command::Touch(TouchPoint {
            id: pointer.id,
            x: pointer.x,
            y: pointer.y,
            action: touch_action,
        }));
    }
    true
}

/// Paces frames by the activity's `Choreographer` instead of a private vsync
/// thread, so a frame sees the touches Android batched for its vsync. The
/// activity must implement `void gpuiRequestVsync()`, posting a frame callback
/// that calls [`vsync`]; call this before [`start`].
pub fn use_activity_vsync() {
    super::frame_source::use_host_vsync();
}

/// The activity's frame callback fired; called on the Java UI thread after
/// that frame's input was delivered.
pub fn vsync() {
    super::frame_source::host_vsync();
}

/// Deliver a key event. `action` is `0` for down and `1` for up.
///
/// The unicode character is resolved here rather than in Java so that the mapping stays
/// identical to the `android-activity` path.
pub fn key(key_code: i32, action: i32, meta_state: i32) {
    let unicode_char = super::jni::unicode_char_for_key_event(key_code, action, meta_state);
    post(Command::Key(AndroidKeyEvent {
        key_code,
        action,
        meta_state,
        unicode_char,
    }));
}

/// Forward an IME update from a host-owned `InputConnection`.
///
/// Mirrors what [`super::jni`]'s `nativeIme` does for `GpuiInputActivity`, exposed
/// publicly so a host with its own Activity class can route its own JNI entry point
/// here. Safe to call from the Java UI thread — the event is queued, not applied.
///
/// `kind` matches the Java side: `0` composing, `1` commit, `2` delete-surrounding,
/// `3` delete-in-code-points, `4` done/dismiss.
pub fn ime_event(session: u64, kind: i32, text: String, start: usize, end: usize) {
    super::text_input::enqueue(super::text_input::ImeEvent {
        marked: None,
        session,
        kind,
        text,
        start,
        end,
    });
}

pub fn resumed() {
    post(Command::Resumed);
}

pub fn paused() {
    post(Command::Paused);
}
