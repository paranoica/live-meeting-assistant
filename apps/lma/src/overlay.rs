//! The on-screen overlay: an override-redirect XWayland window that stays above everything,
//! never takes focus and lets every click through.
//!
//! GNOME's compositor has no layer-shell, so a native Wayland window cannot stay on top; an X11
//! override-redirect window can. Input passes through because the window's XShape input
//! region is empty.

use std::sync::Arc;

use anyhow::Context;
use egui_wgpu::{Renderer, RendererOptions, ScreenDescriptor};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::platform::x11::{WindowAttributesExtX11, WindowType};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowId, WindowLevel};

use crate::config::OverlayConfig;
use crate::hub::ViewState;

#[derive(Debug, Clone)]
pub enum UiEvent {
    State(Box<ViewState>),
    SetVisible(bool),
    Toggle,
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
    see_through: bool,
}

pub struct Overlay {
    cfg: OverlayConfig,
    state: ViewState,
    window: Option<Arc<Window>>,
    gpu: Option<Gpu>,
    egui_ctx: egui::Context,
    egui_state: Option<egui_winit::State>,
    visible: bool,
    user_hidden: bool,
}

impl Overlay {
    pub fn new(cfg: OverlayConfig) -> Self {
        Self {
            cfg,
            state: ViewState::default(),
            window: None,
            gpu: None,
            egui_ctx: egui::Context::default(),
            egui_state: None,
            visible: true,
            user_hidden: false,
        }
    }

    fn create(&mut self, el: &ActiveEventLoop) -> anyhow::Result<()> {
        let monitor = el
            .primary_monitor()
            .or_else(|| el.available_monitors().next())
            .context("no monitor")?;
        let scale = monitor.scale_factor();
        let mpos = monitor.position();
        let msize = monitor.size();
        let width = (f64::from(msize.width) * f64::from(self.cfg.width)).round() as u32;
        let height = ((f64::from(self.cfg.height) * scale).round() as u32).min(msize.height);
        let x = mpos.x + ((msize.width - width) / 2) as i32;
        let margin = (f64::from(self.cfg.bottom_margin) * scale).round() as i32;
        let y = (mpos.y + msize.height as i32 - height as i32 - margin).max(mpos.y);
        let attrs = Window::default_attributes()
            .with_title("LMA")
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_window_level(WindowLevel::AlwaysOnTop)
            .with_inner_size(winit::dpi::PhysicalSize::new(width, height))
            .with_position(winit::dpi::PhysicalPosition::new(x, y))
            .with_override_redirect(true)
            .with_x11_window_type(vec![WindowType::Notification]);
        let window = Arc::new(el.create_window(attrs).context("create overlay window")?);
        let xid = x11_window_id(&window)?;
        crate::x11::make_click_through(xid, self.cfg.hide_from_screencast)?;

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
        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .context("surface unsupported")?;
        let modes = surface.get_capabilities(&adapter).alpha_modes;
        let see_through = modes.contains(&wgpu::CompositeAlphaMode::PreMultiplied);
        if see_through {
            config.alpha_mode = wgpu::CompositeAlphaMode::PreMultiplied;
        } else {
            tracing::info!(?modes, "no premultiplied alpha on this surface; overlay is opaque");
        }
        surface.configure(&device, &config);
        let renderer = Renderer::new(&device, config.format, RendererOptions::default());
        self.egui_state = Some(egui_winit::State::new(
            self.egui_ctx.clone(),
            self.egui_ctx.viewport_id(),
            &window,
            Some(window.scale_factor() as f32),
            None,
            Some(device.limits().max_texture_dimension_2d as usize),
        ));
        self.gpu = Some(Gpu { device, queue, surface, config, renderer, see_through });
        window.request_redraw();
        self.window = Some(window);
        Ok(())
    }

    fn apply_visibility(&self) {
        if let Some(w) = &self.window {
            w.set_visible(self.visible && !self.user_hidden);
            w.request_redraw();
        }
    }

    fn render(&mut self) -> anyhow::Result<()> {
        let (Some(window), Some(gpu), Some(egui_state)) =
            (self.window.as_ref(), self.gpu.as_mut(), self.egui_state.as_mut())
        else {
            return Ok(());
        };
        let raw = egui_state.take_egui_input(window);
        let alpha = if gpu.see_through { self.cfg.opacity } else { 1.0 };
        let state = &self.state;
        let cfg = &self.cfg;
        let output = self.egui_ctx.run_ui(raw, |ui| draw(ui, state, cfg, alpha));
        egui_state.handle_platform_output(window, output.platform_output);
        let jobs = self.egui_ctx.tessellate(output.shapes, output.pixels_per_point);
        let screen = ScreenDescriptor {
            size_in_pixels: [gpu.config.width, gpu.config.height],
            pixels_per_point: output.pixels_per_point,
        };
        for (id, delta) in &output.textures_delta.set {
            gpu.renderer.update_texture(&gpu.device, &gpu.queue, *id, delta);
        }
        let frame = match gpu.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t)
            | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                gpu.surface.configure(&gpu.device, &gpu.config);
                window.request_redraw();
                return Ok(());
            }
            _ => {
                window.request_redraw();
                return Ok(());
            }
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("lma") });
        let cmds =
            gpu.renderer.update_buffers(&gpu.device, &gpu.queue, &mut encoder, &jobs, &screen);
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
            gpu.renderer.render(&mut pass, &jobs, &screen);
        }
        gpu.queue.submit(cmds.into_iter().chain(std::iter::once(encoder.finish())));
        frame.present();
        for id in &output.textures_delta.free {
            gpu.renderer.free_texture(id);
        }
        Ok(())
    }
}

fn draw(ui: &mut egui::Ui, state: &ViewState, cfg: &OverlayConfig, alpha: f32) {
    let bg = egui::Color32::from_rgba_premultiplied(0, 0, 0, (alpha * 255.0) as u8);
    let dim = egui::Color32::from_rgb(150, 158, 170);
    let fg = egui::Color32::from_rgb(238, 241, 245);
    let accent = egui::Color32::from_rgb(124, 196, 255);
    egui::Frame::new()
        .fill(bg)
        .corner_radius(12.0)
        .inner_margin(egui::Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            let header = match (&state.provider, state.answering) {
                (Some(p), true) => format!("● {p}"),
                (Some(p), false) => p.clone(),
                (None, _) => state.status.clone(),
            };
            ui.label(egui::RichText::new(header).size(cfg.font_size * 0.7).color(accent));
            let start = state.subtitles.len().saturating_sub(cfg.subtitle_lines);
            for line in state.subtitles.iter().skip(start) {
                ui.label(egui::RichText::new(line).size(cfg.font_size * 0.85).color(dim));
            }
            ui.separator();
            egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false; 2]).show(
                ui,
                |ui| {
                    if let Some(err) = &state.error {
                        ui.label(
                            egui::RichText::new(err)
                                .size(cfg.font_size)
                                .color(egui::Color32::from_rgb(255, 138, 128)),
                        );
                    }
                    ui.label(egui::RichText::new(&state.answer).size(cfg.font_size).color(fg));
                },
            );
        });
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
                self.state = *s;
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            UiEvent::SetVisible(v) => {
                self.visible = v;
                self.apply_visibility();
            }
            UiEvent::Toggle => {
                self.user_hidden = !self.user_hidden;
                self.apply_visibility();
            }
            UiEvent::Quit => el.exit(),
        }
    }

    fn window_event(&mut self, _el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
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
            }
            _ => {}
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
