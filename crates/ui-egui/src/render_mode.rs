//! Rendering mode (F10): a progressive path-traced view of the current camera, restarted whenever
//! the scene, camera, view size or tracing settings change. Limits and output settings reuse the samples.
//!
//! Where the device has compute shaders (desktop, WebGPU) it traces on the GPU: the tracer lives in
//! egui's callback resources next to the viewport renderer (whose texture sets it copies), a paint
//! callback adds samples and resolves into a texture egui shows as it is. Only timing queries and
//! saved images are read back. Otherwise (WebGL2, the CPU setting, or a GPU limit) the CPU
//! tracer runs on a worker thread (one slice per frame on the single-threaded web).

#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::mpsc;
use std::sync::{Arc, Weak};
use std::sync::{Mutex, PoisonError};

use eframe::egui_wgpu::{self, CallbackResources, CallbackTrait, ScreenDescriptor};
use egui::{Color32, ColorImage, Rect, RichText, TextureHandle, TextureOptions, Ui, vec2};
use texturecraft_engine::compose::{Composite, ImageRes};
use texturecraft_engine::core::Channel;
use texturecraft_engine::geom::{Bvh, Mesh, OrbitCamera};
use texturecraft_render::displace::trace_geometry;
use texturecraft_render::gpu_trace::GpuTracer;
use texturecraft_render::ibl::EnvImage;
use texturecraft_render::readback::Readback;
use texturecraft_render::trace::{TraceDisplay, TraceEffects, TraceScene, TraceSet, TraceSettings, Tracer};
use texturecraft_render::{Renderer, wgpu};

use crate::TextureCraftApp;
use crate::i18n::{n_, tr, trf};
use crate::theme::Tokens;

mod budget;
mod frame_floor;
mod gpu_time;
mod motion;
mod request;
mod spp_control;
#[cfg(test)]
mod tests;
mod time_unit;

use budget::Budget;
use gpu_time::GpuTime;
use motion::Motion;
use request::Request;
use spp_control::{SppControl, rescale_spp};
use time_unit::TimeUnit;

/// A completed pass, ready to show.
struct Frame {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    samples: u32,
    output: Output,
    elapsed: f64,
}

// Denoise and effects both resolve the same accumulated samples
type Output = (bool, TraceEffects);
type FrameResult = Result<Frame, (Output, String)>;

/// The tracer and everything it needs, retained even at a limit.
struct Work {
    scene: TraceScene,
    camera: OrbitCamera,
    settings: TraceSettings,
    display: TraceDisplay,
    tracer: Tracer,
    elapsed: f64,
    resolved: Option<(u32, Output)>,
    failed: Option<Output>,
    in_pass: bool,
}

impl Work {
    fn running(&self, request: Request) -> bool {
        if request.paused || self.failed == Some(request.output) {
            return false;
        }
        if self.in_pass {
            return true;
        }
        request.budget.remaining(self.tracer.samples, self.elapsed) > 0
    }

    fn advance(&mut self, request: Request, now_ms: impl Fn() -> f64) -> Option<FrameResult> {
        if request.paused || self.failed == Some(request.output) {
            return None;
        }

        let started = self.running(request).then(&now_ms);
        if let Some(started) = started {
            #[cfg(not(target_arch = "wasm32"))]
            {
                // Check for control changes between row groups without abandoning a partial pass
                const ROWS_PER_CHECK: u32 = 32;
                self.in_pass = !self.tracer.pass_rows(&self.scene, &self.camera, &self.settings, ROWS_PER_CHECK);
            }
            #[cfg(target_arch = "wasm32")]
            self.step_for(WEB_TRACE_BUDGET_MS, &now_ms);
            self.elapsed += (now_ms() - started) / 1000.0;
        }

        if self.in_pass {
            return None;
        }

        let samples = self.tracer.samples;
        let output = request.output;
        if samples == 0 || (self.resolved == Some((samples, output)) && self.failed.is_none()) {
            return None;
        }

        (self.display.denoise, self.display.effects) = output;
        let before_resolve = now_ms();
        let pixels = self.tracer.try_rgba8(&self.display);
        if started.is_some() {
            self.elapsed += (now_ms() - before_resolve) / 1000.0;
        }
        match pixels {
            Ok(rgba) => {
                self.resolved = Some((samples, output));
                self.failed = None;
                Some(Ok(Frame { width: self.tracer.width, height: self.tracer.height, rgba, samples, output, elapsed: self.elapsed }))
            }
            Err(error) => {
                self.failed = Some(output);
                Some(Err((output, error.to_string())))
            }
        }
    }

    /// Yield between rows on the single-threaded web build.
    #[cfg(target_arch = "wasm32")]
    fn step_for(&mut self, budget_ms: f64, now_ms: &impl Fn() -> f64) {
        let start = now_ms();
        let mut rows = 4;
        loop {
            let t = now_ms();
            if self.tracer.pass_rows(&self.scene, &self.camera, &self.settings, rows) {
                self.in_pass = false;
                return;
            }

            self.in_pass = true;
            let now = now_ms();
            if now - start >= budget_ms {
                return;
            }

            // Grow the slice while rows are cheap, staying inside the budget
            if now - t < budget_ms / 8.0 {
                rows *= 2;
            }
        }
    }
}

/// The CPU render of one scene state.
struct Job {
    key: String,
    latest: Arc<Mutex<Option<FrameResult>>>,
    #[cfg(not(target_arch = "wasm32"))]
    cancel: Arc<AtomicBool>,
    #[cfg(not(target_arch = "wasm32"))]
    requested: Arc<Mutex<Request>>,
    #[cfg(not(target_arch = "wasm32"))]
    wake: mpsc::SyncSender<()>,
    #[cfg(target_arch = "wasm32")]
    work: Work,
}

#[cfg(not(target_arch = "wasm32"))]
impl Job {
    fn notify(&self, request: Request) {
        let mut requested = self.requested.lock().unwrap_or_else(PoisonError::into_inner);
        if *requested != request {
            *requested = request;
            let _ = self.wake.try_send(());
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

/// What the GPU callback reports back to the UI.
#[derive(Default)]
struct GpuStatus {
    samples: u32,
    error: Option<(Output, String)>,
    paused: bool,
    time_blocked: bool,
    budget: Budget,
    time: GpuTime,
}

impl GpuStatus {
    fn held(&self) -> bool {
        self.paused || self.time_blocked
    }
}

/// "Save render..." on the GPU: the copy of the shown render on its way to the CPU.
#[derive(Default)]
enum Read {
    #[default]
    Idle,
    /// The next callback copies the render.
    Wanted,
    /// Copied in a submitted frame: map it.
    Copied(Readback),
    Mapping(Readback),
}

/// The GPU render shown in the view.
struct GpuView {
    size: (u32, u32),
    /// What [`GpuView::scene`] was built from (everything but the camera, size and settings).
    scene_key: String,
    scene: Arc<TraceScene>,
    /// The restart key of the samples counted in `status`.
    key: String,
    out: wgpu::Texture,
    out_view: wgpu::TextureView,
    texture: egui::TextureId,
    status: Arc<Mutex<GpuStatus>>,
    /// Samples per pixel per frame: grows while frames are quick, decreases when they are slow.
    spp: u32,
    /// What steers `spp`.
    spp_control: SppControl,
    read: Arc<Mutex<Read>>,
    /// An image of this render was resolved into `texture` at least once, so a restart keeps
    /// showing it (the previous camera's frame) until the new samples replace it.
    has_image: bool,
    /// The previous visible texture, kept until its replacement has an image.
    held: Option<egui::TextureId>,
    /// The texture behind `held`, which a save copies while `held` is shown.
    held_out: Option<wgpu::Texture>,
    /// When `held` started being shown, in egui seconds excluding time paused.
    held_since: f64,
}

impl GpuView {
    /// The texture the view displays, which "Save render..." copies: the retained image while `held` is up, else `out`.
    fn shown_texture(&self) -> &wgpu::Texture {
        self.held_out.as_ref().filter(|_| self.held.is_some()).unwrap_or(&self.out)
    }

    fn request_save(&self, render: &egui_wgpu::RenderState) {
        let mut read = self.read.lock().unwrap_or_else(PoisonError::into_inner);
        if !matches!(*read, Read::Idle) {
            return;
        }

        *read = Read::Wanted;
        drop(read);

        // Any retained frame can disappear before the next callback services the save
        if self.held.is_some() || self.status.lock().unwrap_or_else(PoisonError::into_inner).held() {
            self.copy_requested_image(render);
        }
    }

    /// Copy a retained frame without invoking a trace callback.
    fn copy_requested_image(&self, render: &egui_wgpu::RenderState) {
        let mut read = self.read.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(*read, Read::Wanted) {
            let mut encoder = render.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("tc_render_save") });
            *read = Read::Copied(Readback::new(&render.device, &mut encoder, self.shown_texture()));
            render.queue.submit([encoder.finish()]);
        }
    }
}

/// While the camera moves, the GPU render is traced at this fraction of the view size per axis
/// (the image is stretched to the view). A quarter of the pixels means about four times the samples
/// per pixel in the same frame time, so an orbit shows a smooth image instead of one or two noisy
/// samples; a faster GPU affords more samples (see `GpuView::spp`) at the same size.
const MOVING_SCALE: f32 = 0.5;

/// Seconds without a camera change after which the render returns to the full view size.
const MOTION_SETTLE_S: f64 = 0.2;

/// Milliseconds between yields while tracing rows on the web.
#[cfg(target_arch = "wasm32")]
const WEB_TRACE_BUDGET_MS: f64 = 30.0;

/// While textures load, new tiles are taken into the render at most this often (seconds). Each
/// time restarts the render, so taking them in every frame leaves it forever one or two samples
/// deep (raw noise) until loading ends; this lets about a third of a second of samples build up
/// between restarts, at the price of a little delay before a new tile shows.
const LOADING_RESTART_S: f64 = 0.35;

/// Most samples per frame while textures load (see [`LOADING_RESTART_S`]). The frame time is
/// then the compositor's, not the tracer's, so the count is not steered by it: it stays where it
/// was, at most this (cheap at the smaller loading size).
const LOADING_MAX_SPP: u32 = 8;

/// Whether textures are still loading: tiles wait to be composited, or composited ones to be
/// uploaded (the GPU render copies the uploaded display textures).
fn textures_loading(session: &texturecraft_engine::Session) -> bool {
    session.pending_tiles() > 0 || session.caches.iter().any(|cache| !cache.upload.is_empty())
}

/// Whether changed textures are taken into the render now: always, except while loading, when at
/// most every [`LOADING_RESTART_S`].
fn take_in_textures(loading: bool, now: f64, last_sync: f64) -> bool {
    !loading || now - last_sync >= LOADING_RESTART_S
}

/// When the render returns to full size after the camera stops, the soft image traced while it
/// moved stays on screen until the full-size render has this many samples (it starts from none,
/// and its first few samples are grainy)...
const SETTLE_HOLD_SAMPLES: u32 = 8;

/// ...or for this many seconds at most, so a slow GPU never leaves the soft image up for long.
const SETTLE_HOLD_MAX_S: f64 = 0.5;

/// Whether the image from before the view returned to full size is still shown: the full-size
/// render has `samples` samples after `elapsed` seconds.
fn holds_previous(samples: u32, elapsed: f64) -> bool {
    samples < SETTLE_HOLD_SAMPLES && elapsed < SETTLE_HOLD_MAX_S
}

/// Trace fewer pixels while the camera is moving, keeping tiny views at their original size.
fn traced_size(full: (u32, u32), moving: bool) -> (u32, u32) {
    if !moving {
        return full;
    }

    let scale = |dimension: u32| ((dimension as f32 * MOVING_SCALE) as u32).clamp(16.min(dimension), dimension);
    (scale(full.0), scale(full.1))
}

/// The GPU tracer in egui's callback resources.
struct TraceState {
    tracer: GpuTracer,
    scene: Option<Arc<TraceScene>>,
    key: String,
    resolved: Option<(u32, Output)>,
    /// When the tracer last took in changed textures (egui time, seconds).
    last_sync: f64,
    #[cfg(test)]
    resets: u32,
    #[cfg(test)]
    sampling_passes: u32,
}

/// Traced geometry and the key of what it was built from.
type Geometry = (String, Arc<Mesh>, Arc<Bvh>);

/// Rendering mode state kept by the app.
#[derive(Default)]
pub struct RenderView {
    project_id: Option<u64>,
    job: Option<Job>,
    gpu: Option<GpuView>,
    /// A submitted save that outlived this project's GPU view.
    retired_save: Option<Arc<Mutex<Read>>>,
    /// Why the GPU tracer cannot take the scene of this key (a limit: the CPU renders it instead).
    gpu_error: Option<(String, String)>,
    /// A failed GPU request stays on the GPU so the retained image can still be saved.
    gpu_failure: Option<((String, Output), String)>,
    cpu_error: Option<((String, Output), String)>,
    /// The last effect resolve failure. It is visible only while those settings are selected.
    cpu_effect_error: Option<(Output, String)>,
    texture: Option<TextureHandle>,
    motion: Motion,
    shown: Option<(u32, u32, Vec<u8>)>,
    shown_output: Option<Output>,
    paused_at: Option<f64>,
    time_unit: TimeUnit,
    samples: u32,
    elapsed: f64,
    /// The traced geometry (displaced or not) and what it was built from: changes to the display
    /// alone don't rebuild it.
    geometry: Mutex<Option<Geometry>>,
    /// The traced environment and what it was built from (see [`EnvKey`]): building one takes a
    /// while, and changes to scene settings can reuse it.
    env: Mutex<Option<(EnvKey, Arc<EnvImage>)>>,
}

/// The environment name and allocation identity of its imported image.
type EnvKey = (String, Option<Weak<ImageRes>>);

/// Viewport resolution of a CPU render (the web renders at half size: it has one thread).
fn render_size(rect: Rect) -> (u32, u32) {
    let scale = if cfg!(target_arch = "wasm32") { 0.5 } else { 1.0 };
    ((rect.width() * scale).max(16.0) as u32, (rect.height() * scale).max(16.0) as u32)
}

/// Advance only the CPU composites needed by the selected tracer. The viewport may own
/// these materials on the GPU, so its ordinary CPU update can leave them dirty indefinitely.
fn prepare_cpu_materials(session: &mut texturecraft_engine::Session, height_only: bool) -> bool {
    let needs_tiles = |session: &texturecraft_engine::Session, ts: usize| {
        let cache = &session.caches[ts];
        (!cache.dirty.is_empty() || !cache.settle.is_empty())
            && (!height_only
                || (session.doc.project.texture_sets.get(ts).is_some_and(|set| set.atlas_height_strength() != 0.0)
                    && cache.composite.channels.contains_key(&Channel::Height)))
    };
    let pending: Vec<_> = (0..session.caches.len()).filter(|&ts| needs_tiles(session, ts)).collect();
    if pending.is_empty() {
        return true;
    }

    #[cfg(not(target_arch = "wasm32"))]
    let ready = {
        let waiting = |cache: &texturecraft_engine::SetCache| cache.size.0.max(cache.size.1) > 1024 && !cache.dilation.is_ready();
        let ready: Vec<_> = pending.iter().copied().filter(|&ts| !waiting(&session.caches[ts])).collect();
        if let Some(&ts) = pending.iter().find(|&&ts| waiting(&session.caches[ts])) {
            session.caches[ts].dilation.prepare_on_worker();
        }

        ready
    };
    #[cfg(target_arch = "wasm32")]
    let ready = &pending;
    if !ready.is_empty() {
        session.update_for_view_where(2.0, crate::now_ms, Default::default(), |ts| ready.contains(&ts));
    }
    !pending.iter().any(|&ts| needs_tiles(session, ts))
}

/// Build a scene while retaining unchanged geometry and the decoded environment.
fn trace_scene(app: &TextureCraftApp, cpu_materials: bool) -> TraceScene {
    let session = &app.session;
    let display = &session.doc.project.display;
    let revisions = composite_revisions(session, display.displacement);
    let strengths: Vec<f32> = session.doc.project.texture_sets.iter().map(|set| set.atlas_height_strength()).collect();
    let key = format!("{}|{revisions:?}|{strengths:?}|{}", session.mesh_id, display.displacement);
    let mut cached = app.render.geometry.lock().unwrap_or_else(PoisonError::into_inner);
    let geometry = cached.as_ref().filter(|(cached_key, ..)| *cached_key == key);
    let need_height = display.displacement && geometry.is_none();
    let mut sets: Vec<TraceSet> = session
        .doc
        .project
        .texture_sets
        .iter()
        .enumerate()
        .filter_map(|(ts, set)| {
            let cache = session.caches.get(ts)?;
            let height_strength = set.atlas_height_strength();
            let composite = if cpu_materials || (need_height && height_strength != 0.0 && cache.composite.channels.contains_key(&Channel::Height)) {
                cache.composite.clone()
            } else {
                // The GPU tracer copies material textures from the viewport
                Composite::with_size(&[], cache.size.0, cache.size.1)
            };
            Some(TraceSet {
                material: set.material,
                composite,
                height_strength,
                height_y_factor: set.atlas_height_y_factor(),
                height_in_normal: set.height_in_normal(),
                height_to_normal: set.height_to_normal,
            })
        })
        .collect();
    let (mesh, bvh) = match geometry {
        Some((_, mesh, bvh)) => (mesh.clone(), bvh.clone()),
        _ => {
            let (mesh, bvh) = trace_geometry(&session.mesh, &session.bvh, &sets, display);
            *cached = Some((key, mesh.clone(), bvh.clone()));
            (mesh, bvh)
        }
    };
    drop(cached);
    if !cpu_materials {
        for set in &mut sets {
            set.composite.channels.clear();
        }
    }

    let env_image = display.environment_resource().and_then(|n| session.images.get(n));
    let mut env_cached = app.render.env.lock().unwrap_or_else(PoisonError::into_inner);
    let current_source = env_image.map(Arc::as_ptr);
    let env = match env_cached.as_ref() {
        Some(((name, source), environment)) if *name == display.environment && source.as_ref().map(Weak::as_ptr) == current_source => environment.clone(),
        _ => {
            let environment = Arc::new(TraceScene::display_env(display, env_image.map(|image| image.as_ref())));

            // Reserve the address used in the scene key while allowing removed pixels to drop
            let env_key = (display.environment.clone(), env_image.map(Arc::downgrade));
            *env_cached = Some((env_key, environment.clone()));
            environment
        }
    };

    TraceScene::for_display_env(mesh, bvh, sets, display, env)
}

fn settings(app: &TextureCraftApp) -> TraceSettings {
    TraceSettings { bounces: app.ui.render.bounces }
}

fn display(app: &TextureCraftApp) -> TraceDisplay {
    TraceDisplay { denoise: app.ui.render.denoise, background: app.ui.prefs.background, ..TraceDisplay::from_display(&app.session.doc.project.display) }
}

fn output(app: &TextureCraftApp) -> Output {
    let display = display(app);
    (display.denoise, display.effects)
}

fn budget(app: &TextureCraftApp) -> Budget {
    Budget { samples: app.ui.render.max_samples.clamp(1, texturecraft_render::trace::MAX_TRACE_SAMPLES), seconds: app.ui.render.max_seconds.max(0.0) }
}

fn request(app: &TextureCraftApp) -> Request {
    Request { budget: budget(app), output: output(app), paused: app.render.is_paused() }
}

fn work(app: &TextureCraftApp, size: (u32, u32)) -> Result<Work, String> {
    let tracer = Tracer::try_new(size.0, size.1)?;
    Ok(Work {
        scene: trace_scene(app, true),
        camera: app.session.camera,
        settings: settings(app),
        display: display(app),
        tracer,
        elapsed: 0.0,
        resolved: None,
        failed: None,
        in_pass: false,
    })
}

fn composite_revisions(session: &texturecraft_engine::Session, composites: bool) -> Vec<(u64, u64)> {
    if composites { session.caches.iter().map(|cache| (cache.revision, cache.material_revision)).collect() } else { Vec::new() }
}

/// What the traced scene depends on. CPU consumers also track material edits made while
/// compositing runs on the GPU, where the CPU cache's revision does not advance.
fn scene_key(session: &texturecraft_engine::Session, composites: bool) -> String {
    let revisions = composite_revisions(session, composites);
    let sets: Vec<_> = session
        .doc
        .project
        .texture_sets
        .iter()
        .map(|set| (set.material, set.atlas_height_strength(), set.atlas_height_y_factor(), set.height_in_normal(), set.height_to_normal))
        .collect();

    let mut display = session.doc.project.display.clone();
    let env_image = display.environment_resource().and_then(|name| session.images.get(name)).map(Arc::as_ptr);

    // The display effects can resolve the same samples again
    display.post_effects = false;
    (display.bloom, display.vignette, display.sharpen, display.grain) = (0.0, 0.0, 0.0, 0.0);

    format!("{}|{revisions:?}|{sets:?}|{env_image:?}|{display:?}", session.mesh_id)
}

/// [`scene_key`] of the GPU render. It takes texture changes in by copying the display textures
/// when their content changes (throttled while textures load, see [`take_in_textures`]), so the
/// composites only count when they displace the geometry. Restarting on every composited chunk
/// would rebuild the scene and reset the render every frame of a load.
fn gpu_scene_key(session: &texturecraft_engine::Session) -> String {
    scene_key(session, session.doc.project.display.displacement)
}

/// What the render of scene `scene_key` depends on; a change restarts it.
fn key(app: &TextureCraftApp, scene_key: &str, size: (u32, u32)) -> String {
    format!("{scene_key}|{:?}|{size:?}|{:?}|{:?}", app.session.camera, settings(app), app.ui.prefs.background)
}

fn start(app: &TextureCraftApp, ctx: &egui::Context, key: String, size: (u32, u32)) -> Result<Job, String> {
    let latest = Arc::new(Mutex::new(None));
    let work = work(app, size)?;
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut work = work;
        let cancel = Arc::new(AtomicBool::new(false));
        let requested = Arc::new(Mutex::new(request(app)));
        let settings = requested.clone();
        let (wake, requests) = mpsc::sync_channel(1);
        let (out, stop, ctx) = (latest.clone(), cancel.clone(), ctx.clone());
        std::thread::Builder::new()
            .name("texturecraft-render".into())
            .spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    let request = *settings.lock().unwrap_or_else(PoisonError::into_inner);
                    if let Some(frame) = work.advance(request, crate::now_ms) {
                        if stop.load(Ordering::Acquire) {
                            return;
                        }

                        *out.lock().unwrap_or_else(PoisonError::into_inner) = Some(frame);
                        ctx.request_repaint();
                    } else if !work.running(request) && requests.recv().is_err() {
                        return;
                    }
                }
            })
            .map_err(|error| error.to_string())?;

        Ok(Job { key, latest, cancel, requested, wake })
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = ctx;
        Ok(Job { key, latest, work })
    }
}

/// Draw Rendering mode over the 3D view in `rect` (navigation is handled by the 3D view).
pub fn show(app: &mut TextureCraftApp, ui: &mut Ui, rect: Rect) {
    let on_gpu = (app.render.is_paused() || !app.ui.render.cpu) && show_gpu(app, ui, rect);
    if !on_gpu {
        if !app.render.is_paused() && retire_gpu(app) {
            ui.ctx().request_repaint();
        }
        show_cpu(app, ui, rect);
    }
    overlay(app, ui, rect, on_gpu);
}

/// Advance the CPU render and keep the last completed image visible during restarts.
fn show_cpu(app: &mut TextureCraftApp, ui: &mut Ui, rect: Rect) {
    let ctx = ui.ctx();
    let request = request(app);
    if request.paused || gpu_time_blocked(app) {
        // Keep the shown CPU frame and let the worker retain its accumulation until CPU sampling resumes
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(job) = &app.render.job {
            job.notify(Request { paused: true, ..request });
        }
        paint(ui, rect, app.render.texture.as_ref().map(TextureHandle::id));
        return;
    }

    if !prepare_cpu_materials(&mut app.session, false) {
        app.render.job = None;
        app.render.shown = None;
        app.render.cpu_effect_error = None;
        paint(ui, rect, app.render.texture.as_ref().map(TextureHandle::id));
        ctx.request_repaint();
        return;
    }

    // Material edits restart the CPU tracer because it reads the composites
    let size = render_size(rect);
    let render_key = key(app, &scene_key(&app.session, true), size);
    if app.render.cpu_error.as_ref().is_some_and(|((key, output), _)| *key == render_key && *output == request.output) {
        paint(ui, rect, app.render.texture.as_ref().map(TextureHandle::id));
        return;
    }

    app.render.cpu_error = None;
    if app.render.job.as_ref().is_none_or(|job| job.key != render_key) {
        app.render.job = None;
        app.render.shown = None;
        app.render.samples = 0;
        app.render.elapsed = 0.0;
        app.render.cpu_effect_error = None;
        match start(app, ctx, render_key.clone(), size) {
            Ok(job) => app.render.job = Some(job),
            Err(error) => {
                app.render.cpu_error = Some(((render_key, request.output), error));
                paint(ui, rect, app.render.texture.as_ref().map(TextureHandle::id));
                return;
            }
        }
    }

    if let Some(job) = app.render.job.as_mut() {
        #[cfg(not(target_arch = "wasm32"))]
        job.notify(request);
        #[cfg(target_arch = "wasm32")]
        {
            if let Some(frame) = job.work.advance(request, crate::now_ms) {
                *job.latest.lock().unwrap_or_else(PoisonError::into_inner) = Some(frame);
            }
            if job.work.running(request) {
                ctx.request_repaint();
            }
        }
        let latest = job.latest.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(result) = latest {
            let frame = match result {
                Ok(frame) => frame,
                Err((failed, error)) => {
                    // Native requests can coalesce away a change before the worker sees it
                    app.render.cpu_effect_error = Some((failed, error));
                    paint(ui, rect, app.render.texture.as_ref().map(TextureHandle::id));
                    return;
                }
            };

            // The new frame supersedes the old export before allocating the upload pixels
            app.render.shown = None;
            let mut pixels = Vec::new();
            if let Err(error) = pixels.try_reserve_exact(frame.rgba.len() / 4) {
                app.render.cpu_error = Some(((job.key.clone(), frame.output), error.to_string()));
                app.render.job = None;
                if frame.output != request.output {
                    ctx.request_repaint();
                }

                paint(ui, rect, app.render.texture.as_ref().map(TextureHandle::id));
                return;
            }

            pixels.extend(frame.rgba.as_chunks::<4>().0.iter().map(|&[r, g, b, a]| Color32::from_rgba_unmultiplied(r, g, b, a)));
            let image = ColorImage::new([frame.width as usize, frame.height as usize], pixels);
            match app.render.texture.as_mut() {
                Some(texture) => texture.set(image, TextureOptions::LINEAR),
                None => app.render.texture = Some(ctx.load_texture("render-view", image, TextureOptions::LINEAR)),
            }
            if app.render.cpu_effect_error.as_ref().is_some_and(|(failed, _)| *failed == frame.output) {
                app.render.cpu_effect_error = None;
            }
            app.render.samples = frame.samples;
            app.render.elapsed = frame.elapsed;
            app.render.shown = Some((frame.width, frame.height, frame.rgba));
            app.render.shown_output = Some(frame.output);
        }
    }

    paint(ui, rect, app.render.texture.as_ref().map(TextureHandle::id));
}

/// Whether the view shows the render image rather than the "Starting render..." placeholder.
/// `has_image`: an earlier frame of this render is on screen. A restart (the camera moved) resets
/// the sample count to 0 but keeps that frame up, so orbiting doesn't flash the placeholder.
/// Only the very first frame, before anything was traced, has nothing to show.
fn show_image(has_image: bool, samples: u32) -> bool {
    has_image || samples > 0
}

/// The render, or a placeholder until its first samples.
fn paint(ui: &Ui, rect: Rect, texture: Option<egui::TextureId>) {
    let tk = Tokens::get(ui.ctx());
    let p = ui.painter_at(rect);
    match texture {
        Some(t) => {
            p.image(t, rect, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
        }
        None => {
            p.rect_filled(rect, 0.0, tk.viewport);
            p.text(rect.center(), egui::Align2::CENTER_CENTER, tr("Starting render..."), egui::FontId::proportional(14.0), tk.viewport_text);
        }
    }
}

fn gpu_timing_available(app: &TextureCraftApp, render: &egui_wgpu::RenderState) -> bool {
    app.render
        .gpu
        .as_ref()
        .map_or_else(|| GpuTime::supported(&render.device, &render.queue), |view| view.status.lock().unwrap_or_else(PoisonError::into_inner).time.can_measure())
}

/// Whether the selected GPU must hold this render because it cannot measure active time.
fn gpu_time_blocked(app: &TextureCraftApp) -> bool {
    !app.ui.render.cpu
        && budget(app).seconds > 0.0
        && !app.render.gpu_error.as_ref().is_some_and(|(failed_key, _)| *failed_key == gpu_scene_key(&app.session))
        && app.render_state.as_ref().is_some_and(|render| GpuTracer::supported(&render.device) && !gpu_timing_available(app, render))
}

/// A control can set the limit after the view has already queued its paint callback.
pub(crate) fn refresh_gpu_budget(app: &TextureCraftApp) {
    if !app.session.project_open || app.render.project_id.is_some_and(|id| id != app.session.project_id) {
        return;
    }

    let (Some(view), Some(render)) = (&app.render.gpu, &app.render_state) else { return };
    let capture = {
        let mut status = view.status.lock().unwrap_or_else(PoisonError::into_inner);
        status.budget = budget(app);
        let blocked = status.time.blocked(status.budget);
        let capture = blocked && !status.time_blocked && show_image(view.has_image, status.samples);
        status.time_blocked = blocked;
        capture
    };
    if capture {
        view.copy_requested_image(render);
    }
}

/// Trace on the GPU; false when it can't (no compute shaders, or it failed on this scene).
fn show_gpu(app: &mut TextureCraftApp, ui: &Ui, rect: Rect) -> bool {
    let Some(render_state) = app.render_state.clone() else { return false };
    if !GpuTracer::supported(&render_state.device) {
        return false;
    }
    if let Some(view) = &app.render.gpu
        && view.status.lock().unwrap_or_else(PoisonError::into_inner).time.poll(&render_state.device)
    {
        ui.ctx().request_repaint();
    }
    refresh_gpu_budget(app);

    if app.render.is_paused() && show_still_gpu(app, ui, rect, &render_state) {
        return true;
    }
    if app.render.gpu_error.as_ref().is_some_and(|(failed_key, _)| *failed_key == gpu_scene_key(&app.session)) {
        return false;
    }
    if gpu_time_blocked(app) && app.render.gpu.as_ref().is_none_or(|view| !view.status.lock().unwrap_or_else(PoisonError::into_inner).time.available()) {
        return show_still_gpu(app, ui, rect, &render_state);
    }
    if app.render.is_paused() {
        return false;
    }

    let display = display(app);
    let output = (display.denoise, display.effects);
    if app.render.gpu_failure.as_ref().is_some_and(|((failed_key, failed_output), _)| *failed_output == output && *failed_key == gpu_scene_key(&app.session)) {
        return show_still_gpu(app, ui, rect, &render_state);
    }

    if app.session.doc.project.display.displacement && !prepare_cpu_materials(&mut app.session, true) {
        let shown = app.render.gpu.as_ref().filter(|view| view.has_image).map(|view| view.held.unwrap_or(view.texture));
        paint(ui, rect, shown);
        ui.ctx().request_repaint();
        return true;
    }

    // Preparing displacement can advance the composite revision used by the scene key
    let scene_key = gpu_scene_key(&app.session);
    app.render.gpu_error = None;
    app.render.gpu_failure = None;
    if app.render.gpu.is_none() {
        app.render.job = None;
        app.render.cpu_error = None;
        app.render.cpu_effect_error = None;
        app.render.texture = None;
        app.render.shown = None;
    }

    let ctx = ui.ctx().clone();
    let now = ctx.input(|i| i.time);
    let full = (rect.width().max(16.0) as u32, rect.height().max(16.0) as u32);
    let loading = app.gpu.as_ref().map_or_else(|| textures_loading(&app.session), |gpu| gpu.display_pending(&app.session));
    let moving = app.render.motion.moving(&app.session.camera, now, loading);
    if moving {
        // Come back and restore the full size once the camera has been still, even with no input
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(MOTION_SETTLE_S));
    }

    let size = traced_size(full, moving);
    let key = key(app, &scene_key, size);
    let mut previous = app.render.gpu.take();
    if let Some(view) = previous.as_mut() {
        // Read the completed callback before resizing replaces its status
        view.has_image |= view.status.lock().unwrap_or_else(PoisonError::into_inner).samples > 0;
    }

    let mut view = match previous {
        Some(view) if view.size == size => view,
        old => {
            if let Some(old) = &old {
                old.status.lock().unwrap_or_else(PoisonError::into_inner).paused = true;
            }
            let out = GpuTracer::output_texture(&render_state.device, size.0, size.1);
            let out_view = out.create_view(&Default::default());

            // A submitted readback owns its pixels across successive resizes
            let read = old
                .as_ref()
                .filter(|view| matches!(*view.read.lock().unwrap_or_else(PoisonError::into_inner), Read::Copied(_) | Read::Mapping(_)))
                .map(|view| view.read.clone())
                .unwrap_or_default();

            // A resized view keeps its scene and the last picture until the new texture resolves
            let old_has_image = old.as_ref().is_some_and(|previous| previous.has_image);
            let old_spp = old.as_ref().map_or(1, |previous| rescale_spp(previous.spp, previous.size, size));
            let mut held_since = old.as_ref().map_or(now, |previous| previous.held_since);
            let mut held = None;
            let mut held_out = None;
            let (texture, scene_key, scene, spp_control) = match old {
                Some(old) if old.has_image => {
                    let mut renderer = render_state.renderer.write();
                    if old.held.is_some() {
                        renderer.free_texture(&old.texture);
                        held = old.held;
                        held_out = old.held_out;
                    } else {
                        held = Some(old.texture);
                        held_out = Some(old.out);
                        held_since = now;
                    }
                    (renderer.register_native_texture(&render_state.device, &out_view, wgpu::FilterMode::Linear), old.scene_key, old.scene, old.spp_control)
                }
                Some(old) => {
                    let mut renderer = render_state.renderer.write();
                    if let Some(texture) = old.held {
                        renderer.free_texture(&texture);
                    }

                    renderer.update_egui_texture_from_wgpu_texture(&render_state.device, &out_view, wgpu::FilterMode::Linear, old.texture);
                    (old.texture, old.scene_key, old.scene, old.spp_control)
                }
                None => (
                    render_state.renderer.write().register_native_texture(&render_state.device, &out_view, wgpu::FilterMode::Linear),
                    scene_key.clone(),
                    Arc::new(trace_scene(app, false)),
                    SppControl::default(),
                ),
            };

            GpuView {
                size,
                scene_key,
                scene,
                key: String::new(),
                out,
                out_view,
                texture,
                status: Arc::new(Mutex::new(GpuStatus { time: GpuTime::new(&render_state.device, &render_state.queue), ..Default::default() })),
                spp: old_spp,
                spp_control,
                read,
                has_image: old_has_image,
                held,
                held_out,
                held_since,
            }
        }
    };

    let budget = budget(app);
    let (samples, elapsed, sampling, error) = {
        let mut status = view.status.lock().unwrap_or_else(PoisonError::into_inner);
        status.paused = false;
        status.budget = budget;
        if view.key != key {
            status.samples = 0;
        }
        let elapsed = if status.samples > 0 { status.time.elapsed() } else { 0.0 };
        let sampling = status.time.remaining(budget, status.samples) > 0;

        (status.samples, elapsed, sampling, status.error.take())
    };

    // An error belongs to the scene and effect settings the callback received
    if let Some((failed_output, error)) = error.filter(|(failed_output, _)| view.key == key && *failed_output == output) {
        if texturecraft_render::gpu_memory::is_device_error(&error) {
            log::error!("GPU path tracing failed: {error}");
            app.toast(trf("The GPU couldn't render this scene: {error}", &[("error", &error)]), true);
            app.render.gpu_failure = Some(((scene_key, failed_output), error));
            paint(ui, rect, show_image(view.has_image, samples).then_some(view.held.unwrap_or(view.texture)));
            app.render.gpu = Some(view);
            return true;
        }

        log::warn!("GPU path tracing cannot take this scene, rendering on the CPU: {error}");
        app.render.gpu_error = Some((scene_key, error));
        app.render.gpu = Some(view);
        return false;
    }

    view.key.clone_from(&key);
    if view.scene_key != scene_key {
        view.scene = Arc::new(trace_scene(app, false));
        view.scene_key = scene_key;
    }

    if sampling {
        // Loading time includes compositing, so it cannot reliably steer the tracer's sample count
        view.spp = if loading { view.spp.min(LOADING_MAX_SPP) } else { view.spp_control.next(view.spp, f64::from(ctx.input(|i| i.stable_dt))) };
        ctx.request_repaint();
    }

    app.render.samples = samples;
    app.render.elapsed = elapsed;
    if poll_read(app, &render_state.device, &view.read) {
        ctx.request_repaint();
    }

    let callback = TraceCallback {
        key,
        scene: view.scene.clone(),
        camera: app.session.camera,
        settings: settings(app),
        display,
        spp: view.spp,
        loading,
        now,
        size,
        out: view.out.clone(),
        out_view: view.out_view.clone(),
        status: view.status.clone(),
        read: view.read.clone(),
        ctx: ctx.clone(),
    };
    ui.painter().add(egui_wgpu::Callback::new_paint_callback(rect, callback));
    if let Some(held) = view.held
        && samples > 0
    {
        let smaller = view.held_out.as_ref().is_some_and(|image| u64::from(image.width()) * u64::from(image.height()) < u64::from(size.0) * u64::from(size.1));
        let elapsed = now - view.held_since;
        if smaller && holds_previous(samples, elapsed) {
            // A render capped below the hold threshold still needs a frame to release the image
            ctx.request_repaint_after(std::time::Duration::from_secs_f64((SETTLE_HOLD_MAX_S - elapsed).max(0.0)));
        } else {
            render_state.renderer.write().free_texture(&held);
            view.held = None;
            view.held_out = None;
        }
    }

    paint(ui, rect, show_image(view.has_image, samples).then_some(view.held.unwrap_or(view.texture)));
    app.render.gpu = Some(view);
    true
}

fn show_still_gpu(app: &mut TextureCraftApp, ui: &Ui, rect: Rect, render: &egui_wgpu::RenderState) -> bool {
    let Some(mut view) = app.render.gpu.take() else { return false };
    let held = {
        let status = view.status.lock().unwrap_or_else(PoisonError::into_inner);
        view.has_image |= status.samples > 0;
        app.render.samples = status.samples;
        app.render.elapsed = status.time.elapsed();
        status.held()
    };
    paint(ui, rect, view.has_image.then_some(view.held.unwrap_or(view.texture)));

    if view.has_image || !held {
        view.copy_requested_image(render);
    }
    if poll_read(app, &render.device, &view.read) && !matches!(*view.read.lock().unwrap_or_else(PoisonError::into_inner), Read::Wanted) {
        ui.ctx().request_repaint();
    }
    app.render.gpu = Some(view);
    true
}

/// Advance "Save render..." on the GPU: map the copy once its frame was submitted, then save.
/// True while it is pending.
fn poll_read(app: &mut TextureCraftApp, device: &wgpu::Device, read: &Mutex<Read>) -> bool {
    let mut read = read.lock().unwrap_or_else(PoisonError::into_inner);
    let pixels = match std::mem::take(&mut *read) {
        Read::Copied(r) => {
            r.map();
            *read = Read::Mapping(r);
            None
        }
        Read::Mapping(r) => {
            // Native backends need polling to run map callbacks
            let _ = device.poll(wgpu::PollType::Poll);
            match r.take() {
                Some(px) => Some(px),
                None => {
                    *read = Read::Mapping(r);
                    None
                }
            }
        }
        other => {
            *read = other;
            None
        }
    };
    let pending = !matches!(*read, Read::Idle);
    drop(read);
    match pixels {
        Some(Some((width, height, pixels))) => {
            let png = crate::control::encode_png(width, height, pixels).map(|(_, _, png)| png);
            save(app, png);
        }
        Some(None) => report_gpu_read_error(app),
        None => {}
    }
    pending
}

fn report_gpu_read_error(app: &mut TextureCraftApp) {
    app.toast(tr("Couldn't read the render back from the GPU"), true);
}

pub(crate) fn prepare_viewport(app: &mut TextureCraftApp, ctx: &egui::Context) {
    sync_project(app);
    let Some(read) = app.render.retired_save.take() else { return };
    let Some(device) = app.render_state.as_ref().map(|render| render.device.clone()) else {
        report_gpu_read_error(app);
        return;
    };
    if poll_read(app, &device, &read) {
        app.render.retired_save = Some(read);
        ctx.request_repaint();
    }
}

/// Adds samples on the GPU and resolves them into the shown texture.
struct TraceCallback {
    key: String,
    scene: Arc<TraceScene>,
    camera: OrbitCamera,
    settings: TraceSettings,
    display: TraceDisplay,
    spp: u32,
    /// Textures are still loading (see [`LOADING_RESTART_S`]) and the egui time of this frame.
    loading: bool,
    now: f64,
    size: (u32, u32),
    out: wgpu::Texture,
    out_view: wgpu::TextureView,
    status: Arc<Mutex<GpuStatus>>,
    read: Arc<Mutex<Read>>,
    ctx: egui::Context,
}

impl TraceCallback {
    /// Synchronize scene data, add samples and resolve the frame for the UI.
    fn run(
        &self,
        state: &mut TraceState,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        renderer: &Renderer,
        status: &mut GpuStatus,
    ) -> Result<(), String> {
        let tracer = &mut state.tracer;
        if !state.scene.as_ref().is_some_and(|scene| Arc::ptr_eq(scene, &self.scene)) {
            tracer.set_scene(device, queue, &self.scene)?;
            state.scene = Some(self.scene.clone());
        }

        let sync_textures = take_in_textures(self.loading, self.now, state.last_sync);
        if sync_textures {
            state.last_sync = self.now;
        }
        if (sync_textures && tracer.sync_materials(device, queue, encoder, renderer)?) || state.key != self.key {
            tracer.reset(device, encoder, self.size.0, self.size.1)?;
            #[cfg(test)]
            {
                state.resets += 1;
            }
            state.key.clone_from(&self.key);
            state.resolved = None;
            status.time.reset();
            status.time_blocked = status.time.blocked(status.budget);
        }

        if status.time_blocked {
            return Ok(());
        }

        let samples = tracer.samples();
        let spp = self.spp.min(status.time.remaining(status.budget, samples));
        let traced = spp > 0 && tracer.pass_with_timestamps(device, queue, encoder, &self.camera, &self.settings, (spp, status.time.writes(0)));
        #[cfg(test)]
        if traced {
            state.sampling_passes += 1;
        }

        let output = (tracer.samples(), (self.display.denoise, self.display.effects));
        let needs_resolve = state.resolved != Some(output);
        if needs_resolve && status.time.pending() {
            // A display-only update also needs the timestamp slot. A current display can still be saved.
            return Ok(());
        }
        let resolved = needs_resolve
            && tracer.resolve_with_timestamps(device, queue, encoder, &self.display, &self.out_view, status.time.writes(if traced { 2 } else { 0 }));
        if resolved {
            state.resolved = Some(output);
        }
        if traced || resolved {
            status.time.submit(encoder, traced && resolved);
            self.ctx.request_repaint();
        }

        let mut read = self.read.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(*read, Read::Wanted) {
            *read = Read::Copied(Readback::new(device, encoder, &self.out));
        }

        Ok(())
    }
}

impl CallbackTrait for TraceCallback {
    /// Submit tracing work and report its samples or failure to the next UI frame.
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen: &ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let mut status = self.status.lock().unwrap_or_else(PoisonError::into_inner);
        // A capable device may recover an unknown duration when scene synchronization starts a new accumulation
        if status.paused || (status.time_blocked && !status.time.available()) {
            return Vec::new();
        }

        // The painter can discard its surface encoder after prepare. Tracer samples and
        // resolved output persist across frames, so submit them and any Save copy together
        // even without timestamps before a later frame can reuse or retire them.
        let descriptor = wgpu::CommandEncoderDescriptor { label: Some("tc_render") };
        let mut render_encoder = device.create_command_encoder(&descriptor);
        let encoder = &mut render_encoder;
        let state = match resources.remove::<TraceState>() {
            Some(trace_state) => Ok(trace_state),
            None => GpuTracer::new(device).map(|tracer| TraceState {
                tracer,
                scene: None,
                key: String::new(),
                resolved: None,
                last_sync: f64::MIN,
                #[cfg(test)]
                resets: 0,
                #[cfg(test)]
                sampling_passes: 0,
            }),
        };
        let result = state.and_then(|mut trace_state| {
            let render_result = match resources.get_mut::<crate::gpu::GpuState>() {
                Some(gpu) => {
                    let result = match self.run(&mut trace_state, device, queue, encoder, &gpu.renderer, &mut status) {
                        // Out of GPU memory: free the compositor's cached inputs and the traced scene, then try once more
                        Err(error) if texturecraft_render::gpu_memory::is_out_of_memory(&error) => {
                            log::warn!("GPU path tracing ran out of memory, freeing cached GPU inputs and retrying: {error}");
                            gpu.renderer.release_all_composite_inputs();
                            trace_state.tracer.release();
                            (trace_state.scene, trace_state.resolved) = (None, None);
                            trace_state.key.clear();
                            trace_state.last_sync = f64::MIN;
                            self.run(&mut trace_state, device, queue, encoder, &gpu.renderer, &mut status)
                        }
                        result => result,
                    };
                    gpu.report_cache_usage();
                    result
                }
                None => Err("the viewport renderer is missing".into()),
            };

            let samples = trace_state.tracer.samples();
            resources.insert(trace_state);
            render_result.map(|()| samples)
        });
        queue.submit([render_encoder.finish()]);
        match result {
            Ok(samples) => status.samples = samples,
            Err(error) => status.error = Some(((self.display.denoise, self.display.effects), error)),
        }

        Vec::new()
    }

    fn paint(&self, _info: egui::PaintCallbackInfo, _pass: &mut wgpu::RenderPass<'static>, _resources: &CallbackResources) {}
}

/// Free the GPU render and return its save state, which owns any submitted readback.
fn release_gpu(app: &mut TextureCraftApp) -> Option<Arc<Mutex<Read>>> {
    let view = app.render.gpu.take()?;
    // Disarm any callback queued before this view was retired
    view.status.lock().unwrap_or_else(PoisonError::into_inner).paused = true;
    if let Some(render_state) = &app.render_state {
        let mut renderer = render_state.renderer.write();
        renderer.free_texture(&view.texture);
        if let Some(held) = view.held {
            renderer.free_texture(&held);
        }

        if let Some(state) = renderer.callback_resources.get_mut::<TraceState>() {
            state.tracer.release();
            (state.scene, state.resolved) = (None, None);
            state.key.clear();

            // The materials went with the release: the next render takes textures in at once
            state.last_sync = f64::MIN;
        }
    }
    Some(view.read)
}

fn retire_gpu(app: &mut TextureCraftApp) -> bool {
    let Some(read) = release_gpu(app) else { return false };
    let submitted = match *read.lock().unwrap_or_else(PoisonError::into_inner) {
        Read::Idle => return false,
        Read::Wanted => false,
        Read::Copied(_) | Read::Mapping(_) => true,
    };
    if submitted && app.render_state.is_some() && app.render.retired_save.is_none() {
        app.render.retired_save = Some(read);
        true
    } else {
        report_gpu_read_error(app);
        false
    }
}

fn sync_project(app: &mut TextureCraftApp) {
    let project_id = app.session.project_open.then_some(app.session.project_id);
    if app.render.project_id.is_some() && app.render.project_id != project_id {
        let _ = release_gpu(app);
        app.render = RenderView::default();
    }
    app.render.project_id = project_id;
}

pub(crate) fn set_paused(app: &mut TextureCraftApp, ctx: &egui::Context, paused: bool) {
    sync_project(app);
    if app.render.is_paused() == paused {
        return;
    }

    let now = ctx.input(|input| input.time);
    if paused {
        app.render.paused_at = Some(now);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(job) = &app.render.job {
            job.notify(request(app));
        }
        if let Some(view) = &app.render.gpu {
            let has_image = {
                let mut status = view.status.lock().unwrap_or_else(PoisonError::into_inner);
                status.paused = true;
                show_image(view.has_image, status.samples)
            };
            // The paused callback will skip the queued save along with the trace work
            if has_image && let Some(render) = &app.render_state {
                view.copy_requested_image(render);
            }
        }
    } else if let Some(paused_at) = app.render.paused_at.take() {
        let duration = (now - paused_at).max(0.0);
        app.render.motion.resume_after(duration);
        if let Some(view) = &mut app.render.gpu {
            view.held_since += duration;
        }
    }
    // Resume only wakes a backend once it has checked the current scene key
    ctx.request_repaint();
}

/// The render status and settings card in the top-left corner.
fn overlay(app: &mut TextureCraftApp, ui: &mut Ui, rect: Rect, on_gpu: bool) {
    const INSET_PT: f32 = 12.0;
    const PANEL_WIDTH_PT: f32 = 250.0;
    const STATUS_FONT_PT: f32 = 11.0;
    const PROGRESS_HEIGHT_PT: f32 = 4.0;

    let tokens = Tokens::get(ui.ctx());
    let card = Rect::from_min_size(rect.min + vec2(INSET_PT, INSET_PT), vec2(PANEL_WIDTH_PT, rect.height()));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(card).layout(egui::Layout::top_down(egui::Align::Min)));
    egui::Frame::popup(child.style()).show(&mut child, |ui| {
        ui.set_width(PANEL_WIDTH_PT - 2.0 * INSET_PT);

        let budget = budget(app);
        let max = budget.samples;
        let running = budget.remaining(app.render.samples, app.render.elapsed) > 0;
        let paused = app.render.is_paused();
        let blocked = gpu_time_blocked(app);
        let untimed_gpu = on_gpu && app.render_state.as_ref().is_some_and(|r| !gpu_timing_available(app, r));
        ui.label(RichText::new(tr("RENDERING")).size(STATUS_FONT_PT).strong());
        let template = match (running, on_gpu) {
            (true, true) => n_("Rendering on GPU: {n} / {max} samples, {s} s"),
            (true, false) => n_("Rendering on CPU: {n} / {max} samples, {s} s"),
            (false, true) => n_("Done on GPU: {n} / {max} samples, {s} s"),
            (false, false) => n_("Done on CPU: {n} / {max} samples, {s} s"),
        };
        let requested_output = output(app);
        let cpu_error = app
            .render
            .cpu_error
            .as_ref()
            .filter(|((_, failed_output), _)| *failed_output == requested_output)
            .map(|(_, error)| error)
            .or_else(|| app.render.effect_error(requested_output));
        let cpu_has_error = cpu_error.is_some();
        let elapsed = format!("{:.1}", app.render.elapsed);
        let progress: &[(&str, &dyn std::fmt::Display)] = &[("n", &app.render.samples), ("max", &max), ("s", &elapsed)];
        let timing_unknown = blocked && app.render.gpu.as_ref().is_some_and(|view| view.status.lock().unwrap_or_else(PoisonError::into_inner).time.available());
        let timing_help = if timing_unknown {
            n_("GPU render time is unknown. Change the scene to restart, select Render on the CPU, or set Maximum time to zero.")
        } else {
            n_("GPU time limit unavailable. Select Render on the CPU or set Maximum time to zero.")
        };
        let status = match cpu_error {
            _ if paused && untimed_gpu => trf("Paused: {n} / {max} samples", progress),
            _ if paused => trf("Paused: {n} / {max} samples, {s} s", progress),
            _ if blocked => tr(timing_help).to_owned(),
            _ if running && untimed_gpu => trf("Rendering on GPU: {n} / {max} samples", progress),
            _ if untimed_gpu => trf("Done on GPU: {n} / {max} samples", progress),
            Some(error) if !on_gpu => trf("CPU render failed: {error}", &[("error", error)]),
            _ => trf(template, progress),
        };
        let line = ui.label(RichText::new(status).size(STATUS_FONT_PT).color(tokens.text_dim));
        if paused || blocked || (cpu_has_error && !on_gpu) {
            ui.ctx().accesskit_node_builder(line.id, |node| node.set_live(egui::accesskit::Live::Polite));
        }
        if paused && blocked {
            let help = ui.label(RichText::new(tr(timing_help)).size(STATUS_FONT_PT).color(tokens.text_dim));
            ui.ctx().accesskit_node_builder(help.id, |node| node.set_live(egui::accesskit::Live::Polite));
        }

        if let Some((_, e)) = app.render.gpu_error.as_ref().filter(|_| !on_gpu && !app.ui.render.cpu) {
            line.on_hover_text(trf("The GPU couldn't render this scene: {error}", &[("error", e)]));
        }
        if let Some((_, e)) = app.render.gpu_failure.as_ref().filter(|((_, failed_output), _)| on_gpu && *failed_output == requested_output) {
            ui.label(RichText::new(trf("The GPU couldn't render this scene: {error}", &[("error", e)])).size(STATUS_FONT_PT).color(tokens.danger));
        }

        ui.add(egui::ProgressBar::new((app.render.samples as f32 / max as f32).min(1.0)).desired_height(PROGRESS_HEIGHT_PT));
        ui.horizontal(|ui| {
            ui.label(tr("Samples"));
            let samples = ui.add(egui::DragValue::new(&mut app.ui.render.max_samples).range(1..=texturecraft_render::trace::MAX_TRACE_SAMPLES));
            ui.ctx().accesskit_node_builder(samples.id, |node| node.set_label(tr("Samples")));
            if samples.changed() {
                refresh_gpu_budget(app);
            }
            ui.label(tr("Bounces"));
            let bounces = ui.add(egui::DragValue::new(&mut app.ui.render.bounces).range(1..=texturecraft_render::trace::MAX_BOUNCES));
            ui.ctx().accesskit_node_builder(bounces.id, |node| node.set_label(tr("Bounces")));
        });
        time_limit(app, ui, budget);
        ui.checkbox(&mut app.ui.render.denoise, tr("Denoise")).on_hover_text(tr("Filter the remaining noise while keeping edges and texture detail"));
        if app.render_state.as_ref().is_some_and(|rs| GpuTracer::supported(&rs.device)) {
            ui.checkbox(&mut app.ui.render.cpu, tr("Render on the CPU")).on_hover_text(tr("Path trace on the processor instead of the graphics card (slower)"));
        }
        ui.horizontal_wrapped(|ui| {
            let pause_label = if paused { tr("Resume") } else { tr("Pause") };
            if ui.button(pause_label).clicked() {
                set_paused(app, ui.ctx(), !paused);
            }
            let ready = if on_gpu {
                app.render.gpu.as_ref().is_some_and(|view| {
                    (app.render.samples > 0 || ((paused || blocked) && view.has_image))
                        && matches!(*view.read.lock().unwrap_or_else(PoisonError::into_inner), Read::Idle)
                })
            } else {
                // A held CPU frame stays savable when the user changes output settings
                app.render.shown.is_some() && (paused || blocked || (!cpu_has_error && app.render.shown_output == Some(output(app))))
            };
            if ui.add_enabled(ready && app.render.retired_save.is_none(), egui::Button::new(tr("Save render..."))).clicked() {
                match app.render.gpu.as_ref().filter(|_| on_gpu) {
                    Some(g) => {
                        if let Some(render) = &app.render_state {
                            g.request_save(render);
                            ui.ctx().request_repaint();
                        }
                    }
                    None => {
                        let png = app.render.encode_shown_png();
                        save(app, png);
                    }
                }
            }
            if ui.button(tr("Back to painting")).clicked() {
                app.ui.mode = crate::state::Mode::Painting;
            }
        });
    });
}

fn time_limit(app: &mut TextureCraftApp, ui: &mut Ui, budget: Budget) {
    let seconds_per_unit = app.render.time_unit.seconds();
    let mut amount = budget.seconds / seconds_per_unit;
    ui.horizontal_wrapped(|ui| {
        ui.label(tr("Maximum time"));
        let time = ui
            .add(
                egui::DragValue::new(&mut amount)
                    .range(0.0..=f64::from(u32::MAX) / seconds_per_unit)
                    .max_decimals(3)
                    // Blur parses this text back into the value, so format it without rounding
                    .custom_formatter(|value, _| if value > 0.0 && value < 0.001 { format!("{value:e}") } else { value.to_string() }),
            )
            .on_hover_text(tr("Use zero for no time limit"));
        ui.ctx().accesskit_node_builder(time.id, |node| node.set_label(tr("Maximum time")));
        if time.changed() {
            app.ui.render.max_seconds = amount * seconds_per_unit;
            refresh_gpu_budget(app);
        }
        egui::ComboBox::from_label(tr("Time unit")).selected_text(app.render.time_unit.label()).show_ui(ui, |ui| {
            for unit in TimeUnit::ALL {
                ui.selectable_value(&mut app.render.time_unit, unit, unit.label());
            }
        });
    });
    if budget.seconds > 0.0 && !gpu_time_blocked(app) {
        let elapsed = format!("{:.1}", app.render.elapsed);
        let limit = budget.seconds;
        ui.label(trf("Render time: {elapsed} / {limit} s", &[("elapsed", &elapsed), ("limit", &limit)]));
    }
}

/// Save the shown render as PNG.
fn save(app: &mut TextureCraftApp, png: Option<Vec<u8>>) {
    let Some(png) = png else {
        app.toast(tr("Couldn't encode the render"), true);
        return;
    };

    let name = format!("{}_render.png", texturecraft_engine::formats::export::sanitize_file_stem(&app.session.doc.project.name));
    #[cfg(not(target_arch = "wasm32"))]
    {
        use crate::file_dialogs::{Bound, FileDialog};
        app.ask_file(FileDialog::save().filter(tr("PNG image"), &["png"]).file_name(name), Bound::App, move |app, paths| {
            let Some(path) = paths.first() else { return };
            match std::fs::write(path, &png) {
                Ok(()) => app.toast(trf("Saved {path}", &[("path", &path.display())]), false),
                Err(e) => app.toast(trf("Couldn't save the render: {error}", &[("error", &e)]), true),
            }
        });
    }
    #[cfg(target_arch = "wasm32")]
    match crate::web_files::download(&name, &png) {
        Ok(()) => app.toast(trf("Downloaded {name}", &[("name", &name)]), false),
        Err(e) => app.toast(trf("Couldn't save the render: {error}", &[("error", &e)]), true),
    }
}

impl RenderView {
    fn effect_error(&self, output: Output) -> Option<&String> {
        self.cpu_effect_error.as_ref().filter(|(failed, _)| *failed == output).map(|(_, error)| error)
    }

    pub(crate) fn is_paused(&self) -> bool {
        self.paused_at.is_some()
    }

    pub(crate) fn status(&self, app: &TextureCraftApp) -> serde_json::Value {
        let current = app.session.project_open && self.project_id == Some(app.session.project_id);
        serde_json::json!({
            "paused": current && self.is_paused(),
            "timeLimitBlocked": current && app.ui.mode == crate::state::Mode::Rendering && gpu_time_blocked(app),
            "samples": if current { self.samples } else { 0 },
            "elapsedSeconds": if current { self.elapsed } else { 0.0 },
        })
    }

    fn encode_shown_png(&mut self) -> Option<Vec<u8>> {
        let (width, height, pixels) = self.shown.take()?;
        let image = craft_image_codecs::Image::from_u8(width, height, craft_image_codecs::ChannelLayout::Rgba, pixels).ok()?;

        let png = crate::control::encode_png_image(&image);

        // Return the pixels to the view even when the encoder fails
        self.shown = Some((width, height, image.into_data()));
        png
    }

    pub fn is_active(&self) -> bool {
        self.is_paused() || self.job.is_some() || self.gpu.is_some() || self.texture.is_some() || self.cpu_error.is_some()
    }
}

/// Window > Views > Renderer Settings: what the path tracer is doing. It sets its samples per
/// frame by itself and uses the camera and environment from Display Settings.
pub(crate) fn settings_body(app: &mut TextureCraftApp, ui: &mut Ui) {
    sync_project(app);
    let tokens = Tokens::get(ui.ctx());
    let tracer = if app.render.gpu.is_some() || gpu_time_blocked(app) { tr("GPU") } else { tr("CPU") };
    ui.horizontal(|ui| {
        ui.label(tr("Tracer"));
        ui.label(RichText::new(tracer).color(tokens.text_dim));
    });
    ui.horizontal(|ui| {
        ui.label(tr("Samples"));
        ui.label(RichText::new(app.render.samples.to_string()).color(tokens.text_dim));
    });
    ui.add_space(6.0);
    ui.label(
        RichText::new(tr("The path tracer adds samples while the view stands still. Environment and camera come from Display Settings."))
            .color(tokens.text_dim),
    );
}

/// Stop rendering (leaving Rendering mode frees the worker, the GPU memory and the image).
pub fn stop(app: &mut TextureCraftApp) {
    sync_project(app);
    retire_gpu(app);
    app.render = RenderView { project_id: app.render.project_id, retired_save: app.render.retired_save.take(), ..RenderView::default() };
}
