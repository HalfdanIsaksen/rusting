//! Rusting desktop application: opens the editor window and runs the event loop.
//!
//! winit drives the window, egui (via egui-winit and egui-wgpu) draws the
//! panels, and the renderer draws the canvas into its own texture, which egui
//! shows in the canvas pane (ADR-002, ADR-021). Frames are drawn only on demand.

mod audio;
mod brush_pictures;
mod brush_view;
mod brushes;
mod export;
mod icon;
mod import;
mod layout_file;
mod open_files;
mod pen;
mod recent_files;
mod shell;
mod update_check;

use document::animation_core::Rgba;
use document::animation_core::Vec2;
use document::animation_core::glam::Mat4;
use document::drawing::{Fill, ItemId, PaintItem, Stroke, VectorDrawing};
use document::scene::BlendMode;
use document::{MaskRole, RenderLayer, Styled};
use renderer::{
    CanvasFrame, CanvasRenderer, DrawList, DrawListBuilder, Gpu, Mesh, OffscreenRenderer,
    StrokeDraw, StrokeKey, Viewport, affine_matrix, fill_color, fill_gradient, stroke_color,
    transform_matrix,
};
use shell::Shell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};

/// GPU-side state, created once the window exists.
struct Graphics {
    gpu: Gpu,
    egui_renderer: egui_wgpu::Renderer,
    canvas: CanvasRenderer,
    /// The canvas texture as egui knows it.
    canvas_texture: egui::TextureId,
    /// What the canvas texture currently shows, to skip identical re-renders.
    last_canvas: Option<CanvasState>,
    /// Renders export frames; created on the first export.
    offscreen: Option<OffscreenRenderer>,
    /// Renders the View → Preview image; created when it first opens.
    preview: Option<PreviewGraphics>,
    /// The Brush Editor's tip, grain and scratchpad pictures.
    brush_view: brush_view::BrushEditorView,
}

/// The preview window's own small canvas. It has its own mesh cache and
/// uniform buffers, so it never disturbs the editor canvas, and it only
/// re-renders when what it shows changes.
struct PreviewGraphics {
    canvas: CanvasRenderer,
    texture: egui::TextureId,
    /// What the preview texture currently shows.
    last: Option<PreviewState>,
}

impl PreviewGraphics {
    fn new(device: &wgpu::Device, egui_renderer: &mut egui_wgpu::Renderer) -> Self {
        let canvas = CanvasRenderer::new(device);
        let texture = egui_renderer.register_native_texture(
            device,
            canvas.display_view(),
            wgpu::FilterMode::Linear,
        );
        Self {
            canvas,
            texture,
            last: None,
        }
    }
}

/// Everything that determines the preview image.
#[derive(Clone, Debug, PartialEq)]
struct PreviewState {
    size: (u32, u32),
    canvas_size: Vec2,
    background: Option<Rgba>,
    draws: DrawList,
    geometry_generation: u64,
}

/// Everything that determines the canvas image.
#[derive(Clone, Debug, PartialEq)]
struct CanvasState {
    viewport: Viewport,
    size: (u32, u32),
    background: Option<Rgba>,
    draws: DrawList,
    geometry_generation: u64,
}

struct App {
    window: Option<Arc<Window>>,
    graphics: Option<Graphics>,
    egui_ctx: egui::Context,
    egui_state: Option<egui_winit::State>,
    /// Tablet pen pressure on macOS (ADR-025); set up with the window.
    pen: Option<pen::PenInput>,
    shell: Shell,
    /// Plays audio layers along with playback and scrubbing.
    audio: audio::AudioPlayer,
    /// When egui asked to be repainted next (for animations, tooltips, ...).
    next_repaint: Option<Instant>,
    /// The window title last set, to avoid redundant updates.
    title: String,
    /// Set when startup fails, so `main` can report it after the loop exits.
    fatal: Option<String>,
    /// Where the panel layout is saved between launches (ADR-021).
    layout_path: Option<PathBuf>,
    /// Looks for a newer release and shows the update dialog (ADR-026).
    updates: update_check::UpdateChecker,
}

impl App {
    /// The app showing the project at `open` if given and readable, or else
    /// the start menu for a new document. `proxy` wakes the event loop when
    /// the update check gets its answer.
    fn new(open: Option<&Path>, proxy: winit::event_loop::EventLoopProxy<()>) -> Self {
        let mut session = ui::Session::new();
        session.set_brush_presets(brushes::presets());
        let layout_path = layout_file::path();
        if let Some(path) = &layout_path {
            layout_file::load(&mut session, path);
        }
        session.recent_files = recent_files::load();
        if !open.is_some_and(|path| session.open_path(path)) {
            session.show_start_menu(ui::StartMenu::new(Default::default(), false));
        }
        let mut updates = update_check::UpdateChecker::new(move || {
            let _ = proxy.send_event(());
        });
        updates.on_launch();
        Self {
            window: None,
            graphics: None,
            egui_ctx: {
                let ctx = egui::Context::default();
                ui::theme::apply(&ctx);
                ctx
            },
            egui_state: None,
            pen: None,
            shell: Shell::new(session),
            audio: audio::AudioPlayer::new(),
            next_repaint: None,
            title: String::new(),
            fatal: None,
            layout_path,
            updates,
        }
    }

    fn init(&mut self, event_loop: &ActiveEventLoop) -> Result<(), String> {
        let attrs = Window::default_attributes()
            .with_title("Rusting")
            .with_inner_size(winit::dpi::LogicalSize::new(1280.0, 800.0))
            .with_window_icon(icon::window_icon());
        icon::set_dock_icon();
        let window = Arc::new(event_loop.create_window(attrs).map_err(|e| e.to_string())?);
        let size = window.inner_size();
        let gpu = pollster::block_on(Gpu::new(window.clone(), size.width, size.height))
            .map_err(|e| e.to_string())?;

        let mut egui_renderer = egui_wgpu::Renderer::new(
            gpu.device(),
            gpu.surface_format(),
            egui_wgpu::RendererOptions::default(),
        );
        let canvas = CanvasRenderer::new(gpu.device());
        let canvas_texture = egui_renderer.register_native_texture(
            gpu.device(),
            canvas.display_view(),
            wgpu::FilterMode::Nearest,
        );
        let max_texture_side = gpu.device().limits().max_texture_dimension_2d as usize;
        self.egui_state = Some(egui_winit::State::new(
            self.egui_ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(max_texture_side),
        ));
        self.pen = Some(pen::PenInput::new());
        window.request_redraw();
        self.window = Some(window);
        self.graphics = Some(Graphics {
            gpu,
            egui_renderer,
            canvas,
            canvas_texture,
            last_canvas: None,
            offscreen: None,
            preview: None,
            brush_view: brush_view::BrushEditorView::default(),
        });
        Ok(())
    }

    /// Opens the project files the system asked to open (see [`open_files`]),
    /// asking first if that would lose unsaved changes. Only the last one
    /// opens: the app shows one project at a time.
    fn open_requested_files(&mut self) {
        let Some(path) = open_files::take().pop() else {
            return;
        };
        self.shell
            .session
            .request(ui::DiscardAction::OpenFile(path));
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn redraw(&mut self, event_loop: &ActiveEventLoop) {
        let (Some(window), Some(graphics), Some(egui_state)) =
            (&self.window, &mut self.graphics, &mut self.egui_state)
        else {
            return;
        };

        // 1. Build the UI. This also applies pan/zoom input to the viewport.
        let raw_input = egui_state.take_egui_input(window);
        let shell = &mut self.shell;
        let texture = graphics.canvas_texture;
        if shell.session.preview.is_open() && graphics.preview.is_none() {
            graphics.preview = Some(PreviewGraphics::new(
                graphics.gpu.device(),
                &mut graphics.egui_renderer,
            ));
        }
        let preview_texture = graphics.preview.as_ref().map(|p| p.texture);
        let updates = &mut self.updates;
        let output = self.egui_ctx.run_ui(raw_input, |ui| {
            shell.ui(ui, texture, preview_texture);
            let blocked = shell.session.dialog().is_some() || shell.export.is_open();
            updates.ui(ui.ctx(), &mut shell.session, blocked);
        });
        egui_state.handle_platform_output(window, output.platform_output);
        let title = shell.session.title();
        if title != self.title {
            window.set_title(&title);
            self.title = title;
        }

        let Graphics {
            gpu,
            egui_renderer,
            canvas,
            canvas_texture,
            last_canvas,
            offscreen,
            preview,
            brush_view,
        } = graphics;

        // 2. Size the canvas texture to the panel and gather what to draw.
        // Nothing to draw while the start menu covers the window.
        let viewport = shell
            .viewport
            .filter(|_| shell.session.start_menu().is_none());
        // The workspace around the canvas follows the theme.
        let workspace = egui::Rgba::from(
            ui::theme::palette(self.egui_ctx.global_style().visuals.dark_mode).code_bg,
        );
        canvas.style.workspace =
            document::animation_core::Rgba::rgb(workspace.r(), workspace.g(), workspace.b());
        let canvas_state = viewport.map(|viewport| {
            let (width, height) = viewport.physical_size();
            if canvas.resize(gpu.device(), width, height) {
                egui_renderer.update_egui_texture_from_wgpu_texture(
                    gpu.device(),
                    canvas.display_view(),
                    wgpu::FilterMode::Nearest,
                    *canvas_texture,
                );
            }
            let draws = collect_draws(gpu.device(), canvas, shell);
            // Build the next frames' meshes before they are due (after the
            // current frame's, so the generation below covers both).
            let playing = shell.session.playback.is_playing();
            canvas.keep_unused_meshes(playing);
            if playing {
                prepare_upcoming(gpu.device(), canvas, &shell.session);
            }
            CanvasState {
                viewport,
                size: canvas.target().size(),
                background: shell.background(),
                draws,
                geometry_generation: canvas.stroke_cache().generation(),
            }
        });
        let canvas_state = canvas_state.filter(|state| last_canvas.as_ref() != Some(state));
        let preview_state = match (shell.preview_size, preview.as_mut()) {
            (Some(size), Some(preview)) => {
                prepare_preview(gpu, egui_renderer, preview, shell, size)
            }
            _ => None,
        };

        // 3. Upload egui textures and geometry, then draw canvas + UI.
        // egui 0.37 asserts that every texture delta is consumed.
        let mut textures_delta = output.textures_delta;
        for (id, deltas) in textures_delta.set.drain() {
            for delta in &deltas {
                egui_renderer.update_texture(gpu.device(), gpu.queue(), id, delta);
            }
        }
        let jobs = self
            .egui_ctx
            .tessellate(output.shapes, output.pixels_per_point);
        let (width, height) = gpu.surface_size();
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [width, height],
            pixels_per_point: output.pixels_per_point,
        };
        let presented = gpu.render_frame(|device, queue, encoder, view| {
            if let Some(state) = &canvas_state {
                canvas.render(
                    device,
                    queue,
                    encoder,
                    &state.viewport,
                    &CanvasFrame {
                        background: state.background,
                        strokes: &state.draws,
                    },
                );
            }
            if let (Some(state), Some(preview)) = (&preview_state, preview.as_mut()) {
                preview.canvas.render_bare(
                    device,
                    queue,
                    encoder,
                    &Viewport::filling(state.canvas_size, state.size),
                    &CanvasFrame {
                        background: state.background,
                        strokes: &state.draws,
                    },
                );
            }
            let commands = egui_renderer.update_buffers(device, queue, encoder, &jobs, &screen);
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("egui"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            egui_renderer.render(&mut pass, &jobs, &screen);
            commands
        });
        if presented && let Some(state) = canvas_state {
            *last_canvas = Some(state);
        }
        if presented && let (Some(state), Some(preview)) = (preview_state, preview.as_mut()) {
            preview.last = Some(state);
        }
        for id in textures_delta.free.drain() {
            egui_renderer.free_texture(&id);
        }

        // 4. Native dialogs and quitting, requested by the UI.
        let window = window.clone();
        for request in self.shell.session.take_requests() {
            if request == ui::Request::CheckForUpdates {
                self.updates.check_now(&mut self.shell.session);
            } else {
                handle_request(&mut self.shell, request, event_loop);
            }
            window.request_redraw();
        }

        // Sound follows playback and scrubbing (ADR-020).
        self.audio.update(&mut self.shell.session);

        // 5. Export: ask where to save confirmed options, then render a few
        // frames of the running export (the worker thread encodes them).
        let shell = &mut self.shell;
        if let Some(settings) = shell.export.take_confirmed()
            && let Some(path) = export::ask_path(&settings, &shell.session)
            && let Err(err) = shell.export.start(settings, &path, &shell.session)
        {
            shell.session.show_error("Export failed", err);
        }
        // Brush pictures from artwork (ADR-024).
        if let Some(capture) = shell.session.take_brush_capture() {
            if let Some(picture) =
                brush_pictures::make(gpu.device(), gpu.queue(), offscreen, &capture)
            {
                shell.session.finish_brush_capture(capture.target, picture);
            }
            window.request_redraw();
        }
        if brush_view.update(
            &self.egui_ctx,
            &mut shell.session,
            gpu.device(),
            gpu.queue(),
            offscreen,
        ) {
            window.request_redraw();
        }
        if shell.export.is_running() {
            let offscreen = offscreen.get_or_insert_with(|| OffscreenRenderer::new(gpu.device()));
            if let Some(outcome) = shell.export.pump(gpu.device(), gpu.queue(), offscreen) {
                export::report(outcome, &mut shell.session);
            }
            window.request_redraw();
        }

        // 6. Schedule the next frame only if egui wants one.
        let delay = output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map_or(Duration::MAX, |v| v.repaint_delay);
        if delay.is_zero() {
            window.request_redraw();
        } else {
            self.next_repaint = Instant::now().checked_add(delay);
        }
    }
}

/// Sizes the preview texture and gathers the document content at the
/// preview's frame: no onion skins, tool previews or selection, exactly as
/// export draws it. `None` when the preview already shows this.
fn prepare_preview(
    gpu: &Gpu,
    egui_renderer: &mut egui_wgpu::Renderer,
    preview: &mut PreviewGraphics,
    shell: &Shell,
    (width, height): (u32, u32),
) -> Option<PreviewState> {
    let device = gpu.device();
    if preview.canvas.resize(device, width, height) {
        egui_renderer.update_egui_texture_from_wgpu_texture(
            device,
            preview.canvas.display_view(),
            wgpu::FilterMode::Linear,
            preview.texture,
        );
    }
    let doc = &shell.session.document;
    let mut draws =
        DrawListBuilder::new(device, preview.canvas.stroke_cache_mut()).with_assets(doc.assets());
    draws.render_list(&doc.evaluate(shell.session.preview_frame()));
    let draws = draws.finish();
    let state = PreviewState {
        size: preview.canvas.target().size(),
        canvas_size: Vec2::new(doc.canvas.width as f32, doc.canvas.height as f32),
        background: shell.background(),
        draws,
        geometry_generation: preview.canvas.stroke_cache().generation(),
    };
    (preview.last.as_ref() != Some(&state)).then_some(state)
}

/// Meshes to draw this frame, bottom to top: onion skins, the document at
/// the current frame (each drawing's fills under its strokes; strokes being
/// erased are replaced by what is left of them, and selected items being
/// dragged are moved), the stroke being drawn, and the debug triangle.
/// Export draws the same document content through the same
/// [`DrawListBuilder::render_list`] rules, without the editor-only parts.
fn collect_draws(device: &wgpu::Device, canvas: &mut CanvasRenderer, shell: &Shell) -> DrawList {
    let session = &shell.session;
    let doc = &session.document;
    let frame = session.current_frame();
    let mut draws =
        DrawListBuilder::new(device, canvas.stroke_cache_mut()).with_assets(doc.assets());
    // A built-in brush joins the library with its first stroke; until then
    // the stroke being drawn finds it here (ADR-022).
    if let Some(preset) = session
        .brush()
        .and_then(|id| session.brush_presets().iter().find(|p| p.id == id))
    {
        draws = draws.with_brush(preset.id, &preset.data);
    }

    for skin in session.onion.collect(doc, frame) {
        let transform = transform_matrix(&skin.transform);
        for item in skin.drawing.paint_order() {
            match item {
                PaintItem::Fill(fill) => {
                    draws.fill(fill, skin.color.with_opacity(fill.opacity), None, transform);
                }
                PaintItem::Stroke(stroke) => draws.stroke(
                    stroke,
                    skin.color.with_opacity(stroke.style.opacity),
                    transform,
                ),
                // Onion skins are tinted outlines of the drawing; a picture
                // has no tintable shape, so it is left out.
                PaintItem::Image(_) => {}
            }
        }
    }

    let erasing = session.tools.erasing();
    let erasing_fills = session.tools.erasing_fills();
    // The stroke or shape being drawn: its layer, fill and stroke.
    let preview = session
        .tools
        .preview()
        .map(|(layer, stroke)| (layer, None, Some(stroke)))
        .or_else(|| session.tools.shape_preview())
        .or_else(|| {
            session
                .text_preview()
                .map(|(layer, fill)| (layer, Some(fill), None))
        });
    let preview_order = session.tools.preview_order();
    // Selected items being dragged are drawn moved by the drag offset, or
    // scaled/rotated copies while the transform tool drags (copies, so brush
    // widths match what release commits).
    let offset = session.tools.move_offset();
    let reshape = session.tools.transform_preview();
    let selection_layer = session.tools.selection_at().map(|(layer, _)| layer);
    let selected = session.tools.selection();
    let list = doc.evaluate(frame);
    // View → Show Mask (ADR-027): the active mask layer is drawn once more
    // on top, tinted and unmasked, so its shape shows while it masks.
    let shown_mask = session.shown_mask();
    let mut overlay: Vec<(RenderLayer<'_>, bool)> = Vec::new();
    for l in &list.layers {
        let plain = RenderLayer {
            blend: BlendMode::Normal,
            mask: MaskRole::None,
            ..*l
        };
        // A mask hiding two layers is in the list twice: show it once.
        if l.mask == MaskRole::Mask
            && Some(l.layer_id) == shown_mask
            && !overlay.contains(&(plain, true))
        {
            overlay.push((plain, true));
        }
    }
    let layers: Vec<_> = list
        .layers
        .iter()
        .map(|l| (*l, false))
        .chain(overlay)
        .collect();
    let mut previewed = false;
    for (i, (layer, is_overlay)) in layers.iter().enumerate() {
        draws.adjustments(&list, i);
        draws.set_tint(is_overlay.then_some(ui::session::MASK_TINT));
        draws.set_layer(Some(layer.layer_id), layer.blend, layer.mask);
        draws.set_styles(layer.layer_id, layer.styled);
        let transform = affine_matrix(&layer.transform);
        if layer.in_object {
            // Objects are not edited in place: draw their contents as they
            // are, carried along while the selected object is dragged.
            let transform =
                if session.tools.selected_instance().map(|(l, _)| l) == Some(layer.layer_id) {
                    affine_matrix(&(session.tools.selection_transform() * layer.transform))
                } else {
                    transform
                };
            draw_items(&mut draws, layer.drawing, layer.opacity, transform);
            continue;
        }
        let moved = transform * Mat4::from_translation(offset.extend(0.0));
        let is_selection_layer = selection_layer == Some(layer.layer_id);
        let is_moving = is_selection_layer && offset != Vec2::ZERO;
        let reshaping =
            |item: ItemId| reshape.filter(|_| is_selection_layer && selected.contains(&item));
        let place = |item: ItemId| {
            if is_moving && selected.contains(&item) {
                moved
            } else {
                transform
            }
        };
        // The stroke or shape being drawn on this layer is drawn where it
        // will land in the paint order (ADR-010).
        let with_preview = preview
            .clone()
            .filter(|(id, ..)| *id == layer.layer_id)
            .map(|(_, fill, stroke)| {
                previewed = true;
                ui::paint_order::with_preview(layer.drawing, fill, stroke, preview_order)
            });
        let drawing = with_preview.as_ref().unwrap_or(layer.drawing);
        for painted in drawing.paint_order() {
            match painted {
                PaintItem::Image(image) => {
                    let item = ItemId::Image(image.id);
                    if let Some(t) = reshaping(item) {
                        draws.image(&image.transformed(&t), layer.opacity, transform);
                    } else {
                        draws.image(image, layer.opacity, place(item));
                    }
                }
                PaintItem::Fill(fill) => {
                    let item = ItemId::Fill(fill.id);
                    if let Some(t) = reshaping(item) {
                        let fill = fill.transformed(&t);
                        draws.fill(
                            &fill,
                            fill_color(&fill, layer.opacity),
                            fill_gradient(&fill, layer.opacity),
                            transform,
                        );
                    } else if !erasing_fills.contains(&fill.id) {
                        draws.fill(
                            fill,
                            fill_color(fill, layer.opacity),
                            fill_gradient(fill, layer.opacity),
                            place(item),
                        );
                    } else {
                        for piece in session.tools.fill_erase_preview(fill.id) {
                            draws.fill(
                                piece,
                                fill_color(piece, layer.opacity),
                                fill_gradient(piece, layer.opacity),
                                transform,
                            );
                        }
                    }
                }
                PaintItem::Stroke(stroke) => {
                    let item = ItemId::Stroke(stroke.id);
                    if let Some(t) = reshaping(item) {
                        let stroke = stroke.transformed(&t);
                        draws.stroke(&stroke, stroke_color(&stroke, layer.opacity), transform);
                    } else if !erasing.contains(&stroke.id) {
                        draws.stroke(stroke, stroke_color(stroke, layer.opacity), place(item));
                    } else {
                        for piece in session.tools.erase_preview(stroke.id) {
                            draws.stroke(piece, stroke_color(piece, layer.opacity), transform);
                        }
                    }
                }
            }
        }
    }
    if layers.len() == list.layers.len() {
        draws.adjustments(&list, layers.len());
    }
    draws.set_tint(None);
    // The active layer shows nothing yet at this frame: draw the preview on top.
    if let Some((layer_id, fill, stroke)) = preview.filter(|_| !previewed) {
        draws.set_tint((Some(layer_id) == shown_mask).then_some(ui::session::MASK_TINT));
        let layer = doc.layers().get(layer_id);
        let transform = layer.map_or(Mat4::IDENTITY, |l| transform_matrix(&l.transform));
        let mut opacity = layer.map_or(1.0, |l| l.opacity);
        if let Some(styles) = layer.and_then(|l| l.shown_styles()) {
            draws.set_styles(layer_id, Some(Styled { styles, opacity }));
            opacity = 1.0;
        }
        // shortcut: a first stroke on an empty mask layer previews unmasked, fine until users mind.
        draws.set_layer(
            Some(layer_id),
            layer.map_or(BlendMode::Normal, |l| l.blend),
            MaskRole::None,
        );
        draw_preview(&mut draws, fill, stroke, opacity, transform);
        draws.set_tint(None);
    }

    if shell.debug.test_triangle {
        let id = shell.debug_triangle_id;
        let canvas_size = &doc.canvas;
        let (w, h) = (canvas_size.width as f32, canvas_size.height as f32);
        let device = draws.device();
        draws.cache().ensure(
            device,
            id,
            StrokeKey::from_raw(u64::from(canvas_size.width) << 32 | u64::from(canvas_size.height)),
            || {
                Some(Mesh {
                    vertices: vec![[0.2 * w, 0.8 * h], [0.5 * w, 0.2 * h], [0.8 * w, 0.8 * h]],
                    indices: vec![0, 1, 2],
                })
            },
        );
        draws.push(StrokeDraw {
            id: id.into(),
            color: Rgba::new(0.8, 0.05, 0.1, 0.85),
            gradient: None,
            transform: Mat4::IDENTITY,
            layer: None,
            blend: BlendMode::Normal,
            mask: MaskRole::None,
            brush: None,
        });
    }
    draws.finish()
}

/// Most time one redraw spends building meshes for frames still to come.
const PREPARE_BUDGET: Duration = Duration::from_millis(6);

/// Builds the meshes of the frames playback shows in the next second, so a
/// drawing is ready when its frame comes up. Built on demand instead, a
/// detailed drawing stalls its frame and the clock skips the frames after
/// it. Stops once [`PREPARE_BUDGET`] is spent; the next redraw carries on.
/// Frames already prepared only cost a cache lookup per item.
fn prepare_upcoming(device: &wgpu::Device, canvas: &mut CanvasRenderer, session: &ui::Session) {
    let started = Instant::now();
    let doc = &session.document;
    let ahead = doc.fps.as_f64().ceil().max(1.0) as usize;
    let mut draws =
        DrawListBuilder::new(device, canvas.stroke_cache_mut()).with_assets(doc.assets());
    for frame in session.playback.upcoming(session.current_frame(), ahead) {
        if started.elapsed() >= PREPARE_BUDGET {
            break;
        }
        draws.render_list(&doc.evaluate(frame));
    }
}

/// Adds every item of `drawing` in paint order, unchanged.
fn draw_items(
    draws: &mut DrawListBuilder<'_>,
    drawing: &VectorDrawing,
    opacity: f32,
    transform: Mat4,
) {
    for item in drawing.paint_order() {
        match item {
            PaintItem::Image(image) => draws.image(image, opacity, transform),
            PaintItem::Fill(fill) => draws.fill(
                fill,
                fill_color(fill, opacity),
                fill_gradient(fill, opacity),
                transform,
            ),
            PaintItem::Stroke(stroke) => {
                draws.stroke(stroke, stroke_color(stroke, opacity), transform);
            }
        }
    }
}

/// Adds the stroke or shape being drawn: its fill, then its stroke.
fn draw_preview(
    draws: &mut DrawListBuilder<'_>,
    fill: Option<Fill>,
    stroke: Option<Stroke>,
    opacity: f32,
    transform: Mat4,
) {
    if let Some(fill) = fill {
        draws.fill(
            &fill,
            fill_color(&fill, opacity),
            fill_gradient(&fill, opacity),
            transform,
        );
    }
    if let Some(stroke) = stroke {
        draws.stroke(&stroke, stroke_color(&stroke, opacity), transform);
    }
}

/// Native file dialogs (via `rfd`) and quitting, on behalf of the UI.
fn handle_request(shell: &mut Shell, request: ui::Request, event_loop: &ActiveEventLoop) {
    if let ui::Request::Export(kind) = request {
        shell.export.open(kind, &shell.session);
        return;
    }
    let session = &mut shell.session;
    let dialog = || {
        let dialog =
            rfd::FileDialog::new().add_filter("Rusting project", &[ui::session::PROJECT_EXTENSION]);
        match session.path.as_deref().and_then(Path::parent) {
            Some(dir) => dialog.set_directory(dir),
            None => dialog,
        }
    };
    match request {
        ui::Request::OpenDialog => {
            if let Some(path) = dialog().set_title("Open Project").pick_file() {
                session.open_path(&path);
            }
        }
        ui::Request::SaveAsDialog => {
            let name = session
                .path
                .as_deref()
                .and_then(Path::file_name)
                .map_or_else(
                    || {
                        format!(
                            "{}.{}",
                            session.document.name,
                            ui::session::PROJECT_EXTENSION
                        )
                    },
                    |n| n.to_string_lossy().into_owned(),
                );
            if let Some(path) = dialog()
                .set_title("Save Project")
                .set_file_name(name)
                .save_file()
            {
                session.save_to(&path);
            } else {
                session.cancel_save_as();
            }
        }
        ui::Request::Quit => event_loop.exit(),
        ui::Request::ImportDialog => {
            let picked = rfd::FileDialog::new()
                .set_title("Import")
                .add_filter("Pictures and sounds", import::ALL_EXTENSIONS)
                .add_filter("Images (PNG, JPEG)", import::EXTENSIONS)
                .add_filter("Audio (MP3, WAV)", import::AUDIO_EXTENSIONS)
                .add_filter("Brushes (.rustbrush)", &[brushes::EXTENSION])
                .pick_files();
            for path in picked.unwrap_or_default() {
                if !import_file(session, &path) {
                    break;
                }
            }
        }
        ui::Request::ExportBrushDialog(id) => {
            let Some(asset) = session.document.asset(id) else {
                return;
            };
            let Some(data) = asset.brush() else {
                return;
            };
            let name = asset.name.clone();
            if let Some(path) = dialog()
                .set_title("Export Brush")
                .add_filter("Brush (.rustbrush)", &[brushes::EXTENSION])
                .set_file_name(format!("{name}.{}", brushes::EXTENSION))
                .save_file()
            {
                match brushes::write(&path, &name, data) {
                    Ok(()) => session.set_status(format!("Exported brush {name}")),
                    Err(err) => session.show_error("Could not export brush", err),
                }
            }
        }
        // Export and brush captures need the GPU, and the update check its
        // state; the main loop runs them.
        ui::Request::Export(_)
        | ui::Request::CaptureBrushPicture
        | ui::Request::CheckForUpdates => {}
    }
}

/// Imports one picked file into the session: a picture onto the canvas, a
/// sound onto a new audio layer. Returns false (after showing why) if it
/// could not, so the rest of a multi-file pick is skipped.
fn import_file(session: &mut ui::Session, path: &Path) -> bool {
    let name = path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    match import::file_kind(path) {
        Some(import::FileKind::Picture) => match import::read_image(path) {
            Ok(data) => session.import_image(&name, data),
            Err(err) => {
                session.show_error("Could not import image", format!("{name}\n\n{err}"));
                false
            }
        },
        Some(import::FileKind::Audio(format)) => match import::read_audio(path, format) {
            Ok(data) => session.import_audio(&name, data).is_some(),
            Err(err) => {
                session.show_error("Could not import audio", format!("{name}\n\n{err}"));
                false
            }
        },
        Some(import::FileKind::Brush) => match brushes::read(path) {
            Ok(package) => session.import_brush(&package.name, package.data).is_some(),
            Err(err) => {
                session.show_error("Could not import brush", format!("{name}\n\n{err}"));
                false
            }
        },
        None => {
            session.show_error(
                "Could not import file",
                format!(
                    "{name}\n\nOnly PNG and JPEG pictures, MP3 and WAV sounds and .rustbrush \
                     brushes can be imported."
                ),
            );
            false
        }
    }
}

impl ApplicationHandler for App {
    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        // Only a window that opened has a layout worth keeping.
        if let (Some(path), Some(_)) = (&self.layout_path, &self.window) {
            layout_file::save(&mut self.shell.session, path);
        }
        recent_files::save(&self.shell.session.recent_files);
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        if let Err(err) = self.init(event_loop) {
            tracing::error!(%err, "startup failed");
            self.fatal = Some(err);
            event_loop.exit();
            return;
        }
        self.open_requested_files();
    }

    /// Files to open (see [`open_files`]) or the update check's answer.
    fn user_event(&mut self, _event_loop: &ActiveEventLoop, (): ()) {
        self.open_requested_files();
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some(window) = self.window.clone() else {
            return;
        };
        // A tablet pen on macOS: its pressure goes to egui as a touch just
        // before the mouse event it belongs to.
        if let (Some(pen), Some(state)) = (&mut self.pen, &mut self.egui_state)
            && let Some(touch) = pen.touch_for(
                &event,
                egui_winit::pixels_per_point(&self.egui_ctx, &window),
            )
        {
            state.egui_input_mut().events.push(touch);
        }
        // egui-winit asks for a repaint on `RedrawRequested` itself, which
        // would redraw forever; that event is ours alone.
        if !matches!(event, WindowEvent::RedrawRequested)
            && let Some(state) = &mut self.egui_state
            && state.on_window_event(&window, &event).repaint
        {
            window.request_redraw();
        }
        match event {
            WindowEvent::CloseRequested => {
                // Asks first if there are unsaved changes; quits via a request.
                self.shell.session.request(ui::DiscardAction::Quit);
                window.request_redraw();
            }
            WindowEvent::Resized(size) => {
                if let Some(graphics) = &mut self.graphics {
                    graphics.gpu.resize(size.width, size.height);
                }
                window.request_redraw();
            }
            WindowEvent::ScaleFactorChanged { .. } => window.request_redraw(),
            WindowEvent::RedrawRequested => self.redraw(event_loop),
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        match self.next_repaint {
            Some(at) if at <= Instant::now() => {
                self.next_repaint = None;
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
                event_loop.set_control_flow(ControlFlow::Wait);
            }
            Some(at) => event_loop.set_control_flow(ControlFlow::WaitUntil(at)),
            None => event_loop.set_control_flow(ControlFlow::Wait),
        }
    }
}

fn main() -> std::process::ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,wgpu_core=warn,wgpu_hal=warn".into()),
        )
        .init();

    let event_loop = match EventLoop::new() {
        Ok(event_loop) => event_loop,
        Err(err) => {
            tracing::error!(%err, "could not create event loop");
            return std::process::ExitCode::FAILURE;
        }
    };
    // Finder's double-click and the Dock hand files over separately.
    open_files::install(event_loop.create_proxy());
    // `rusting path/to/file.rusting` opens that project.
    let open = std::env::args_os().nth(1).map(PathBuf::from);
    let mut app = App::new(open.as_deref(), event_loop.create_proxy());
    if let Err(err) = event_loop.run_app(&mut app) {
        tracing::error!(%err, "event loop error");
        return std::process::ExitCode::FAILURE;
    }
    match app.fatal {
        Some(err) => {
            eprintln!("Rusting failed to start: {err}");
            std::process::ExitCode::FAILURE
        }
        None => std::process::ExitCode::SUCCESS,
    }
}
