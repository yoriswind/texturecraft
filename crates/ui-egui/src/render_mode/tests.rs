//! Rendering-mode cache and frame-lifecycle regressions.

use super::frame_floor::{FLOOR_FRAMES, FLOOR_RANGE_S, FrameFloor};
use super::spp_control::{MAX_SPP, SPP_GROW_PAUSE_FRAMES, SppControl, next_spp, rescale_spp};
use super::{
    LOADING_RESTART_S, MOTION_SETTLE_S, Motion, OrbitCamera, SETTLE_HOLD_MAX_S, SETTLE_HOLD_SAMPLES, gpu_scene_key, holds_previous, scene_key, show_image,
    take_in_textures, textures_loading, traced_size,
};
use texturecraft_engine::Session;
use texturecraft_engine::geom::primitives;

/// A small, fully composed sphere avoids unrelated texture-loading transitions.
fn session() -> Session {
    let mut session = Session::new_project("t", primitives::sphere(1.0, 16, 8), "builtin:sphere", None, 128).unwrap();
    session.update();

    session
}

/// Bump-strength edits invalidate GPU scene data even without displaced geometry.
#[test]
fn height_strength_changes_restart_the_gpu_scene_without_displacement() {
    let mut session = session();
    let before = gpu_scene_key(&session);
    assert!(!session.doc.project.display.displacement);

    texturecraft_engine::execute(&mut session, "textureSet.settings", &serde_json::json!({"heightStrength": 5.0})).unwrap();
    session.update();

    assert_ne!(gpu_scene_key(&session), before, "the GPU shader must receive the new bump strength");
}

/// A refused CPU resize releases the previous export pixels but keeps the displayed texture.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_failed_cpu_resize_cannot_save_the_previous_frame() {
    let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let harness = egui_kittest::Harness::builder()
        .with_context_setup(crate::framework::install_headless)
        .build_eframe(|context| crate::TextureCraftApp::new(context, session()));
    let context = harness.ctx.clone();
    let mut app = harness.into_state();
    app.render.shown = Some((1, 1, vec![0; 4]));
    let texture = context.load_texture("previous render", egui::ColorImage::filled([1, 1], egui::Color32::BLACK), egui::TextureOptions::LINEAR);
    let texture_id = texture.id();
    app.render.texture = Some(texture);
    let oversized = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::splat(u32::MAX as f32));

    let mut output = context.run_ui(Default::default(), |ui| super::show_cpu(&mut app, ui, oversized));
    output.textures_delta.clear();

    assert!(app.render.cpu_error.is_some(), "the replacement render refuses a dimension that cannot fit");
    assert!(app.render.shown.is_none(), "Save cannot reuse the previous render's pixels");
    assert_eq!(app.render.texture.as_ref().map(egui::TextureHandle::id), Some(texture_id));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn post_effect_edit_retries_a_failed_cpu_start() {
    let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let harness = egui_kittest::Harness::builder()
        .with_context_setup(crate::framework::install_headless)
        .build_eframe(|context| crate::TextureCraftApp::new(context, session()));
    let context = harness.ctx.clone();
    let mut app = harness.into_state();
    let oversized = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::splat(u32::MAX as f32));
    let draw = |app: &mut crate::TextureCraftApp| {
        context.run_ui(Default::default(), |ui| super::show_cpu(app, ui, oversized)).drop_without_applying_deltas();
    };
    draw(&mut app);
    let previous_error = "previous render failure";
    app.render.cpu_error.as_mut().unwrap().1 = previous_error.into();

    draw(&mut app);
    assert_eq!(app.render.cpu_error.as_ref().unwrap().1, previous_error, "an unchanged request does not retry a failed allocation");

    texturecraft_engine::execute(&mut app.session, "display.set", &serde_json::json!({"postEffects": true, "vignette": 1.0})).unwrap();
    draw(&mut app);

    assert!(app.render.cpu_error.as_ref().unwrap().1.contains("Not enough memory"), "the changed settings try to start the render again");
}

/// Leaving Rendering mode after its first allocation fails permits another attempt.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn leaving_a_failed_first_render_clears_its_error() {
    let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let harness = egui_kittest::Harness::builder()
        .with_context_setup(crate::framework::install_headless)
        .build_eframe(|context| crate::TextureCraftApp::new(context, session()));
    let context = harness.ctx.clone();
    let mut app = harness.into_state();
    let oversized = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::splat(u32::MAX as f32));

    app.ui.mode = crate::state::Mode::Rendering;
    context.run_ui(Default::default(), |ui| super::show_cpu(&mut app, ui, oversized)).textures_delta.clear();
    assert!(app.render.cpu_error.is_some());
    assert!(app.render.texture.is_none());

    app.ui.mode = crate::state::Mode::Painting;
    context.run_ui(Default::default(), |ui| crate::viewport::central(&mut app, ui)).textures_delta.clear();

    assert!(app.render.cpu_error.is_none(), "a new render of the same scene must be able to retry");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn replacing_a_paused_project_starts_a_fresh_render_in_the_same_mode() {
    let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let harness = egui_kittest::Harness::builder()
        .with_context_setup(crate::framework::install_headless)
        .build_eframe(|context| crate::TextureCraftApp::new(context, session()));
    let context = harness.ctx.clone();
    let mut app = harness.into_state();
    app.ui.mode = crate::state::Mode::Rendering;
    app.ui.hide_ui = true;
    app.ui.render.cpu = true;
    app.ui.render.max_samples = 1;
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(128.0, 96.0));
    let draw = |app: &mut crate::TextureCraftApp| {
        context
            .run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| crate::viewport::central(app, ui))
            .drop_without_applying_deltas();
    };
    let inspect =
        |app: &mut crate::TextureCraftApp| crate::control::handle(app, &context, "ui.inspect", &serde_json::Value::Null)["result"]["renderStatus"].clone();

    draw(&mut app);
    let previous_job = app.render.job.as_ref().unwrap().latest.clone();
    super::set_paused(&mut app, &context, true);
    let image = egui::ColorImage::filled([1, 1], egui::Color32::BLUE);
    let previous_texture = context.load_texture("old project", image, egui::TextureOptions::LINEAR);
    app.render.texture = Some(previous_texture.clone());
    app.render.shown_output = Some(super::output(&app));
    app.render.shown = Some((1, 1, vec![0, 0, 255, 255]));
    app.render.samples = 1;
    app.render.elapsed = 1.25;
    assert_eq!(inspect(&mut app), serde_json::json!({"paused": true, "samples": 1, "elapsedSeconds": 1.25, "timeLimitBlocked": false}));

    let previous_project = app.session.project_id;
    app.session = session();
    assert!(app.session.project_open && app.session.project_id != previous_project);
    assert_eq!(inspect(&mut app), serde_json::json!({"paused": false, "samples": 0, "elapsedSeconds": 0.0, "timeLimitBlocked": false}));

    draw(&mut app);
    assert_eq!(app.ui.mode, crate::state::Mode::Rendering);
    assert!(!app.render.is_paused(), "pausing the previous project must not pause the new project's render");
    assert!(!std::sync::Arc::ptr_eq(&previous_job, &app.render.job.as_ref().unwrap().latest));
    assert_ne!(app.render.texture.as_ref().map(egui::TextureHandle::id), Some(previous_texture.id()));
    assert!(app.render.shown.as_ref().is_none_or(|(width, _, _)| *width > 1), "the old frame cannot be saved from the replacement project");
}

#[test]
fn saving_a_cpu_frame_twice_preserves_its_pixels() {
    let pixels = vec![10, 20, 30, 255, 40, 50, 60, 255];
    let mut view = super::RenderView { shown: Some((2, 1, pixels.clone())), ..Default::default() };

    for _ in 0..2 {
        let png = view.encode_shown_png().unwrap();
        let decoded = craft_image_codecs::decode(&png).unwrap();

        assert_eq!(decoded.dimensions(), (2, 1));
        assert_eq!(decoded.to_rgba8(), pixels);
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn saving_a_paused_cpu_frame_uses_its_pixels_after_denoise_changes() {
    use egui_kittest::kittest::Queryable;

    let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut harness = egui_kittest::Harness::builder()
        .with_size(egui::vec2(1200.0, 900.0))
        .with_context_setup(crate::framework::install_headless)
        .build_eframe(|context| crate::TextureCraftApp::new(context, session()));
    let context = harness.ctx.clone();
    let pixels = vec![10, 20, 30, 255, 40, 50, 60, 255];
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("paused.png");
    let answer = path.clone();

    let app = harness.state_mut();
    app.ui.prefs.language = "en".into();
    app.ui.mode = crate::state::Mode::Rendering;
    app.ui.render.cpu = true;
    app.file_dialogs.set_override(Some(Box::new(move |_| crate::file_dialogs::Answer::Paths(vec![answer.clone()]))));
    super::set_paused(app, &context, true);
    let shown_output = super::output(app);
    app.render.shown = Some((2, 1, pixels.clone()));
    app.render.shown_output = Some(shown_output);
    app.render.samples = 1;
    app.render.texture =
        Some(context.load_texture("paused CPU frame", egui::ColorImage::from_rgba_unmultiplied([2, 1], &pixels), egui::TextureOptions::LINEAR));
    app.ui.render.denoise = !app.ui.render.denoise;
    assert_ne!(super::output(app), shown_output, "resume will request a different output");

    harness.run_steps(3);
    harness.get_by_role_and_label(egui::Role::Button, "Save render...").click();
    harness.run_steps(5);

    let decoded = craft_image_codecs::decode(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(decoded.dimensions(), (2, 1));
    assert_eq!(decoded.to_rgba8(), pixels);
    assert_eq!(harness.state().render.shown_output, Some(shown_output));
    assert!(harness.state().render.job.is_none(), "saving the retained frame does not start a render");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn post_effect_edits_update_the_finished_cpu_render_and_saved_pixels() {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let harness = egui_kittest::Harness::builder()
        .with_context_setup(crate::framework::install_headless)
        .build_eframe(|context| crate::TextureCraftApp::new(context, session()));
    let context = harness.ctx.clone();
    let mut app = harness.into_state();
    app.ui.render.max_samples = 2;
    app.ui.render.denoise = true;
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(48.0, 32.0));
    let frame = |app: &mut crate::TextureCraftApp| {
        let deadline = Instant::now() + Duration::from_secs(10);
        let effects = super::output(app);
        loop {
            context.run_ui(Default::default(), |ui| super::show_cpu(app, ui, rect)).drop_without_applying_deltas();
            assert!(app.render.cpu_error.is_none(), "{:?}", app.render.cpu_error);
            if app.render.samples == 2 && app.render.shown_output == Some(effects) {
                break;
            }

            assert!(Instant::now() < deadline, "the requested CPU frame never arrived");
            std::thread::yield_now();
        }
    };
    frame(&mut app);
    let job = app.render.job.as_ref().unwrap().latest.clone();
    let elapsed = app.render.elapsed;
    let baseline = app.render.shown.as_ref().unwrap().2.clone();
    let inject_failure = |effects| {
        *job.lock().unwrap() = Some(Err((effects, "injected resolve allocation failure".into())));
    };
    let disabled = super::output(&app);

    inject_failure(disabled);
    context.run_ui(Default::default(), |ui| super::show_cpu(&mut app, ui, rect)).drop_without_applying_deltas();
    assert!(app.render.effect_error(disabled).is_some(), "even the default resolve can fail recoverably");
    assert!(Arc::ptr_eq(&job, &app.render.job.as_ref().unwrap().latest), "a default resolve failure must keep the finished render");

    context.enable_accesskit();
    let status = context.run_ui(Default::default(), |ui| super::overlay(&mut app, ui, rect, false));
    let announcement = status.platform_output.accesskit_update.as_ref().unwrap().nodes.iter().any(|(_, node)| {
        node.value().is_some_and(|value| value.contains("injected resolve allocation failure")) && node.live() == Some(egui::accesskit::Live::Polite)
    });
    status.drop_without_applying_deltas();
    assert!(announcement, "the CPU resolve error is announced away from focus");

    texturecraft_engine::execute(&mut app.session, "display.set", &serde_json::json!({"postEffects": true, "vignette": 1.0})).unwrap();
    frame(&mut app);

    assert!(Arc::ptr_eq(&job, &app.render.job.as_ref().unwrap().latest), "an effect edit preserves the job and its samples");
    assert_eq!(app.render.elapsed, elapsed);
    let shown = &app.render.shown.as_ref().unwrap().2;
    assert!(shown[0] < baseline[0], "the completed render's corners get darker");
    let png = app.render.encode_shown_png().unwrap();
    assert_eq!(craft_image_codecs::decode(&png).unwrap().to_rgba8(), app.render.shown.as_ref().unwrap().2);

    let failed = super::output(&app);
    inject_failure(failed);
    context.run_ui(Default::default(), |ui| super::show_cpu(&mut app, ui, rect)).drop_without_applying_deltas();
    assert!(app.render.effect_error(failed).is_some());
    assert!(Arc::ptr_eq(&job, &app.render.job.as_ref().unwrap().latest), "a post-processing failure must keep the finished render");

    texturecraft_engine::execute(&mut app.session, "display.set", &serde_json::json!({"postEffects": false})).unwrap();
    frame(&mut app);
    assert_eq!(app.render.shown.as_ref().unwrap().2, baseline);
    let current = super::output(&app);
    assert!(app.render.effect_error(current).is_none());
    assert!(app.render.effect_error(failed).is_some(), "a round trip to failed settings can reveal the failure even if native requests coalesce");
    assert!(Arc::ptr_eq(&job, &app.render.job.as_ref().unwrap().latest), "changing effects recovers without tracing again");

    inject_failure(failed);
    context.run_ui(Default::default(), |ui| super::show_cpu(&mut app, ui, rect)).drop_without_applying_deltas();
    assert!(app.render.effect_error(current).is_none(), "a late failure cannot invalidate the frame for new settings");
    assert!(app.render.effect_error(failed).is_some(), "a late failure remains associated with the settings that produced it");
    assert_eq!(app.render.shown.as_ref().unwrap().2, baseline);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn editing_time_in_hours_preserves_an_untouched_limit_and_allows_zero() {
    use egui_kittest::kittest::{AccessKitNode, Queryable};

    let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    crate::i18n::set_language("en");
    let creation = eframe::CreationContext::_new_kittest(egui::Context::default());
    let mut app = crate::TextureCraftApp::new(&creation, session());
    app.ui.render.max_seconds = 1.0;
    app.render.time_unit = super::TimeUnit::Hours;
    let mut harness = egui_kittest::Harness::builder().with_context_setup(crate::framework::install_headless).build_ui_state(
        |ui, app| {
            let budget = super::budget(app);
            super::time_limit(app, ui, budget);
            let _ = ui.button("Other control");
        },
        app,
    );
    let time_field = |node: &AccessKitNode<'_>| node.label().as_deref() == Some("Maximum time") && node.value().is_some();

    let field = harness.get_by(time_field);
    assert!(field.value().unwrap().parse::<f64>().unwrap() > 0.0);
    field.click();
    harness.run();
    harness.get_by_role_and_label(egui::Role::Button, "Other control").click();
    harness.run();
    assert_eq!(harness.state().ui.render.max_seconds, 1.0);

    harness.get_by(time_field).click();
    harness.run();
    harness.event(egui::Event::Text("0".into()));
    harness.run();
    harness.key_press(egui::Key::Enter);
    harness.run();
    assert_eq!(harness.state().ui.render.max_seconds, 0.0);
}

#[test]
fn render_limits_stop_at_the_first_target_after_the_sample_floor() {
    let budget = super::Budget { samples: 256, seconds: 10.0 };
    assert_eq!(budget.remaining(1, 10.0), 3, "a timed render must still build a minimally sampled picture");
    assert_eq!(budget.remaining(4, 9.999), 252);
    assert_eq!(budget.remaining(4, 10.0), 0, "the clock stops the render below its sample target");
    assert_eq!(budget.remaining(256, 0.0), 0, "samples can finish the render before the clock");

    let tiny = super::Budget { samples: 1, ..budget };
    assert_eq!(tiny.remaining(1, 10.0), 0, "the floor respects a smaller sample target");
    let unlimited = super::Budget { seconds: 0.0, ..budget };
    assert_eq!(unlimited.remaining(4, 3600.0), 252);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn cpu_render_resumes_and_only_restarts_for_traced_changes() {
    use std::cell::Cell;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let harness = egui_kittest::Harness::builder()
        .with_context_setup(crate::framework::install_headless)
        .build_eframe(|context| crate::TextureCraftApp::new(context, session()));
    let context = harness.ctx.clone();
    let mut app = harness.into_state();
    let mut timed_work = super::work(&app, (16, 16)).unwrap();
    let mut timed_request = super::request(&app);
    timed_request.budget = super::Budget { samples: 128, seconds: 10.0 };
    let tick = Cell::new(0.0);
    let clock = || {
        let now = tick.get();
        tick.set(now + 3000.0);
        now
    };
    for samples in 1..=4 {
        let timed_frame = timed_work.advance(timed_request, clock).unwrap().ok().unwrap();
        assert_eq!(timed_frame.samples, samples);
    }
    assert!(timed_work.advance(timed_request, clock).is_none(), "the CPU stops after the floor when its timing expires");

    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(48.0, 48.0));
    let draw = |app: &mut crate::TextureCraftApp| {
        context.run_ui(Default::default(), |ui| super::show_cpu(app, ui, rect)).drop_without_applying_deltas();
    };
    let finished = |app: &mut crate::TextureCraftApp, samples| {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            draw(app);
            if app.render.samples == samples && app.render.shown_output == Some(super::output(app)) {
                break;
            }

            assert!(app.render.cpu_error.is_none() && Instant::now() < deadline, "CPU render does not reach the requested output");
            std::thread::yield_now();
        }
    };
    app.ui.render.max_samples = 2;
    finished(&mut app, 2);
    let original = app.render.job.as_ref().unwrap().latest.clone();
    let before = app.render.shown.clone();

    super::set_paused(&mut app, &context, true);
    app.ui.render.max_samples = 3;
    app.ui.render.denoise = false;
    draw(&mut app);
    assert_eq!(app.render.shown, before);
    assert_eq!(app.render.samples, 2);
    assert!(app.render.job.as_ref().unwrap().requested.lock().unwrap().paused);

    super::set_paused(&mut app, &context, false);
    finished(&mut app, 3);
    assert!(Arc::ptr_eq(&original, &app.render.job.as_ref().unwrap().latest));
    let elapsed = app.render.elapsed;
    app.ui.render.denoise = true;
    finished(&mut app, 3);
    assert_eq!(app.render.elapsed, elapsed, "resolving Denoise does not sample again");
    assert!(Arc::ptr_eq(&original, &app.render.job.as_ref().unwrap().latest));

    super::set_paused(&mut app, &context, true);
    app.ui.render.bounces += 1;
    draw(&mut app);
    assert_eq!(app.render.samples, 3);
    assert!(Arc::ptr_eq(&original, &app.render.job.as_ref().unwrap().latest));

    super::set_paused(&mut app, &context, false);
    draw(&mut app);
    assert!(!Arc::ptr_eq(&original, &app.render.job.as_ref().unwrap().latest), "the changed scene starts a fresh job on resume");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_late_cpu_pass_keeps_the_paused_picture_until_resume() {
    use std::sync::{Arc, Mutex, atomic::AtomicBool, mpsc};

    let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let harness = egui_kittest::Harness::builder()
        .with_context_setup(crate::framework::install_headless)
        .build_eframe(|context| crate::TextureCraftApp::new(context, session()));
    let context = harness.ctx.clone();
    let mut app = harness.into_state();
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(48.0, 32.0));
    let size = super::render_size(rect);
    assert!(super::prepare_cpu_materials(&mut app.session, false));
    let render_key = super::key(&app, &super::scene_key(&app.session, true), size);
    let request = super::request(&app);
    let pixel_count = (size.0 * size.1) as usize;
    let before = [10, 20, 30, 255].repeat(pixel_count);
    let later = [40, 50, 60, 255].repeat(pixel_count);
    app.render.shown = Some((size.0, size.1, before.clone()));
    app.render.shown_output = Some(request.output);
    app.render.samples = 1;
    app.render.elapsed = 0.5;
    app.render.texture = Some(context.load_texture(
        "paused CPU render",
        egui::ColorImage::filled([size.0 as usize, size.1 as usize], egui::Color32::from_rgb(10, 20, 30)),
        egui::TextureOptions::LINEAR,
    ));
    let latest = Arc::new(Mutex::new(None));
    let (wake, _receiver) = mpsc::sync_channel(1);
    app.render.job =
        Some(super::Job { key: render_key, latest: latest.clone(), cancel: Arc::new(AtomicBool::new(false)), requested: Arc::new(Mutex::new(request)), wake });

    super::set_paused(&mut app, &context, true);
    *latest.lock().unwrap() = Some(Ok(super::Frame { width: size.0, height: size.1, rgba: later.clone(), samples: 2, output: request.output, elapsed: 1.0 }));
    let draw = |app: &mut crate::TextureCraftApp| {
        context.run_ui(Default::default(), |ui| super::show_cpu(app, ui, rect)).drop_without_applying_deltas();
    };
    draw(&mut app);
    assert_eq!(app.render.shown.as_ref().unwrap().2, before);
    assert_eq!((app.render.samples, app.render.elapsed), (1, 0.5));
    assert!(latest.lock().unwrap().is_some(), "the completed pass survives the pause");

    super::set_paused(&mut app, &context, false);
    draw(&mut app);
    assert_eq!(app.render.shown.as_ref().unwrap().2, later);
    assert_eq!((app.render.samples, app.render.elapsed), (2, 1.0));
    assert!(latest.lock().unwrap().is_none(), "the same-scene resume consumes the queued pass");
}

/// A cached environment identifies its source without retaining deleted pixels.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn environment_cache_retains_source_identity_until_replaced() {
    use std::sync::Arc;
    use texturecraft_engine::compose::ImageRes;

    // Hold the language stable during the harness's initial frame
    let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut app = egui_kittest::Harness::builder()
        .with_context_setup(crate::framework::install_headless)
        .build_eframe(|context| crate::TextureCraftApp::new(context, session()))
        .into_state();
    app.session.doc.project.display.environment = "resource:environment".into();
    let source = Arc::new(ImageRes::new(2, 1, vec![[1.0, 0.0, 0.0, 1.0]; 2], false));
    let original_source = Arc::downgrade(&source);
    app.session.images.insert("environment".into(), source);
    let first_key = gpu_scene_key(&app.session);
    let first = super::trace_scene(&app, false).env;
    assert!(Arc::ptr_eq(&first, &super::trace_scene(&app, false).env), "unchanged images reuse the decoded environment");

    let replacement = Arc::new(ImageRes::new(2, 1, vec![[0.0, 1.0, 0.0, 1.0]; 2], false));
    app.session.images.insert("environment".into(), replacement.clone());

    assert!(original_source.upgrade().is_none(), "replacing the resource releases its decoded pixels immediately");
    assert_ne!(first_key, gpu_scene_key(&app.session), "a new source restarts tracing under the same environment name");
    let second = super::trace_scene(&app, false).env;
    assert!(!Arc::ptr_eq(&first, &second));
    assert_ne!(first.data, second.data, "replacing the image changes the lighting");
    assert!(Arc::ptr_eq(&second, &super::trace_scene(&app, false).env));

    app.session.images.insert("renamed".into(), replacement);
    app.session.doc.project.display.environment = "resource:renamed".into();
    assert!(!Arc::ptr_eq(&second, &super::trace_scene(&app, false).env), "the environment name is also part of the key");
}

/// The display background is drawn into the render, so a new color starts it over.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_new_display_background_restarts_the_render() {
    let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut app = egui_kittest::Harness::builder()
        .with_context_setup(crate::framework::install_headless)
        .build_eframe(|context| crate::TextureCraftApp::new(context, session()))
        .into_state();
    let before = super::key(&app, "scene", (64, 64));
    assert_eq!(super::key(&app, "scene", (64, 64)), before);

    app.ui.prefs.background[0] = [0.9, 0.1, 0.1];

    assert_ne!(super::key(&app, "scene", (64, 64)), before);
}

/// Create one harness device, skipping unavailable or non-compute backends.
#[cfg(not(target_arch = "wasm32"))]
fn gpu_app() -> Option<crate::TextureCraftApp> {
    gpu_app_with_timestamps(false)
}

#[cfg(not(target_arch = "wasm32"))]
fn gpu_app_with_timestamps(timestamps: bool) -> Option<crate::TextureCraftApp> {
    use eframe::egui_wgpu::{RenderState, RendererOptions, WgpuConfiguration, WgpuSetup};
    use egui_kittest::wgpu::{WgpuTestRenderer, default_wgpu_setup};

    let mut setup = default_wgpu_setup();
    if let WgpuSetup::CreateNew(create) = &mut setup {
        let base_descriptor = create.device_descriptor.clone();
        create.device_descriptor = std::sync::Arc::new(move |adapter| {
            let mut descriptor = base_descriptor(adapter);
            let feature = texturecraft_render::wgpu::Features::TIMESTAMP_QUERY;
            descriptor.required_features.set(feature, timestamps && adapter.features().contains(feature));
            descriptor
        });
    }
    let instance = pollster::block_on(setup.new_instance());
    let configuration = WgpuConfiguration { wgpu_setup: setup, ..Default::default() };
    let render_state = match pollster::block_on(RenderState::create(&configuration, &instance, None, RendererOptions::PREDICTABLE)) {
        Ok(render_state) => render_state,
        Err(error) => {
            eprintln!("skipping: could not create the harness GPU device: {error}");
            return None;
        }
    };

    let adapter = render_state.adapter.get_info();
    if !super::GpuTracer::supported(&render_state.device) {
        eprintln!("skipping: harness adapter {} ({:?}) cannot run the GPU tracer", adapter.name, adapter.backend);
        return None;
    }

    eprintln!("GPU lifecycle test adapter: {} ({:?})", adapter.name, adapter.backend);

    // Hold the language stable during the harness's initial frame
    let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut app = egui_kittest::Harness::builder()
        .with_size(egui::vec2(800.0, 600.0))
        .renderer(WgpuTestRenderer::from_render_state(render_state))
        .with_context_setup(crate::framework::install_headless)
        .build_eframe(|context| crate::TextureCraftApp::new(context, session()))
        .into_state();
    app.session.update();
    for cache in &mut app.session.caches {
        cache.upload.clear();
    }

    Some(app)
}

/// Build a GPU rendering frame at a controlled time without executing its callback.
#[cfg(not(target_arch = "wasm32"))]
fn draw_gpu(app: &mut crate::TextureCraftApp, context: &egui::Context, time: f64) -> egui::FullOutput {
    context.run_ui(egui::RawInput { time: Some(time), ..Default::default() }, |ui| {
        assert!(super::show_gpu(app, ui, egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(128.0, 96.0))));
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn submit_gpu_frame(render: &eframe::egui_wgpu::RenderState, context: &egui::Context, output: egui::FullOutput) {
    let (commands, encoder) = prepare_gpu_frame(render, context, output);
    render.queue.submit(commands.into_iter().chain([encoder.finish()]));
}

#[cfg(not(target_arch = "wasm32"))]
fn prepare_gpu_frame(
    render: &eframe::egui_wgpu::RenderState,
    context: &egui::Context,
    mut output: egui::FullOutput,
) -> (Vec<texturecraft_render::wgpu::CommandBuffer>, texturecraft_render::wgpu::CommandEncoder) {
    // These frames execute callback buffers without painting egui's textured meshes
    output.textures_delta.clear();
    let screen = super::ScreenDescriptor { size_in_pixels: [128, 96], pixels_per_point: output.pixels_per_point };
    let jobs = context.tessellate(output.shapes, output.pixels_per_point);
    let mut encoder = render.device.create_command_encoder(&Default::default());
    let commands = render.renderer.write().update_buffers(&render.device, &render.queue, &mut encoder, &jobs, &screen);
    (commands, encoder)
}

#[cfg(not(target_arch = "wasm32"))]
fn report_gpu_error(app: &crate::TextureCraftApp, error: &str) {
    let output = super::output(app);
    app.render.gpu.as_ref().unwrap().status.lock().unwrap().error = Some((output, error.into()));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn post_effect_edit_keeps_the_first_samples_after_displacement_preparation() {
    let Some(mut app) = gpu_app() else { return };
    let context = egui::Context::default();
    app.session.doc.project.display.displacement = true;
    texturecraft_engine::execute(&mut app.session, "layer.add.fill", &serde_json::json!({"height": 0.8})).unwrap();
    let previous_revision = app.session.caches[0].revision;

    // The last height tile changes the composite revision in the frame that starts tracing
    for _ in 0..64 {
        draw_gpu(&mut app, &context, 0.0).drop_without_applying_deltas();
        if app.render.gpu.is_some() {
            break;
        }
    }

    assert_ne!(app.session.caches[0].revision, previous_revision);
    let view = app.render.gpu.as_ref().unwrap();
    view.status.lock().unwrap().samples = 1;

    texturecraft_engine::execute(&mut app.session, "display.set", &serde_json::json!({"postEffects": true, "vignette": 1.0})).unwrap();
    draw_gpu(&mut app, &context, 0.01).drop_without_applying_deltas();

    assert_eq!(app.render.samples, 1, "an effect edit must retain the first sample of the prepared geometry");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn post_effect_edits_update_the_finished_gpu_render_and_readback() {
    let Some(mut app) = gpu_app() else { return };
    let context = egui::Context::default();
    let render = app.render_state.clone().unwrap();
    let draw = |app: &mut crate::TextureCraftApp, time| submit_gpu_frame(&render, &context, draw_gpu(app, &context, time));
    let trace_work = || {
        let renderer = render.renderer.read();
        let trace = renderer.callback_resources.get::<super::TraceState>().unwrap();
        (trace.resets, trace.sampling_passes)
    };
    app.ui.render.max_samples = 1;
    app.ui.render.denoise = true;
    draw_gpu(&mut app, &context, 0.0).drop_without_applying_deltas();
    draw(&mut app, MOTION_SETTLE_S + 0.1);
    let before_edit = trace_work();
    assert_eq!(before_edit, (1, 1), "the initial callback resets and traces");
    let view = app.render.gpu.as_ref().unwrap();
    assert_eq!(view.status.lock().unwrap().samples, 1);
    let (_, _, before) = super::Readback::blocking(&render.device, &render.queue, &view.out).unwrap();
    let key = view.key.clone();
    *view.read.lock().unwrap() = super::Read::Wanted;

    texturecraft_engine::execute(&mut app.session, "display.set", &serde_json::json!({"postEffects": true, "vignette": 1.0})).unwrap();
    draw(&mut app, MOTION_SETTLE_S + 0.2);

    let view = app.render.gpu.as_ref().unwrap();
    assert_eq!(view.key, key, "effect edits keep the accumulation");
    assert_eq!(app.render.samples, 1, "there is no frame at zero samples");
    assert_eq!(trace_work(), before_edit, "the edited callback neither resets nor traces again");
    let (_, _, shown) = super::Readback::blocking(&render.device, &render.queue, &view.out).unwrap();
    assert!(shown[0] < before[0], "effect edits refresh the output texture after sampling ends");
    let read = view.read.lock().unwrap();
    let super::Read::Copied(readback) = &*read else { panic!("Save render did not copy the updated texture") };
    readback.map();
    render.device.poll(texturecraft_render::wgpu::PollType::Wait { submission_index: None, timeout: None }).unwrap();
    assert_eq!(readback.take().flatten().unwrap().2, shown);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn saving_a_paused_gpu_frame_keeps_its_pixels_across_resume() {
    let Some(mut app) = gpu_app() else { return };
    let context = egui::Context::default();
    let render = app.render_state.clone().unwrap();
    let draw = |app: &mut crate::TextureCraftApp, time| submit_gpu_frame(&render, &context, draw_gpu(app, &context, time));
    app.ui.render.max_samples = 1;
    app.ui.render.denoise = false;
    app.session.doc.project.display.env_opacity = 0.0;
    app.ui.prefs.background = [[0.0; 3]; 2];

    draw_gpu(&mut app, &context, 0.0).drop_without_applying_deltas();
    let settled = MOTION_SETTLE_S + 0.1;
    draw(&mut app, settled);
    super::set_paused(&mut app, &context, true);
    draw_gpu(&mut app, &context, settled + 0.01).drop_without_applying_deltas();

    let view = app.render.gpu.as_ref().unwrap();
    assert!(view.held.is_none(), "the visible source is the regular output that resume will rewrite");
    let (width, height, original) = super::Readback::blocking(&render.device, &render.queue, view.shown_texture()).unwrap();
    view.request_save(&render);

    // Resume before another paused draw can service a queued save
    app.ui.prefs.background = [[1.0, 0.0, 0.0]; 2];
    super::set_paused(&mut app, &context, false);
    draw(&mut app, settled + 0.02);

    let view = app.render.gpu.as_ref().unwrap();
    assert_eq!(view.size, (width, height));
    let (_, _, resumed) = super::Readback::blocking(&render.device, &render.queue, &view.out).unwrap();
    assert_ne!(resumed, original, "the resumed callback rendered the changed scene into that output");

    let readback = match std::mem::take(&mut *view.read.lock().unwrap()) {
        super::Read::Copied(readback) => {
            readback.map();
            readback
        }
        super::Read::Mapping(readback) => readback,
        _ => panic!("the accepted pause save did not produce a readback"),
    };
    render.device.poll(texturecraft_render::wgpu::PollType::Wait { submission_index: None, timeout: None }).unwrap();
    assert_eq!(readback.take().flatten().unwrap(), (width, height, original), "Save captured the frame shown before resuming");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn viewport_screenshots_do_not_cross_a_paused_project_replacement() {
    let Some(mut app) = gpu_app() else { return };
    let context = egui::Context::default();
    let render = app.render_state.clone().unwrap();
    app.ui.mode = crate::state::Mode::Painting;
    app.ui.layout = crate::state::ViewLayout::Split;
    app.ui.hide_ui = true;
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
    let output = context.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| crate::viewport::central(&mut app, ui));
    submit_gpu_frame(&render, &context, output);
    app.ui.mode = crate::state::Mode::Rendering;
    super::set_paused(&mut app, &context, true);
    let views = [crate::viewport::VIEW_3D, crate::viewport::VIEW_2D];
    for view in views {
        assert!(crate::control::screenshot(&app, view).is_some(), "same-project cached views remain readable");
    }

    let previous = app.session.project_id;
    app.session = session();
    assert_ne!(app.session.project_id, previous);
    for view in views {
        assert!(crate::control::screenshot(&app, view).is_none(), "replacement must not expose the previous view");
    }
    draw_viewport(&mut app, &context);
    for view in views {
        assert!(crate::control::screenshot(&app, view).is_none(), "paused rendering must not revive the previous view");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn untimed_save_survives_a_discarded_painter_encoder_and_retirement() {
    let Some(mut app) = gpu_app_with_timestamps(false) else { return };
    let context = egui::Context::default();
    let render = app.render_state.clone().unwrap();
    draw_settled_gpu_frame(&mut app, &context, &render);
    let view = app.render.gpu.as_ref().unwrap();
    assert!(!view.status.lock().unwrap().time.available());
    view.request_save(&render);
    assert!(matches!(*view.read.lock().unwrap(), super::Read::Wanted));

    // Discard the painter encoder as a failed surface acquisition would.
    drop(prepare_gpu_frame(&render, &context, draw_gpu(&mut app, &context, MOTION_SETTLE_S + 0.2)));
    let view = app.render.gpu.as_ref().unwrap();
    let expected = super::Readback::blocking(&render.device, &render.queue, &view.out).unwrap();
    assert!(super::retire_gpu(&mut app));
    let retired = app.render.retired_save.take().unwrap();
    let readback = match std::mem::take(&mut *retired.lock().unwrap()) {
        super::Read::Copied(readback) => readback,
        _ => panic!("the retired save must own a submitted copy"),
    };
    readback.map();
    render.device.poll(texturecraft_render::wgpu::PollType::Wait { submission_index: None, timeout: None }).unwrap();
    assert_eq!(readback.take().flatten().unwrap(), expected);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn saving_a_paused_gpu_frame_finishes_once_after_a_resize_on_resume() {
    use std::{cell::Cell, rc::Rc};

    let Some(mut app) = gpu_app() else { return };
    let context = egui::Context::default();
    let render = app.render_state.clone().unwrap();
    draw_settled_gpu_frame(&mut app, &context, &render);
    super::set_paused(&mut app, &context, true);

    let view = app.render.gpu.as_ref().unwrap();
    let (width, height, pixels) = super::Readback::blocking(&render.device, &render.queue, view.shown_texture()).unwrap();
    let draw_resized = |app: &mut crate::TextureCraftApp, time, size| {
        let resized = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        let output = context.run_ui(egui::RawInput { time: Some(time), ..Default::default() }, |ui| {
            assert!(super::show_gpu(app, ui, resized));
        });
        submit_gpu_frame(&render, &context, output);
    };
    let settled = MOTION_SETTLE_S + 0.1;
    let first_size = egui::vec2(96.0, 80.0);
    let second_size = egui::vec2(80.0, 64.0);
    draw_resized(&mut app, settled + 0.01, first_size);
    let view = app.render.gpu.as_ref().unwrap();
    assert_eq!(view.size, (width, height), "the size change stays deferred during Pause");
    view.request_save(&render);
    assert!(matches!(*view.read.lock().unwrap(), super::Read::Copied(_)));

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("paused.png");
    let answer = path.clone();
    let deliveries = Rc::new(Cell::new(0));
    let delivered = deliveries.clone();
    app.file_dialogs.set_override(Some(Box::new(move |_| {
        delivered.set(delivered.get() + 1);
        crate::file_dialogs::Answer::Paths(vec![answer.clone()])
    })));

    super::set_paused(&mut app, &context, false);
    draw_resized(&mut app, settled + 0.02, first_size);
    let view = app.render.gpu.as_ref().unwrap();
    assert_eq!(view.size, (96, 80), "Resume actually replaces the output texture");
    assert!(matches!(*view.read.lock().unwrap(), super::Read::Mapping(_)));
    render.device.poll(texturecraft_render::wgpu::PollType::Wait { submission_index: None, timeout: None }).unwrap();
    draw_resized(&mut app, settled + 0.03, second_size);
    assert_eq!(app.render.gpu.as_ref().unwrap().size, (80, 64));
    assert_eq!(app.file_dialogs.pending(), 1, "the old frame reaches Save after Resume");
    let frame = eframe::Frame::_new_kittest();
    app.file_dialogs.show_pending(&frame);
    app.run_file_dialog_answers();

    let decoded = craft_image_codecs::decode(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(decoded.dimensions(), (width, height));
    assert_eq!(decoded.to_rgba8(), pixels);

    draw_resized(&mut app, settled + 0.04, second_size);
    app.file_dialogs.show_pending(&frame);
    app.run_file_dialog_answers();
    assert_eq!(deliveries.get(), 1, "the paused save is delivered exactly once");
    assert_eq!(app.file_dialogs.pending(), 0);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn saving_while_an_active_resize_holds_the_previous_frame_uses_the_shown_pixels() {
    use texturecraft_render::wgpu::PollType;

    let Some(mut app) = gpu_app() else { return };
    let context = egui::Context::default();
    let render = app.render_state.clone().unwrap();
    draw_settled_gpu_frame(&mut app, &context, &render);
    let original = super::Readback::blocking(&render.device, &render.queue, app.render.gpu.as_ref().unwrap().shown_texture()).unwrap();

    let larger = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(160.0, 120.0));
    let draw_larger = |app: &mut crate::TextureCraftApp, time| {
        context.run_ui(egui::RawInput { time: Some(time), ..Default::default() }, |ui| assert!(super::show_gpu(app, ui, larger)))
    };
    submit_gpu_frame(&render, &context, draw_larger(&mut app, MOTION_SETTLE_S + 0.2));
    let queued = draw_larger(&mut app, MOTION_SETTLE_S + 0.21);

    let view = app.render.gpu.as_ref().unwrap();
    assert_eq!(view.size, (160, 120));
    assert_eq!(app.render.samples, 1);
    assert!(view.held.is_some() && !app.render.is_paused());
    view.request_save(&render);
    let super::Read::Copied(readback) = std::mem::take(&mut *view.read.lock().unwrap()) else {
        panic!("Save must copy the displayed frame before the active callback can replace it");
    };

    submit_gpu_frame(&render, &context, queued);
    readback.map();
    render.device.poll(PollType::Wait { submission_index: None, timeout: None }).unwrap();
    assert_eq!(readback.take().flatten().unwrap(), original);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn pausing_before_a_shrunk_view_resolves_keeps_the_previous_picture_for_save() {
    let Some(mut app) = gpu_app() else { return };
    let context = egui::Context::default();
    let render = app.render_state.clone().unwrap();
    draw_settled_gpu_frame(&mut app, &context, &render);
    let view = app.render.gpu.as_ref().unwrap();
    let original = super::Readback::blocking(&render.device, &render.queue, view.shown_texture()).unwrap();
    let shown = view.texture;

    let smaller = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(96.0, 80.0));
    let output = context.run_ui(egui::RawInput { time: Some(MOTION_SETTLE_S + 0.2), ..Default::default() }, |ui| {
        assert!(super::show_gpu(&mut app, ui, smaller));
    });
    super::set_paused(&mut app, &context, true);
    submit_gpu_frame(&render, &context, output);
    draw_gpu(&mut app, &context, 1.0).drop_without_applying_deltas();

    let view = app.render.gpu.as_ref().unwrap();
    assert_eq!(view.size, (96, 80));
    assert_eq!(view.status.lock().unwrap().samples, 0, "Pause skipped the callback for the new texture");
    assert_eq!(view.held, Some(shown));
    view.request_save(&render);
    draw_gpu(&mut app, &context, 1.01).drop_without_applying_deltas();

    let view = app.render.gpu.as_ref().unwrap();
    let read = view.read.lock().unwrap();
    let super::Read::Mapping(readback) = &*read else { panic!("the paused view must map the retained image") };
    render.device.poll(texturecraft_render::wgpu::PollType::Wait { submission_index: None, timeout: None }).unwrap();
    assert_eq!(readback.take().flatten().unwrap(), original);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn pausing_captures_an_active_save_before_the_queued_callback() {
    let Some(mut app) = gpu_app() else { return };
    let context = egui::Context::default();
    let render = app.render_state.clone().unwrap();
    let trace_work = || {
        let renderer = render.renderer.read();
        let trace = renderer.callback_resources.get::<super::TraceState>().unwrap();
        (trace.resets, trace.sampling_passes)
    };
    app.ui.render.max_samples = 1;
    app.ui.render.denoise = false;
    app.session.doc.project.display.env_opacity = 0.0;
    app.ui.prefs.background = [[0.0; 3]; 2];
    draw_gpu(&mut app, &context, 0.0).drop_without_applying_deltas();
    let settled = MOTION_SETTLE_S + 0.1;
    submit_gpu_frame(&render, &context, draw_gpu(&mut app, &context, settled));

    let view = app.render.gpu.as_ref().unwrap();
    assert!(view.held.is_none());
    let (width, height, original) = super::Readback::blocking(&render.device, &render.queue, view.shown_texture()).unwrap();
    let before_pause = trace_work();
    app.ui.render.max_samples = 2;
    let queued = draw_gpu(&mut app, &context, settled + 0.01);
    let view = app.render.gpu.as_ref().unwrap();
    view.request_save(&render);
    assert!(matches!(*view.read.lock().unwrap(), super::Read::Wanted));

    super::set_paused(&mut app, &context, true);
    submit_gpu_frame(&render, &context, queued);
    assert_eq!(trace_work(), before_pause, "the queued callback does not reset or sample after Pause");

    // Resume with a same-size scene edit before any paused frame can service the save
    app.ui.prefs.background = [[1.0, 0.0, 0.0]; 2];
    super::set_paused(&mut app, &context, false);
    submit_gpu_frame(&render, &context, draw_gpu(&mut app, &context, settled + 0.02));
    let view = app.render.gpu.as_ref().unwrap();
    assert_eq!(view.size, (width, height));
    let (_, _, resumed) = super::Readback::blocking(&render.device, &render.queue, &view.out).unwrap();
    assert_ne!(resumed, original, "the resumed callback rewrites the same output");

    let read = view.read.lock().unwrap();
    let super::Read::Mapping(readback) = &*read else {
        panic!("the resumed draw did not start mapping the copy submitted at Pause");
    };
    render.device.poll(texturecraft_render::wgpu::PollType::Wait { submission_index: None, timeout: None }).unwrap();
    assert_eq!(readback.take().flatten().unwrap(), (width, height, original), "the accepted save kept the pre-pause frame");
    drop(read);

    let dialogs = app.file_dialogs.pending();
    submit_gpu_frame(&render, &context, draw_gpu(&mut app, &context, settled + 0.03));
    assert_eq!(app.file_dialogs.pending(), dialogs + 1, "the completed save queues one dialog");
    submit_gpu_frame(&render, &context, draw_gpu(&mut app, &context, settled + 0.04));
    assert_eq!(app.file_dialogs.pending(), dialogs + 1);
    assert!(matches!(*app.render.gpu.as_ref().unwrap().read.lock().unwrap(), super::Read::Idle));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_submitted_gpu_save_finishes_once_after_render_retirement() {
    use crate::state::Mode;

    for mode in [Mode::Rendering, Mode::Painting] {
        let Some(mut app) = gpu_app() else { return };
        let context = egui::Context::default();
        let render = app.render_state.clone().unwrap();
        draw_settled_gpu_frame(&mut app, &context, &render);
        let view = app.render.gpu.as_ref().unwrap();
        let original = super::Readback::blocking(&render.device, &render.queue, view.shown_texture()).unwrap();
        let queued = queue_gpu_save(&mut app, &context);
        submit_gpu_frame(&render, &context, queued);

        // Leaving Rendering exercises an already-mapping save, while selecting CPU exercises a submitted copy
        if mode == Mode::Painting {
            draw_gpu(&mut app, &context, MOTION_SETTLE_S + 0.3).drop_without_applying_deltas();
        }
        app.ui.mode = mode;
        app.ui.render.cpu = mode == Mode::Rendering;
        draw_viewport(&mut app, &context);
        assert!(app.render.gpu.is_none(), "retirement releases the GPU view before readback finishes");
        let awaiting = app.render.retired_save.as_ref().unwrap().clone();
        if mode == Mode::Rendering {
            assert!(matches!(*awaiting.lock().unwrap(), super::Read::Copied(_)));
            draw_viewport(&mut app, &context);
        }

        let read = awaiting.lock().unwrap();
        let super::Read::Mapping(readback) = &*read else { panic!("the same-project viewport must map the accepted copy") };
        render.device.poll(texturecraft_render::wgpu::PollType::Wait { submission_index: None, timeout: None }).unwrap();
        assert_eq!(readback.take().flatten().unwrap(), original);
        drop(read);
        drop(awaiting);

        let dialogs = app.file_dialogs.pending();
        draw_viewport(&mut app, &context);
        assert_eq!(app.file_dialogs.pending(), dialogs + 1, "the retired view's result is handed to Save");
        assert!(app.render.retired_save.is_none());
        draw_viewport(&mut app, &context);
        assert_eq!(app.file_dialogs.pending(), dialogs + 1, "later viewport updates cannot complete the same save again");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_gpu_save_awaiting_output_reports_failure_on_retirement() {
    let Some(mut app) = gpu_app() else { return };
    let context = egui::Context::default();
    let render = app.render_state.clone().unwrap();
    let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    draw_settled_gpu_frame(&mut app, &context, &render);
    let queued = queue_gpu_save(&mut app, &context);

    app.ui.mode = crate::state::Mode::Rendering;
    app.ui.render.cpu = true;
    let dialogs = app.file_dialogs.pending();
    draw_viewport(&mut app, &context);
    queued.drop_without_applying_deltas();

    assert!(app.render.gpu.is_none() && app.render.retired_save.is_none());
    assert_eq!(app.file_dialogs.pending(), dialogs);
    let message = crate::i18n::tr("Couldn't read the render back from the GPU");
    assert_eq!(app.toasts.iter().filter(|toast| toast.error && toast.text == message).count(), 1);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_retired_gpu_save_cannot_complete_for_a_replacement_project() {
    let Some(mut app) = gpu_app() else { return };
    let context = egui::Context::default();
    let render = app.render_state.clone().unwrap();
    draw_settled_gpu_frame(&mut app, &context, &render);
    let queued = queue_gpu_save(&mut app, &context);
    submit_gpu_frame(&render, &context, queued);
    app.ui.mode = crate::state::Mode::Painting;
    draw_viewport(&mut app, &context);
    draw_viewport(&mut app, &context);
    assert!(matches!(*app.render.retired_save.as_ref().unwrap().lock().unwrap(), super::Read::Mapping(_)));

    let dialogs = app.file_dialogs.pending();
    let project = app.session.project_id;
    app.session = session();
    assert_ne!(app.session.project_id, project);
    render.device.poll(texturecraft_render::wgpu::PollType::Wait { submission_index: None, timeout: None }).unwrap();
    draw_viewport(&mut app, &context);

    assert!(app.render.retired_save.is_none());
    assert_eq!(app.file_dialogs.pending(), dialogs, "the replacement project never receives the earlier readback");
}

#[cfg(not(target_arch = "wasm32"))]
fn draw_settled_gpu_frame(app: &mut crate::TextureCraftApp, context: &egui::Context, render: &eframe::egui_wgpu::RenderState) {
    app.ui.mode = crate::state::Mode::Rendering;
    app.ui.render.max_samples = 1;
    app.ui.render.denoise = false;
    draw_gpu(app, context, 0.0).drop_without_applying_deltas();
    submit_gpu_frame(render, context, draw_gpu(app, context, MOTION_SETTLE_S + 0.1));
}

#[cfg(not(target_arch = "wasm32"))]
fn queue_gpu_save(app: &mut crate::TextureCraftApp, context: &egui::Context) -> egui::FullOutput {
    let queued = draw_gpu(app, context, MOTION_SETTLE_S + 0.2);
    let view = app.render.gpu.as_ref().unwrap();
    view.request_save(app.render_state.as_ref().unwrap());
    assert!(matches!(*view.read.lock().unwrap(), super::Read::Wanted));
    queued
}

#[cfg(not(target_arch = "wasm32"))]
fn draw_viewport(app: &mut crate::TextureCraftApp, context: &egui::Context) {
    app.ui.hide_ui = true;
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(128.0, 96.0));
    context.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| crate::viewport::central(app, ui)).drop_without_applying_deltas();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn gpu_limits_and_pause_control_the_callbacks_without_losing_the_picture() {
    let Some(mut app) = gpu_app() else { return };
    let context = egui::Context::default();
    let render = app.render_state.clone().unwrap();
    let draw = |app: &mut crate::TextureCraftApp, time| submit_gpu_frame(&render, &context, draw_gpu(app, &context, time));
    let traced = || {
        let renderer = render.renderer.read();
        let trace = renderer.callback_resources.get::<super::TraceState>().unwrap();
        (trace.resets, trace.sampling_passes, trace.resolved.unwrap())
    };

    app.ui.mode = crate::state::Mode::Rendering;
    super::prepare_viewport(&mut app, &context);
    app.ui.render.max_samples = 1;
    draw_gpu(&mut app, &context, 0.0).drop_without_applying_deltas();
    draw(&mut app, 0.3);
    let (resets, passes, (samples, _)) = traced();
    assert_eq!(samples, 1);

    app.ui.render.max_samples = 2;
    draw(&mut app, 0.31);
    let (raised_resets, raised_passes, (samples, _)) = traced();
    assert_eq!((raised_resets, raised_passes, samples), (resets, passes + 1, 2));

    app.ui.render.denoise = false;
    draw(&mut app, 0.32);
    assert_eq!(traced(), (resets, raised_passes, (2, super::output(&app))));

    let stopped = traced();
    let (stopped_resets, stopped_passes, (stopped_samples, _)) = stopped;
    app.ui.render.max_samples = 128;
    let queued = draw_gpu(&mut app, &context, 0.33);
    app.ui.render.max_seconds = 10.0;
    super::refresh_gpu_budget(&app);
    submit_gpu_frame(&render, &context, queued);
    draw(&mut app, 10.34);
    let status = crate::control::handle(&mut app, &context, "ui.inspect", &serde_json::Value::Null);
    assert_eq!(status["result"]["renderStatus"]["timeLimitBlocked"], true);
    assert!(!app.ui.render.cpu && app.render.job.is_none(), "the limit must preserve the selected GPU");
    assert_eq!(traced(), stopped, "an unavailable limit holds even an already queued GPU pass");
    let view = app.render.gpu.as_ref().unwrap();
    let saved = super::Readback::blocking(&render.device, &render.queue, view.shown_texture()).unwrap();
    view.request_save(&render);
    let super::Read::Copied(readback) = std::mem::take(&mut *view.read.lock().unwrap()) else {
        panic!("a Save during the time limit hold must immediately copy the shown frame");
    };
    readback.map();
    render.device.poll(texturecraft_render::wgpu::PollType::Wait { submission_index: None, timeout: None }).unwrap();
    assert_eq!(readback.take().flatten().unwrap(), saved);

    app.ui.render.max_seconds = 0.0;
    app.ui.render.max_samples = stopped_samples + 1;
    let queued = draw_gpu(&mut app, &context, 10.36);
    super::set_paused(&mut app, &context, true);
    submit_gpu_frame(&render, &context, queued);
    assert_eq!(traced(), stopped, "a queued callback honors pause before encoding any sampling commands");

    let key = app.render.gpu.as_ref().unwrap().key.clone();
    app.ui.hide_ui = true;
    let mut paused = context.run_ui(egui::RawInput { time: Some(12.0), ..Default::default() }, |ui| crate::viewport::central(&mut app, ui));
    paused.textures_delta.clear();
    let jobs = context.tessellate(paused.shapes, paused.pixels_per_point);
    assert!(
        !jobs.iter().any(|job| matches!(job.primitive, egui::epaint::Primitive::Callback(_))),
        "the paused viewport submits neither path tracing nor the hidden raster view"
    );
    assert_eq!(app.render.gpu.as_ref().unwrap().key, key);
    assert_eq!(app.render.samples, stopped_samples);

    super::set_paused(&mut app, &context, false);
    draw(&mut app, 12.01);
    assert_eq!(traced(), (stopped_resets, stopped_passes + 1, (stopped_samples + 1, super::output(&app))));

    super::set_paused(&mut app, &context, true);
    app.ui.render.bounces += 1;
    let retained = traced();
    draw(&mut app, 13.0);
    assert_eq!(traced(), retained);
    assert_eq!(app.render.gpu.as_ref().unwrap().key, key, "the paused scene edit leaves the current accumulation alone");

    super::set_paused(&mut app, &context, false);
    draw(&mut app, 13.01);
    assert_eq!(traced().0, stopped_resets + 1, "the changed bounces cause one reset on resume");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn selecting_an_untimed_gpu_keeps_the_cpu_job_and_displayed_image() {
    let Some(mut app) = gpu_app() else { return };
    let context = egui::Context::default();
    app.ui.mode = crate::state::Mode::Rendering;
    app.ui.render.cpu = true;
    app.ui.render.max_seconds = 10.0;
    super::prepare_viewport(&mut app, &context);
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(128.0, 96.0));
    let draw = |app: &mut crate::TextureCraftApp| {
        context.run_ui(egui::RawInput::default(), |ui| super::show(app, ui, rect)).drop_without_applying_deltas();
    };
    draw(&mut app);
    let job = app.render.job.as_ref().unwrap().latest.clone();
    let texture = context.load_texture("retained CPU frame", egui::ColorImage::filled([1, 1], egui::Color32::BLUE), egui::TextureOptions::LINEAR);
    let texture_id = texture.id();
    app.render.texture = Some(texture);
    let pixels = (1, 1, vec![0, 0, 255, 255]);
    app.render.shown = Some(pixels.clone());

    super::set_paused(&mut app, &context, true);
    app.ui.render.cpu = false;
    draw(&mut app);
    super::set_paused(&mut app, &context, false);
    draw(&mut app);

    let retained = app.render.job.as_ref().unwrap();
    assert!(std::sync::Arc::ptr_eq(&job, &retained.latest));
    assert!(retained.requested.lock().unwrap().paused, "the CPU worker must remain idle until selected again");
    assert_eq!(app.render.texture.as_ref().unwrap().id(), texture_id);
    assert_eq!(app.render.shown.as_ref(), Some(&pixels));
    assert!(app.render.gpu.is_none());
    assert_eq!(app.render.status(&app)["timeLimitBlocked"], true);

    app.ui.render.cpu = true;
    draw(&mut app);
    let resumed = app.render.job.as_ref().unwrap();
    assert!(std::sync::Arc::ptr_eq(&job, &resumed.latest));
    assert!(!resumed.requested.lock().unwrap().paused);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn gpu_timestamp_readback_drains_once_while_the_picture_is_paused() {
    use texturecraft_render::wgpu::PollType;

    let Some(mut app) = gpu_app_with_timestamps(true) else { return };
    let render = app.render_state.clone().unwrap();
    if !super::GpuTime::supported(&render.device, &render.queue) {
        let info = render.adapter.get_info();
        eprintln!("skipping: no timestamp queries for {} ({:?})", info.name, info.backend);
        return;
    }

    let context = egui::Context::default();
    // Trace enough pixels for a low-resolution timer to register the work
    let draw_frame = |app: &mut crate::TextureCraftApp, time| {
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(512.0, 384.0));
        context.run_ui(egui::RawInput { screen_rect: Some(rect), time: Some(time), ..Default::default() }, |ui| {
            assert!(super::show_gpu(app, ui, rect));
        })
    };
    app.ui.render.max_samples = 1;
    app.ui.render.max_seconds = 10.0;
    draw_frame(&mut app, 0.0).drop_without_applying_deltas();
    // A hidden or reconfigured surface can discard the painter's frame after the callbacks
    drop(prepare_gpu_frame(&render, &context, draw_frame(&mut app, 0.3)));
    let status = app.render.gpu.as_ref().unwrap().status.clone();
    assert!(status.lock().unwrap().time.pending(), "the trace and resolve submit a timestamp copy");

    let before_drain = status.lock().unwrap().time.elapsed();
    super::set_paused(&mut app, &context, true);
    render.device.poll(PollType::Wait { submission_index: None, timeout: None }).unwrap();
    draw_frame(&mut app, 1000.0).drop_without_applying_deltas();
    let elapsed = app.render.elapsed;
    assert!(status.lock().unwrap().time.can_measure(), "the supported timestamp copy maps successfully");
    assert!(!status.lock().unwrap().time.pending(), "the paused view drains its submitted query");
    assert_eq!(app.render.samples, 1);
    assert!(app.render.gpu.as_ref().unwrap().has_image, "the paused view retains its image");
    assert!(elapsed > before_drain, "the first paused frame credits positive measured GPU work");
    assert!((0.0..1000.0).contains(&elapsed), "the synthetic idle time must never enter the GPU budget");

    draw_frame(&mut app, 2000.0).drop_without_applying_deltas();
    assert_eq!(app.render.elapsed, elapsed, "the paused readback contributes only once");

    super::set_paused(&mut app, &context, false);
    app.ui.render.denoise = !app.ui.render.denoise;
    let draw = |app: &mut crate::TextureCraftApp, time| submit_gpu_frame(&render, &context, draw_frame(app, time));
    draw(&mut app, 2000.01);
    {
        let status = status.lock().unwrap();
        assert_eq!(status.samples, 1);
        assert!(status.time.pending(), "a display-only resolve submits a timestamp copy");
    }

    app.ui.render.max_samples = 4;
    for frame in 2..=6 {
        render.device.poll(PollType::Wait { submission_index: None, timeout: None }).unwrap();
        draw(&mut app, 2000.0 + f64::from(frame) * 0.01);
    }
    assert_eq!(status.lock().unwrap().samples, 4);
    status.lock().unwrap().time.record_test_ticks(&[0, 2]);
    app.ui.render.max_samples = 8;
    let queued = draw_frame(&mut app, 2000.07);
    app.ui.render.max_seconds = 1.0;
    super::refresh_gpu_budget(&app);
    submit_gpu_frame(&render, &context, queued);
    assert_eq!(status.lock().unwrap().samples, 4, "lowering the limit takes effect before the queued pass samples");

    status.lock().unwrap().time.record_test_ticks(&[(1 << 36) - 1, 1]);
    draw(&mut app, 2000.08);
    assert!(super::gpu_time_blocked(&app), "the unknown duration holds this accumulation");
    app.ui.render.bounces += 1;
    draw(&mut app, 2000.09);
    let status = status.lock().unwrap();
    assert!(status.time.can_measure() && status.time.pending(), "a scene reset restores timing on the same device");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn independent_viewports_can_render_while_both_are_open() {
    let Some(first) = gpu_app() else { return };
    let second = gpu_app().expect("the second viewport can use the same adapter");

    assert!(first.gpu.is_some(), "the first viewport has a renderer");
    assert!(second.gpu.is_some(), "the second viewport has a renderer");
}

/// A first completed callback must survive a slow frame's switch to full resolution.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn settling_after_the_first_gpu_frame_keeps_its_image() {
    let Some(mut app) = gpu_app() else { return };

    let context = egui::Context::default();
    draw_gpu(&mut app, &context, 0.0).drop_without_applying_deltas();
    let view = app.render.gpu.as_ref().unwrap();
    let previous_texture = view.texture;

    // The callback finishes the first frame before a slow frame returns to the UI
    view.status.lock().unwrap().samples = 1;
    assert!(!view.has_image);

    draw_gpu(&mut app, &context, MOTION_SETTLE_S + 0.1).drop_without_applying_deltas();

    let view = app.render.gpu.as_ref().unwrap();
    assert_eq!(view.size, (128, 96));
    assert!(view.has_image, "resizing must read the completed callback before replacing its status");
    assert_eq!(view.held, Some(previous_texture));
}

/// An error the GPU reports while tracing is shown and the scene stays off the CPU tracer, until it changes.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_gpu_trace_error_is_shown_without_a_cpu_render() {
    let Some(mut app) = gpu_app() else { return };

    let context = egui::Context::default();
    draw_gpu(&mut app, &context, 0.0).drop_without_applying_deltas();
    let error = "The GPU reported an error in GPU path tracing: a test";
    report_gpu_error(&app, error);

    for frame in 1..=2 {
        draw_gpu(&mut app, &context, f64::from(frame) * 0.01).drop_without_applying_deltas();
        assert!(app.render.job.is_none(), "frame {frame}: no CPU render");
        assert_eq!(app.render.gpu_failure.as_ref().map(|(_, shown)| shown.as_str()), Some(error));
    }
    assert!(app.toasts.iter().any(|toast| toast.text.contains(error)));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn post_effect_edit_retries_a_failed_gpu_render() {
    let Some(mut app) = gpu_app() else { return };

    let context = egui::Context::default();
    draw_gpu(&mut app, &context, 0.0).drop_without_applying_deltas();
    let error = "The GPU reported an error in GPU path tracing: a test";
    report_gpu_error(&app, error);
    draw_gpu(&mut app, &context, 0.01).drop_without_applying_deltas();
    assert!(app.render.gpu_failure.is_some());

    texturecraft_engine::execute(&mut app.session, "display.set", &serde_json::json!({"postEffects": true, "vignette": 1.0})).unwrap();
    let mut output = draw_gpu(&mut app, &context, 0.02);
    output.textures_delta.clear();
    let jobs = context.tessellate(output.shapes, output.pixels_per_point);

    assert!(app.render.gpu_failure.is_none(), "the changed settings can render after a failure");
    assert!(jobs.iter().any(|job| matches!(job.primitive, egui::epaint::Primitive::Callback(_))), "the failed render gets a new tracing callback");
}

/// After a GPU error the retained image can still be saved: the save reads it back although
/// no more samples are traced
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_failed_gpu_render_still_reads_its_image_back_for_saving() {
    let Some(mut app) = gpu_app() else { return };

    let context = egui::Context::default();
    draw_gpu(&mut app, &context, 0.0).drop_without_applying_deltas();
    let error = "The GPU reported an error in GPU path tracing: a test";
    report_gpu_error(&app, error);
    draw_gpu(&mut app, &context, 0.01).drop_without_applying_deltas();
    assert!(app.render.gpu_failure.is_some());

    // "Save render..." asks for the copy
    *app.render.gpu.as_ref().unwrap().read.lock().unwrap() = super::Read::Wanted;
    draw_gpu(&mut app, &context, 0.02).drop_without_applying_deltas();
    assert!(!matches!(*app.render.gpu.as_ref().unwrap().read.lock().unwrap(), super::Read::Wanted), "the failed render copies its image for the save");
}

/// A save while the failure view shows the retained smaller image copies that image, not the
/// new full-size texture the failed trace never resolved
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_failed_render_saves_the_image_it_shows() {
    let Some(mut app) = gpu_app() else { return };

    let context = egui::Context::default();
    draw_gpu(&mut app, &context, 0.0).drop_without_applying_deltas();
    let view = app.render.gpu.as_ref().unwrap();
    let retained = (view.out.width(), view.out.height());
    view.status.lock().unwrap().samples = 1;

    // The camera settles: the view grows to full size and keeps the smaller image up
    draw_gpu(&mut app, &context, MOTION_SETTLE_S + 0.1).drop_without_applying_deltas();
    let view = app.render.gpu.as_ref().unwrap();
    assert!(view.held.is_some() && (view.out.width(), view.out.height()) != retained);
    let error = "The GPU reported an error in GPU path tracing: a test";
    report_gpu_error(&app, error);
    draw_gpu(&mut app, &context, MOTION_SETTLE_S + 0.11).drop_without_applying_deltas();
    assert!(app.render.gpu_failure.is_some());

    // "Save render..." asks for the copy: it holds the retained image
    *app.render.gpu.as_ref().unwrap().read.lock().unwrap() = super::Read::Wanted;
    draw_gpu(&mut app, &context, MOTION_SETTLE_S + 0.12).drop_without_applying_deltas();
    let view = app.render.gpu.as_ref().unwrap();
    let read = view.read.lock().unwrap();
    let readback = match &*read {
        super::Read::Copied(readback) => {
            readback.map();
            readback
        }
        super::Read::Mapping(readback) => readback,
        _ => panic!("the failed render copies its image for the save"),
    };
    let device = &app.render_state.as_ref().unwrap().device;
    device.poll(texturecraft_render::wgpu::PollType::Wait { submission_index: None, timeout: None }).unwrap();
    let (width, height, _) = readback.take().flatten().expect("the copy maps");
    assert_eq!((width, height), retained, "the save copies the image on screen");
}

/// An error of the scene traced before a change is not held against the changed scene,
/// which renders on the GPU
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_gpu_trace_error_of_a_previous_scene_is_discarded() {
    let Some(mut app) = gpu_app() else { return };

    let context = egui::Context::default();
    draw_gpu(&mut app, &context, 0.0).drop_without_applying_deltas();
    let error = "The GPU reported an error in GPU path tracing: a test";
    report_gpu_error(&app, error);

    // The scene changes before the next frame reads the error
    texturecraft_engine::execute(&mut app.session, "textureSet.settings", &serde_json::json!({"heightStrength": 5.0})).unwrap();
    app.session.update();
    draw_gpu(&mut app, &context, 0.01).drop_without_applying_deltas();
    assert!(app.render.gpu_failure.is_none() && app.render.gpu_error.is_none(), "the changed scene is not refused");
    assert!(app.render.job.is_none(), "no CPU render");
    assert_eq!(app.render.gpu.as_ref().unwrap().scene_key, gpu_scene_key(&app.session), "the changed scene is traced");
}

/// A finished low-sample render must wake again to release its retained preview.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_low_sample_limit_schedules_the_held_image_timeout() {
    let Some(mut app) = gpu_app() else { return };

    app.ui.render.max_samples = 1;
    let context = egui::Context::default();
    draw_gpu(&mut app, &context, 0.0).drop_without_applying_deltas();
    let view = app.render.gpu.as_mut().unwrap();
    view.has_image = true;
    view.status.lock().unwrap().samples = 1;
    let settled_at = MOTION_SETTLE_S + 0.1;
    draw_gpu(&mut app, &context, settled_at).drop_without_applying_deltas();
    app.render.gpu.as_ref().unwrap().status.lock().unwrap().samples = 1;

    for frame in 1..=5 {
        let output = draw_gpu(&mut app, &context, settled_at + f64::from(frame) * 0.01);
        let delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        output.drop_without_applying_deltas();
        assert!(delay.as_secs_f64() <= SETTLE_HOLD_MAX_S, "a finished render must wake to release its held image: {delay:?}");
    }

    draw_gpu(&mut app, &context, settled_at + SETTLE_HOLD_MAX_S + 0.01).drop_without_applying_deltas();
    assert!(app.render.gpu.as_ref().unwrap().held.is_none());
}

/// Every composited chunk bumps a revision. The CPU render restarts on it (it reads the
/// composites); the GPU render does not (it copies the display textures when they change,
/// throttled while loading) unless the heights displace its geometry.
#[test]
fn composited_chunks_restart_the_gpu_render_only_when_displaced() {
    let mut session = session();
    let (cpu, gpu) = (scene_key(&session, true), gpu_scene_key(&session));
    session.caches[0].revision += 1;

    assert_ne!(scene_key(&session, true), cpu);
    assert_eq!(gpu_scene_key(&session), gpu, "the GPU scene is kept while textures load");

    session.doc.project.display.displacement = true;
    let displaced = gpu_scene_key(&session);
    session.caches[0].revision += 1;

    assert_ne!(gpu_scene_key(&session), displaced, "displaced geometry follows the heights");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn gpu_owned_edits_reach_the_cpu_tracer_and_displaced_geometry() {
    use serde_json::json;
    use std::sync::Arc;
    use texturecraft_engine::core::Channel;

    let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut app = egui_kittest::Harness::builder()
        .with_context_setup(crate::framework::install_headless)
        .build_eframe(|context| crate::TextureCraftApp::new(context, session()))
        .into_state();
    let cpu_revision = app.session.caches[0].revision;
    let flat = super::trace_scene(&app, false);
    assert!(Arc::ptr_eq(&flat.mesh, &app.session.mesh));

    app.session.doc.project.display.displacement = true;
    let cpu_key = scene_key(&app.session, true);
    let displaced_key = gpu_scene_key(&app.session);
    let neutral = super::trace_scene(&app, false);
    texturecraft_engine::execute(&mut app.session, "layer.add.fill", &json!({"color": [0.95, 0.05, 0.05], "height": 0.8})).unwrap();

    assert_eq!(app.session.caches[0].revision, cpu_revision);
    assert_ne!(scene_key(&app.session, true), cpu_key);
    assert_ne!(gpu_scene_key(&app.session), displaced_key);
    assert!((0..64).any(|_| super::prepare_cpu_materials(&mut app.session, true)), "material preparation finishes across frame slices");
    let cpu = super::trace_scene(&app, true);
    let set = &cpu.sets[0].composite;
    let i = app.session.caches[0].gbuf.tri.iter().position(|&tri| tri != texturecraft_engine::geom::NO_TRI).unwrap() as u32;
    let color = set.value(Channel::BaseColor, i % set.resolution, i / set.resolution);
    assert!(color[0] > 0.9 && color[1] < 0.1, "{color:?}");

    let displaced = super::trace_scene(&app, false);
    assert!(Arc::ptr_eq(&cpu.mesh, &displaced.mesh));
    assert_ne!(displaced.mesh.positions, neutral.mesh.positions);
    assert!(super::prepare_cpu_materials(&mut app.session, false));
    let updated = super::trace_scene(&app, false);
    assert_eq!(displaced.mesh.positions, updated.mesh.positions);
}

/// Loading lasts until the composited tiles are uploaded too (the GPU render reads them).
#[test]
fn textures_load_until_their_tiles_are_uploaded() {
    let mut session = session();
    session.caches[0].upload.clear();
    assert!(!textures_loading(&session));

    session.caches[0].upload.insert((0, 0));
    assert!(textures_loading(&session), "a tile waits to be uploaded");

    session.caches[0].upload.clear();
    session.caches[0].invalidate_all();
    assert!(textures_loading(&session), "tiles wait to be composited");
}

/// Orbiting restarts the render every frame (samples back to 0): the last image stays up.
#[test]
fn a_restart_keeps_the_previous_image_on_screen() {
    assert!(show_image(true, 0), "restart with an earlier frame must not show the placeholder");
    assert!(show_image(true, 5));
    assert!(show_image(false, 1));
}

/// Motion halves each dimension without shrinking already tiny views.
#[test]
fn a_moving_camera_traces_smaller_and_a_still_one_at_full_size() {
    assert_eq!(traced_size((1600, 900), false), (1600, 900));
    assert_eq!(traced_size((1600, 900), true), (800, 450));

    // Tiny views are never made smaller than they are or than 16 pixels
    assert_eq!(traced_size((10, 10), true), (10, 10));
    assert_eq!(traced_size((20, 400), true), (16, 200));
}

/// Camera changes and unfinished uploads keep the preview small until activity settles.
#[test]
fn motion_starts_on_a_camera_change_and_settles_after_a_moment() {
    let mut motion = Motion::default();
    let mut camera = OrbitCamera::default();
    assert!(motion.moving(&camera, 0.0, false), "a render that just started opens at the smaller size");
    assert!(!motion.moving(&camera, 1.0, false));

    camera.yaw += 0.1;
    assert!(motion.moving(&camera, 2.0, false));
    assert!(motion.moving(&camera, 2.0 + MOTION_SETTLE_S * 0.5, false));
    assert!(!motion.moving(&camera, 2.0 + MOTION_SETTLE_S * 1.5, false));

    assert!(motion.moving(&camera, 5.0, true), "textures still loading count as motion");
    assert!(motion.moving(&camera, 5.0 + MOTION_SETTLE_S * 0.5, false), "and settle a moment after they finish");
    assert!(!motion.moving(&camera, 5.0 + MOTION_SETTLE_S * 1.5, false));
}

/// Either sufficient samples or the deadline replaces the retained preview.
#[test]
fn the_soft_image_stays_until_the_full_size_render_has_samples_or_time_runs_out() {
    assert!(holds_previous(0, 0.0));
    assert!(holds_previous(SETTLE_HOLD_SAMPLES - 1, SETTLE_HOLD_MAX_S * 0.5));
    assert!(!holds_previous(SETTLE_HOLD_SAMPLES, 0.0), "enough samples: show the new render");
    assert!(!holds_previous(0, SETTLE_HOLD_MAX_S), "a slow GPU: don't hold it forever");
}

/// Sampling grows gradually, holds through jitter and cuts promptly on overload.
#[test]
fn samples_per_frame_grow_slowly_hold_in_between_and_drop_fast() {
    let (floor, free) = (1.0 / 144.0, SPP_GROW_PAUSE_FRAMES);

    assert_eq!(next_spp(4, floor, floor, free), 5, "frames at the refresh rate: one more");
    assert_eq!(next_spp(MAX_SPP, floor, floor, free), MAX_SPP);
    assert_eq!(next_spp(4, floor, floor, 0), 4, "just after a cut: no growth yet");
    assert_eq!(next_spp(6, floor * 1.4, floor, free), 6, "between the limits: steady");
    assert_eq!(next_spp(8, floor * 2.5, floor, free), 5, "slow frame: cut by the overshoot (8 * 1.75/2.5), more than a quarter");
    assert_eq!(next_spp(8, floor * 1.7, floor, free), 8, "a little slow: steady, not a cut (cuts are for real overload)");
    assert_eq!(next_spp(8, floor * 1.8, floor, free), 6, "slightly over the limit: a quarter fewer");
    assert_eq!(next_spp(8, floor * 20.0, floor, free), 1, "very slow frame: by the overshoot, at least one");
    assert_eq!(next_spp(1, floor * 20.0, floor, free), 1);
}

/// With vsync on a 60 Hz display every frame takes ~16.7 ms however light: that is the
/// refresh, not a slow GPU, so the samples grow; a missed refresh (two intervals) cuts them.
#[test]
fn samples_per_frame_grow_at_60_hz_and_drop_on_a_missed_refresh() {
    let refresh_seconds = 1.0 / 60.0;
    let mut control = SppControl::default();
    let mut spp = 2;

    for _ in 0..10 {
        spp = control.next(spp, refresh_seconds);
    }

    assert_eq!(spp, 12, "one more per frame at the refresh rate");

    let cut = control.next(spp, 2.0 * refresh_seconds);
    assert!(cut < spp && cut >= spp / 2, "a missed refresh cuts: {spp} -> {cut}");

    // No climb straight back to the frame that missed: steady for a while, then growth again
    let mut after = cut;
    for _ in 0..SPP_GROW_PAUSE_FRAMES - 1 {
        after = control.next(after, refresh_seconds);
    }

    assert_eq!(after, cut, "steady after the cut");

    for _ in 0..3 {
        after = control.next(after, refresh_seconds);
    }

    assert!(after > cut, "then it grows again");
}

/// Frames that are not paced by the display (or take almost no work) can be a few ms; a frame
/// that then does real work must not read as slow and cut the samples to one (the render was
/// left grainy for seconds).
#[test]
fn a_few_very_quick_frames_do_not_collapse_the_samples_per_frame() {
    let mut control = SppControl::default();
    for _ in 0..5 {
        control.next(4, 0.003);
    }

    let working_seconds = 0.012;
    let mut spp = 4;

    for _ in 0..10 {
        spp = control.next(spp, working_seconds);
    }

    assert!(spp >= 4, "12 ms frames after 3 ms ones are fine: {spp}");
}

/// Invalid timings are ignored and old timings expire within the bounded window.
#[test]
fn the_frame_floor_is_the_quickest_recent_frame_within_range() {
    let mut floor = FrameFloor::default();

    assert_eq!(floor.push(1.0 / 60.0), 1.0 / 60.0);
    assert_eq!(floor.push(0.05), 1.0 / 60.0, "a slow frame does not raise it");
    assert_eq!(floor.push(f64::NAN), 1.0 / 60.0, "a broken time is ignored");
    assert_eq!(floor.push(0.0001), FLOOR_RANGE_S.0, "never below the quick end of the range");

    for _ in 0..FLOOR_FRAMES {
        floor.push(0.2);
    }

    assert_eq!(floor.push(0.2), FLOOR_RANGE_S.1, "only recent frames count, and at most 1/30 s");
}

/// Resolution changes preserve approximate tracing work within the sample limits.
#[test]
fn samples_per_frame_follow_the_pixel_count_when_the_size_changes() {
    assert_eq!(rescale_spp(12, (500, 400), (1000, 800)), 3, "four times the pixels: a quarter of the samples");
    assert_eq!(rescale_spp(3, (1000, 800), (500, 400)), 12);
    assert_eq!(rescale_spp(1, (500, 400), (1000, 800)), 1, "never below one");
    assert_eq!(rescale_spp(16, (100, 100), (10, 10)), MAX_SPP, "never above the cap");
}

/// Loading throttles texture synchronization without delaying the first or settled update.
#[test]
fn loading_textures_are_taken_in_at_a_limited_rate() {
    assert!(take_in_textures(false, 1.0, 1.0), "not loading: every frame");
    assert!(!take_in_textures(true, 1.0 + LOADING_RESTART_S * 0.5, 1.0));
    assert!(take_in_textures(true, 1.0 + LOADING_RESTART_S, 1.0));
    assert!(take_in_textures(true, 0.0, f64::MIN), "the first frame always");
}
