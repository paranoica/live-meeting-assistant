//! The on-screen overlay: an override-redirect XWayland window that stays above everything
//! and never takes focus. Clicks pass through it until focus mode makes it clickable.
//!
//! GNOME's compositor has no layer-shell, so a native Wayland window cannot stay on top; an X11
//! override-redirect window can. Input passes through because the window's XShape input
//! region is empty.

mod draw;
mod prefs;

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;
use egui_wgpu::{Renderer, RendererOptions, ScreenDescriptor};
use tokio::sync::mpsc;
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::platform::x11::{WindowAttributesExtX11, WindowType};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowId, WindowLevel};

use crate::config::OverlayConfig;
use crate::control::Command;
use crate::hub::ViewState;
use crate::i18n::Lang;
use crate::x11::XWindow;
use draw::{Action, View};
use prefs::{OPACITY_MIN, Prefs, ZOOM_MAX, ZOOM_MIN};

/// Font family for bold text; falls back to the regular face when no bold one is installed.
const BOLD: &str = "lma-bold";

#[derive(Debug, Clone)]
pub enum UiEvent {
    State(Box<ViewState>),
    /// Hide for a screenshot; every `ShotHide` is followed by one `ShotShow`.
    ShotHide,
    ShotShow,
    Toggle,
    Focus,
    /// Steps from the global shortcuts, the same as the panel's own buttons.
    Zoom(f32),
    Opacity(f32),
    Quit,
}

pub type Proxy = EventLoopProxy<UiEvent>;

pub fn event_loop() -> anyhow::Result<EventLoop<UiEvent>> {
    use winit::platform::x11::EventLoopBuilderExtX11;
    let mut builder = EventLoop::<UiEvent>::with_user_event();
    builder.with_x11();
    builder.build().context("cannot open the X display (XWayland); run with --no-overlay")
}

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    renderer: Renderer,
}

/// The monitor the panel starts on and its size at zoom 1, in physical pixels.
#[derive(Debug, Clone, Copy)]
struct Geometry {
    monitor: (i32, i32, u32, u32),
    margin: i32,
    base: (u32, u32),
    screen: (i32, i32, i32, i32),
}

impl Geometry {
    /// Top centre of the monitor, `margin` below its edge: under the GNOME top bar, next to
    /// the webcam, and away from the call controls at the bottom.
    fn home(&self, size: (u32, u32)) -> (i32, i32) {
        let (mx, my, mw, mh) = self.monitor;
        let x = mx + (i64::from(mw) - i64::from(size.0)).max(0) as i32 / 2;
        let y = (my + self.margin).min(my + mh as i32 - size.1 as i32).max(my);
        (x, y)
    }
}

pub struct Overlay {
    cfg: OverlayConfig,
    commands: mpsc::Sender<Command>,
    state: ViewState,
    state_at: Instant,
    blocks: Vec<crate::md::Block>,
    window: Option<Arc<Window>>,
    x: Option<XWindow>,
    gpu: Option<Gpu>,
    egui_ctx: egui::Context,
    egui_state: Option<egui_winit::State>,
    geo: Option<Geometry>,
    pos: (i32, i32),
    prefs: Prefs,
    prefs_path: Option<std::path::PathBuf>,
    lang: Lang,
    /// Screenshots in flight that want the panel out of the picture; a counter, because a
    /// cancelled ask can show the panel after the next ask has hidden it.
    shot_hides: u32,
    user_hidden: bool,
    focus: bool,
    drag: Option<((i32, i32), (i32, i32))>,
    repaint_at: Option<Instant>,
}

impl Overlay {
    pub fn new(cfg: OverlayConfig, commands: mpsc::Sender<Command>) -> Self {
        let prefs_path = Prefs::path();
        let prefs = prefs_path.as_deref().map(Prefs::load).unwrap_or_default();
        let lang = prefs.lang.unwrap_or_else(|| Lang::resolve(&cfg.language));
        Self {
            cfg,
            commands,
            state: ViewState::default(),
            state_at: Instant::now(),
            blocks: Vec::new(),
            window: None,
            x: None,
            gpu: None,
            egui_ctx: egui::Context::default(),
            egui_state: None,
            geo: None,
            pos: (0, 0),
            prefs,
            prefs_path,
            lang,
            shot_hides: 0,
            user_hidden: false,
            focus: false,
            drag: None,
            repaint_at: None,
        }
    }

    fn zoom(&self) -> f32 {
        self.prefs.zoom.unwrap_or(1.0)
    }

    fn opacity(&self) -> f32 {
        self.prefs.opacity.unwrap_or(self.cfg.opacity)
    }

    fn size(&self, geo: &Geometry) -> (u32, u32) {
        let z = f64::from(self.zoom());
        let (sw, sh) = ((geo.screen.2 - geo.screen.0) as u32, (geo.screen.3 - geo.screen.1) as u32);
        let w = ((f64::from(geo.base.0) * z).round() as u32).min(sw.max(1));
        let h = ((f64::from(geo.base.1) * z).round() as u32).min(sh.max(1));
        (w, h)
    }

    fn create(&mut self, el: &ActiveEventLoop) -> anyhow::Result<()> {
        let monitor = el
            .primary_monitor()
            .or_else(|| el.available_monitors().next())
            .context("no monitor")?;
        let scale = monitor.scale_factor();
        let (mpos, msize) = (monitor.position(), monitor.size());
        let width = (f64::from(msize.width) * f64::from(self.cfg.width)).round() as u32;
        let height = ((f64::from(self.cfg.height) * scale).round() as u32).min(msize.height);
        let margin = (f64::from(self.cfg.top_margin) * scale).round() as i32;
        let screen =
            el.available_monitors().fold((i32::MAX, i32::MAX, i32::MIN, i32::MIN), |b, m| {
                let (p, s) = (m.position(), m.size());
                (
                    b.0.min(p.x),
                    b.1.min(p.y),
                    b.2.max(p.x + s.width as i32),
                    b.3.max(p.y + s.height as i32),
                )
            });
        let geo = Geometry {
            monitor: (mpos.x, mpos.y, msize.width, msize.height),
            margin,
            base: (width, height),
            screen,
        };
        let size = self.size(&geo);
        let pos = self.prefs.pos.map_or(geo.home(size), |p| on_screen(p, size, screen));
        let attrs = Window::default_attributes()
            .with_title("LMA")
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_window_level(WindowLevel::AlwaysOnTop)
            .with_inner_size(winit::dpi::PhysicalSize::new(size.0, size.1))
            .with_position(winit::dpi::PhysicalPosition::new(pos.0, pos.1))
            .with_override_redirect(true)
            .with_x11_window_type(vec![WindowType::Notification]);
        let window = Arc::new(el.create_window(attrs).context("create overlay window")?);
        let x = XWindow::new(x11_window_id(&window)?, self.cfg.hide_from_screencast)?;
        x.set_click_through(true)?;
        if let Err(e) = x.set_opacity(self.opacity()) {
            tracing::warn!("overlay opacity: {e:#}");
        }

        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let surface = instance.create_surface(window.clone()).context("create surface")?;
        let adapter = pollster(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
        }))
        .context("no GPU adapter for the overlay")?;
        let (device, queue) = pollster(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("lma overlay"),
            ..Default::default()
        }))
        .context("request GPU device")?;
        let px = window.inner_size();
        let mut config = surface
            .get_default_config(&adapter, px.width.max(1), px.height.max(1))
            .context("surface unsupported")?;
        let caps = surface.get_capabilities(&adapter);
        // egui blends in gamma space; an sRGB target would wash its colours out.
        if let Some(f) = caps.formats.iter().find(|f| !f.is_srgb()) {
            config.format = *f;
        }
        if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::PreMultiplied) {
            config.alpha_mode = wgpu::CompositeAlphaMode::PreMultiplied;
        }
        surface.configure(&device, &config);
        let renderer = Renderer::new(&device, config.format, RendererOptions::default());
        install_fonts(&self.egui_ctx);
        self.egui_ctx.set_zoom_factor(self.zoom());
        self.egui_state = Some(egui_winit::State::new(
            self.egui_ctx.clone(),
            self.egui_ctx.viewport_id(),
            &window,
            Some(window.scale_factor() as f32),
            None,
            Some(device.limits().max_texture_dimension_2d as usize),
        ));
        self.gpu = Some(Gpu { device, queue, surface, config, renderer });
        self.geo = Some(geo);
        self.pos = pos;
        self.x = Some(x);
        window.request_redraw();
        self.window = Some(window);
        Ok(())
    }

    fn apply_visibility(&self) {
        if let Some(w) = &self.window {
            w.set_visible(self.shot_hides == 0 && !self.user_hidden);
            w.request_redraw();
        }
    }

    fn set_focus(&mut self, on: bool) {
        self.focus = on;
        self.drag = None;
        if let Some(x) = &self.x
            && let Err(e) = x.set_click_through(!on)
        {
            tracing::warn!("overlay focus mode: {e:#}");
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn save_prefs(&self) {
        if let Some(path) = &self.prefs_path
            && let Err(e) = self.prefs.save(path)
        {
            tracing::warn!("overlay settings not saved: {e:#}");
        }
    }

    /// Applies the zoom to the window size; see `regrow`.
    fn apply_zoom(&mut self, old: (u32, u32)) {
        let (Some(geo), Some(window), Some(x)) = (self.geo, self.window.as_ref(), self.x.as_ref())
        else {
            return;
        };
        let new = self.size(&geo);
        self.pos = on_screen(regrow(self.pos, old, new, geo.screen), new, geo.screen);
        self.egui_ctx.set_zoom_factor(self.zoom());
        let _ = window.request_inner_size(winit::dpi::PhysicalSize::new(new.0, new.1));
        if let Err(e) = x.move_to(self.pos.0, self.pos.1) {
            tracing::warn!("overlay move: {e:#}");
        }
        window.request_redraw();
    }

    fn act(&mut self, action: Action) {
        match action {
            Action::Core(cmd) => {
                if self.commands.try_send(cmd).is_err() {
                    tracing::warn!("overlay: command {} dropped, core busy", cmd.name());
                }
            }
            Action::Focus => self.set_focus(!self.focus),
            Action::Zoom(step) => {
                let Some(geo) = self.geo else { return };
                let old = self.size(&geo);
                let z = ((self.zoom() + step) * 10.0).round() / 10.0;
                self.prefs.zoom = Some(z.clamp(ZOOM_MIN, ZOOM_MAX)).filter(|z| *z != 1.0);
                self.apply_zoom(old);
                // A saved spot moves with the zoom; an unsaved one is recomputed from home.
                if self.prefs.pos.is_some() {
                    self.prefs.pos = Some(self.pos);
                }
                self.save_prefs();
            }
            Action::Opacity(step) => {
                let o = ((self.opacity() + step) * 10.0).round() / 10.0;
                self.prefs.opacity = Some(o.clamp(OPACITY_MIN, 1.0));
                if let Some(x) = &self.x
                    && let Err(e) = x.set_opacity(self.opacity())
                {
                    tracing::warn!("overlay opacity: {e:#}");
                }
                self.save_prefs();
            }
            Action::Lang => {
                self.lang = self.lang.other();
                self.prefs.lang = Some(self.lang);
                self.save_prefs();
            }
            Action::Reset => {
                let Some(geo) = self.geo else { return };
                let old = self.size(&geo);
                self.prefs = Prefs::default();
                self.lang = Lang::resolve(&self.cfg.language);
                self.apply_zoom(old);
                self.pos = geo.home(self.size(&geo));
                if let Some(x) = &self.x {
                    let _ = x.set_opacity(self.opacity());
                    let _ = x.move_to(self.pos.0, self.pos.1);
                }
                self.save_prefs();
            }
            Action::DragStart(moved) => {
                if let Some(p) = self.x.as_ref().and_then(|x| x.pointer().ok()) {
                    // Anchored where the button went down, so the panel does not lag the
                    // pointer by the distance egui needed to tell a drag from a click.
                    let px = moved * self.egui_ctx.pixels_per_point();
                    let pressed = (p.0 - px.x.round() as i32, p.1 - px.y.round() as i32);
                    self.drag = Some((pressed, self.pos));
                }
            }
            Action::Drag => {
                let (Some((start, origin)), Some(x)) = (self.drag, self.x.as_ref()) else {
                    return;
                };
                if let Ok(p) = x.pointer() {
                    self.pos = (origin.0 + p.0 - start.0, origin.1 + p.1 - start.1);
                    let _ = x.move_to(self.pos.0, self.pos.1);
                }
            }
            Action::DragEnd => {
                if self.drag.take().is_some() {
                    self.prefs.pos = Some(self.pos);
                    self.save_prefs();
                }
            }
        }
    }

    fn recorded(&self) -> Duration {
        let base = Duration::from_millis(self.state.recorded_ms);
        if self.state.recording { base + self.state_at.elapsed() } else { base }
    }

    fn render(&mut self) -> anyhow::Result<()> {
        let recorded = self.recorded();
        let (Some(window), Some(egui_state)) = (self.window.clone(), self.egui_state.as_mut())
        else {
            return Ok(());
        };
        let raw = egui_state.take_egui_input(&window);
        let view = View {
            state: &self.state,
            blocks: &self.blocks,
            lang: self.lang,
            focus: self.focus,
            font: self.cfg.font_size,
            recorded,
        };
        let mut actions = Vec::new();
        let output = self.egui_ctx.run_ui(raw, |ui| actions = draw::draw(ui, &view));
        egui_state.handle_platform_output(&window, output.platform_output);
        self.repaint_at = output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|v| v.repaint_delay)
            .filter(|d| *d < Duration::from_secs(5))
            .map(|d| Instant::now() + d);
        let jobs = self.egui_ctx.tessellate(output.shapes, output.pixels_per_point);
        if let Some(gpu) = self.gpu.as_mut() {
            present(gpu, &window, &jobs, &output.textures_delta, output.pixels_per_point);
        }
        for a in actions {
            self.act(a);
        }
        Ok(())
    }
}

fn present(
    gpu: &mut Gpu,
    window: &Window,
    jobs: &[egui::ClippedPrimitive],
    textures: &egui::TexturesDelta,
    pixels_per_point: f32,
) {
    let screen = ScreenDescriptor {
        size_in_pixels: [gpu.config.width, gpu.config.height],
        pixels_per_point,
    };
    for (id, delta) in &textures.set {
        gpu.renderer.update_texture(&gpu.device, &gpu.queue, *id, delta);
    }
    let frame = match gpu.surface.get_current_texture() {
        wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
        wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
            gpu.surface.configure(&gpu.device, &gpu.config);
            window.request_redraw();
            return;
        }
        _ => {
            window.request_redraw();
            return;
        }
    };
    let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder =
        gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("lma") });
    let cmds = gpu.renderer.update_buffers(&gpu.device, &gpu.queue, &mut encoder, jobs, &screen);
    {
        let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("lma pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let mut pass = pass.forget_lifetime();
        gpu.renderer.render(&mut pass, jobs, &screen);
    }
    gpu.queue.submit(cmds.into_iter().chain(std::iter::once(encoder.finish())));
    frame.present();
    for id in &textures.free {
        gpu.renderer.free_texture(id);
    }
}

/// Zoom keeps the top centre in place, so the panel grows down and to both sides; one that
/// would grow past the bottom of the screen moves up instead.
fn regrow(
    pos: (i32, i32),
    old: (u32, u32),
    new: (u32, u32),
    screen: (i32, i32, i32, i32),
) -> (i32, i32) {
    let y = pos.1.min(screen.3 - new.1 as i32).max(screen.1);
    (pos.0 + (old.0 as i32 - new.0 as i32) / 2, y)
}

/// Keeps the top edge and at least a corner of the panel on some screen, so a saved position from a monitor
/// that is gone cannot lose it.
fn on_screen(pos: (i32, i32), size: (u32, u32), screen: (i32, i32, i32, i32)) -> (i32, i32) {
    const KEEP: i32 = 48;
    let w = size.0 as i32;
    let x = pos.0.clamp(screen.0 - w + KEEP, (screen.2 - KEEP).max(screen.0));
    let y = pos.1.clamp(screen.1, (screen.3 - KEEP).max(screen.1));
    (x, y)
}

/// System fonts through fontconfig: egui's built-in face has no bold, and it is thin.
fn install_fonts(ctx: &egui::Context) {
    let find = |pattern: &str| -> Option<Vec<u8>> {
        let out = std::process::Command::new("fc-match").args(["-f", "%{file}", pattern]).output();
        let path = String::from_utf8(out.ok()?.stdout).ok()?;
        std::fs::read(path.trim()).ok()
    };
    let mut fonts = egui::FontDefinitions::default();
    let mut add = |name: &str, data: Option<Vec<u8>>, family: egui::FontFamily| {
        if let Some(bytes) = data {
            fonts.font_data.insert(name.into(), Arc::new(egui::FontData::from_owned(bytes)));
            fonts.families.entry(family).or_default().insert(0, name.into());
        }
    };
    add("sans", find("sans-serif"), egui::FontFamily::Proportional);
    add("mono", find("monospace"), egui::FontFamily::Monospace);
    let regular = fonts.families.get(&egui::FontFamily::Proportional).cloned().unwrap_or_default();
    let mut bold = regular.clone();
    if let Some(bytes) = find("sans-serif:bold") {
        fonts.font_data.insert("sans-bold".into(), Arc::new(egui::FontData::from_owned(bytes)));
        bold.insert(0, "sans-bold".into());
    }
    fonts.families.insert(egui::FontFamily::Name(BOLD.into()), bold);
    ctx.set_fonts(fonts);
}

impl ApplicationHandler<UiEvent> for Overlay {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_none()
            && let Err(e) = self.create(el)
        {
            tracing::error!("overlay disabled: {e:#}");
        }
    }

    fn user_event(&mut self, el: &ActiveEventLoop, event: UiEvent) {
        match event {
            UiEvent::State(s) => {
                if s.answer != self.state.answer {
                    self.blocks = crate::md::parse(&s.answer);
                }
                self.state = *s;
                self.state_at = Instant::now();
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            UiEvent::ShotHide => {
                self.shot_hides += 1;
                self.apply_visibility();
            }
            UiEvent::ShotShow => {
                self.shot_hides = self.shot_hides.saturating_sub(1);
                self.apply_visibility();
            }
            UiEvent::Toggle => {
                self.user_hidden = !self.user_hidden;
                self.apply_visibility();
            }
            UiEvent::Focus => self.set_focus(!self.focus),
            UiEvent::Zoom(step) => self.act(Action::Zoom(step)),
            UiEvent::Opacity(step) => self.act(Action::Opacity(step)),
            UiEvent::Quit => el.exit(),
        }
    }

    fn window_event(&mut self, _el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if let (Some(window), Some(st)) = (self.window.as_ref(), self.egui_state.as_mut())
            && st.on_window_event(window, &event).repaint
        {
            window.request_redraw();
        }
        match event {
            WindowEvent::RedrawRequested => {
                if let Err(e) = self.render() {
                    tracing::warn!("overlay render: {e:#}");
                }
            }
            WindowEvent::Resized(size) => {
                if let (Some(gpu), true) = (self.gpu.as_mut(), size.width > 0 && size.height > 0) {
                    gpu.config.width = size.width;
                    gpu.config.height = size.height;
                    gpu.surface.configure(&gpu.device, &gpu.config);
                }
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            _ => {}
        }
    }

    /// Wakes once a second while the recording clock runs, and when egui asked for a frame
    /// (hover fades, the spinner).
    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        let now = Instant::now();
        let tick = self.state.recording.then(|| {
            let into = self.recorded().subsec_millis();
            now + Duration::from_millis(u64::from(1000 - into))
        });
        let wake = match (tick, self.repaint_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        match wake {
            Some(at) if at <= now => {
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
                self.repaint_at = None;
                el.set_control_flow(ControlFlow::Wait);
            }
            Some(at) => el.set_control_flow(ControlFlow::WaitUntil(at)),
            None => el.set_control_flow(ControlFlow::Wait),
        }
    }

    fn new_events(&mut self, _el: &ActiveEventLoop, cause: winit::event::StartCause) {
        if matches!(cause, winit::event::StartCause::ResumeTimeReached { .. })
            && let Some(w) = &self.window
        {
            w.request_redraw();
        }
    }
}

fn x11_window_id(window: &Window) -> anyhow::Result<u32> {
    match window.window_handle()?.as_raw() {
        RawWindowHandle::Xlib(h) => u32::try_from(h.window).context("xid out of range"),
        RawWindowHandle::Xcb(h) => Ok(h.window.get()),
        other => anyhow::bail!("overlay needs an X11 window, got {other:?}"),
    }
}

fn pollster<F: std::future::Future>(f: F) -> F::Output {
    let rt = tokio::runtime::Builder::new_current_thread().build().expect("tiny runtime");
    rt.block_on(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: (i32, i32, i32, i32) = (0, 0, 1920, 1080);

    #[test]
    fn a_position_on_screen_is_kept() {
        assert_eq!(on_screen((100, 200), (800, 300), SCREEN), (100, 200));
        assert_eq!(on_screen((0, 0), (800, 300), SCREEN), (0, 0));
    }

    #[test]
    fn a_lost_position_is_pulled_back_with_a_corner_visible() {
        assert_eq!(on_screen((5000, 5000), (800, 300), SCREEN), (1920 - 48, 1080 - 48));
        assert_eq!(on_screen((-5000, -10), (800, 300), SCREEN), (-800 + 48, 0));
    }

    #[test]
    fn home_is_top_centre_below_the_margin_for_any_size() {
        let geo =
            Geometry { monitor: (0, 0, 1920, 1080), margin: 48, base: (960, 380), screen: SCREEN };
        assert_eq!(geo.home((960, 380)), (480, 48));
        assert_eq!(geo.home((1440, 570)), (240, 48), "zoom 1.5 grows downwards");
        assert_eq!(geo.home((960, 1050)), (480, 30), "pushed up to stay on the monitor");
        assert_eq!(geo.home((1920, 2000)), (0, 0), "never above the monitor");
        let right = Geometry { monitor: (1920, 0, 1920, 1080), ..geo };
        assert_eq!(right.home((960, 380)), (2400, 48));
    }

    #[test]
    fn zoom_keeps_the_top_centre() {
        assert_eq!(regrow((480, 48), (960, 380), (1440, 570), SCREEN), (240, 48));
        assert_eq!(regrow((240, 48), (1440, 570), (960, 380), SCREEN), (480, 48));
        assert_eq!(regrow((100, 200), (960, 380), (960, 380), SCREEN), (100, 200));
    }

    #[test]
    fn zoom_near_the_bottom_lifts_the_panel_to_stay_on_screen() {
        assert_eq!(regrow((480, 700), (960, 380), (1440, 570), SCREEN), (240, 1080 - 570));
        assert_eq!(regrow((480, 510), (960, 380), (1440, 570), SCREEN), (240, 510), "just fits");
        assert_eq!(regrow((0, 700), (960, 380), (960, 2000), SCREEN), (0, 0), "never above");
    }

    #[test]
    fn a_second_monitor_on_the_left_counts() {
        let both = (-2560, 0, 1920, 1440);
        assert_eq!(on_screen((-2000, 100), (800, 300), both), (-2000, 100));
    }
}
