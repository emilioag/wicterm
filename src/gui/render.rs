//! wgpu renderer: one instanced pipeline drawing rects and glyphs.

use super::glyphs::{ATLAS_SIZE, Glyphs, STYLE_BOLD, STYLE_ITALIC};
use bytemuck::{Pod, Zeroable};
use std::sync::Arc;
use winit::window::Window;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Inst {
    pos: [f32; 2],
    size: [f32; 2],
    uv: [f32; 4],
    color: [f32; 4],
    kind: u32,
    shape: [f32; 2],
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    screen: [f32; 2],
    atlas: [f32; 2],
}

pub type Rgba = [f32; 4];

pub struct Renderer {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    uniform_buf: wgpu::Buffer,
    atlas: wgpu::Texture,
    inst_buf: wgpu::Buffer,
    inst_cap: usize,
    /// Background layer (rects) is drawn before text layer so glyphs overlap correctly.
    bg: Vec<Inst>,
    fg: Vec<Inst>,
    overlay: Vec<Inst>,
    pub layer: Layer,
    pub glyphs: Glyphs,
    /// Family of interface text (`ui_text`); None: the cell grid's font.
    pub ui_family: Option<String>,
    /// While set, nothing is drawn outside this box (x0, y0, x1, y1): a
    /// scrolled area's view (see scroll.rs).
    clip: Option<[f32; 4]>,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    Base,
    Overlay,
}

impl Renderer {
    pub fn new(window: Arc<Window>, glyphs: Glyphs) -> anyhow::Result<Self> {
        let size = window.inner_size();
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::PRIMARY,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let surface = instance.create_surface(window)?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))?;
        log::info!("GPU: {:?}", adapter.get_info().name);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("wicterm"),
            ..Default::default()
        }))?;

        let caps = surface.get_capabilities(&adapter);
        // Non-sRGB target: theme hex colours are used as-is, like other terminals.
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| !f.is_srgb())
            .unwrap_or(caps.formats[0]);
        let alpha_mode = caps.alpha_modes[0];
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode,
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&device, &config);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("wicterm shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });

        let atlas = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("atlas"),
            size: wgpu::Extent3d { width: ATLAS_SIZE, height: ATLAS_SIZE, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let atlas_view = atlas.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("uniforms"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("bg"),
            layout: &bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniform_buf.as_entire_binding() },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&atlas_view),
                },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&sampler) },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("layout"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let attrs = wgpu::vertex_attr_array![
            0 => Float32x2, 1 => Float32x2, 2 => Float32x4, 3 => Float32x4, 4 => Uint32, 5 => Float32x2
        ];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Inst>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &attrs,
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let inst_cap = 16 * 1024;
        let inst_buf = make_inst_buf(&device, inst_cap);

        Ok(Self {
            surface,
            device,
            queue,
            config,
            pipeline,
            bind_group,
            uniform_buf,
            atlas,
            inst_buf,
            inst_cap,
            bg: Vec::new(),
            fg: Vec::new(),
            overlay: Vec::new(),
            ui_family: None,
            clip: None,
            layer: Layer::Base,
            glyphs,
            width: size.width.max(1),
            height: size.height.max(1),
        })
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        self.width = w.max(1);
        self.height = h.max(1);
        self.config.width = self.width;
        self.config.height = self.height;
        self.surface.configure(&self.device, &self.config);
    }

    /// Clip to `b` (x0, y0, x1, y1) within the clip there is; returns that
    /// one, for `set_clip` to put back.
    pub fn clip_to(&mut self, b: [f32; 4]) -> Option<[f32; 4]> {
        let prev = self.clip;
        self.clip = Some(match prev {
            Some(p) => [b[0].max(p[0]), b[1].max(p[1]), b[2].min(p[2]), b[3].min(p[3])],
            None => b,
        });
        prev
    }

    pub fn set_clip(&mut self, c: Option<[f32; 4]>) {
        self.clip = c;
    }

    fn push(&mut self, bg: bool, mut i: Inst) {
        // Cut to the clip box: what is outside is not drawn, what crosses
        // its edges is cut there (glyphs with their texture).
        if let Some([x0, y0, x1, y1]) = self.clip {
            let (x, y, w, h) = (i.pos[0], i.pos[1], i.size[0], i.size[1]);
            if x + w <= x0 || x >= x1 || y + h <= y0 || y >= y1 || w <= 0.0 || h <= 0.0 {
                return;
            }
            let (kx, ky) = (i.uv[2] / w, i.uv[3] / h);
            let textured = i.kind != 0;
            if y < y0 {
                let cut = y0 - y;
                if textured {
                    i.uv[1] += cut * ky;
                    i.uv[3] -= cut * ky;
                }
                i.pos[1] = y0;
                i.size[1] -= cut;
            }
            if i.pos[1] + i.size[1] > y1 {
                let cut = i.pos[1] + i.size[1] - y1;
                if textured {
                    i.uv[3] -= cut * ky;
                }
                i.size[1] -= cut;
            }
            if x < x0 {
                let cut = x0 - x;
                if textured {
                    i.uv[0] += cut * kx;
                    i.uv[2] -= cut * kx;
                }
                i.pos[0] = x0;
                i.size[0] -= cut;
            }
            if i.pos[0] + i.size[0] > x1 {
                let cut = i.pos[0] + i.size[0] - x1;
                if textured {
                    i.uv[2] -= cut * kx;
                }
                i.size[0] -= cut;
            }
        }
        match (self.layer, bg) {
            (Layer::Overlay, _) => self.overlay.push(i),
            (Layer::Base, true) => self.bg.push(i),
            (Layer::Base, false) => self.fg.push(i),
        }
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: Rgba) {
        if w <= 0.0 || h <= 0.0 || color[3] <= 0.0 {
            return;
        }
        self.push(true, Inst { pos: [x, y], size: [w, h], uv: [0.0; 4], color, kind: 0, shape: [0.0; 2], _pad: 0 });
    }

    /// Rounded rectangle (background layer).
    pub fn rrect(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, color: Rgba) {
        if w <= 0.0 || h <= 0.0 || color[3] <= 0.0 {
            return;
        }
        let shape = [radius.max(0.01), 0.0];
        self.push(true, Inst { pos: [x, y], size: [w, h], uv: [0.0; 4], color, kind: 0, shape, _pad: 0 });
    }

    /// Rectangle with only its top corners rounded (background layer).
    pub fn rrect_top(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, color: Rgba) {
        let rad = radius.min(h).min(w / 2.0).max(0.0);
        self.rrect(x, y, w, h, rad, color);
        self.rect(x, y + rad, w, h - rad, color);
    }

    /// Soft drop shadow for a rounded rect at (x, y, w, h).
    pub fn shadow(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, soft: f32, color: Rgba) {
        let inst = Inst {
            pos: [x - soft, y - soft],
            size: [w + 2.0 * soft, h + 2.0 * soft],
            uv: [0.0; 4],
            color,
            kind: 0,
            shape: [radius.max(0.01), soft],
            _pad: 0,
        };
        self.push(true, inst);
    }

    /// Rect drawn above text (cursor, underline).
    pub fn rect_top(&mut self, x: f32, y: f32, w: f32, h: f32, color: Rgba) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        self.push(false, Inst { pos: [x, y], size: [w, h], uv: [0.0; 4], color, kind: 0, shape: [0.0; 2], _pad: 0 });
    }

    /// Draw one character (or grapheme cluster) whose cell's top-left is at (x, y).
    /// Draw text in `area`'s font from now on (`glyphs.cell_w`/`cell_h` follow).
    pub fn font(&mut self, area: crate::config::FontArea) {
        self.glyphs.select(area as usize);
    }

    /// Cell size of `area`'s font, whichever font is selected.
    pub fn cell(&self, area: crate::config::FontArea) -> (f32, f32) {
        self.glyphs.metrics(area as usize)
    }

    pub fn cell_glyph(&mut self, x: f32, y: f32, text: &str, bold: bool, italic: bool, color: Rgba) {
        let mut style = 0;
        if bold {
            style |= STYLE_BOLD;
        }
        if italic {
            style |= STYLE_ITALIC;
        }
        let mut chars = text.chars();
        let pieces = match (chars.next(), chars.next()) {
            (Some(c), None) => {
                if c == ' ' {
                    return;
                }
                self.glyphs.get_char(c, style)
            }
            (Some(_), Some(_)) => self.glyphs.get_cluster(text, style),
            _ => return,
        };
        let base = y + self.glyphs.baseline;
        for p in pieces {
            self.push(
                false,
                Inst {
                    pos: [x + p.dx, base + p.dy],
                    size: [p.w, p.h],
                    uv: [p.uv[0], p.uv[1], p.w, p.h],
                    color,
                    kind: if p.color { 2 } else { 1 },
                    shape: [0.0; 2], _pad: 0,
                },
            );
        }
    }

    /// Draw `icon` at `scale` times the font size, centred in the box of
    /// width `w` at (x, y) that is one cell high.
    pub fn icon(&mut self, x: f32, y: f32, w: f32, icon: &str, color: Rgba, scale: f32) {
        let Some(c) = icon.chars().next() else { return };
        if c == ' ' {
            return;
        }
        let pieces = self.glyphs.get_scaled(c, scale);
        if pieces.is_empty() {
            return;
        }
        let x0 = pieces.iter().map(|p| p.dx).fold(f32::MAX, f32::min);
        let x1 = pieces.iter().map(|p| p.dx + p.w).fold(f32::MIN, f32::max);
        let y0 = pieces.iter().map(|p| p.dy).fold(f32::MAX, f32::min);
        let y1 = pieces.iter().map(|p| p.dy + p.h).fold(f32::MIN, f32::max);
        let ox = (x + (w - (x1 - x0)) / 2.0 - x0).round();
        let oy = (y + (self.glyphs.cell_h - (y1 - y0)) / 2.0 - y0).round();
        for p in pieces {
            self.push(
                false,
                Inst {
                    pos: [ox + p.dx, oy + p.dy],
                    size: [p.w, p.h],
                    uv: [p.uv[0], p.uv[1], p.w, p.h],
                    color,
                    kind: if p.color { 2 } else { 1 },
                    shape: [0.0; 2], _pad: 0,
                },
            );
        }
    }

    /// Draw an atlas piece (glyph or picture) with its top-left at (x, y),
    /// stretched to `w`×`h`, cut to `clip` (x0, y0, x1, y1). Text layer.
    pub fn piece(&mut self, x: f32, y: f32, w: f32, h: f32, p: &super::glyphs::Piece, color: Rgba, clip: [f32; 4]) {
        let (x0, y0) = (x.max(clip[0]), y.max(clip[1]));
        let (x1, y1) = ((x + w).min(clip[2]), (y + h).min(clip[3]));
        if x1 <= x0 || y1 <= y0 || w <= 0.0 || h <= 0.0 {
            return;
        }
        let (sx, sy) = (p.w / w, p.h / h);
        let uv = [p.uv[0] + (x0 - x) * sx, p.uv[1] + (y0 - y) * sy, (x1 - x0) * sx, (y1 - y0) * sy];
        let kind = if p.color { 2 } else { 1 };
        self.push(false, Inst { pos: [x0, y0], size: [x1 - x0, y1 - y0], uv, color, kind, shape: [0.0; 2], _pad: 0 });
    }

    /// Draw a string on the cell grid starting at (x, y); stops after `max_cells`.
    /// Returns the number of cells used.
    pub fn text(&mut self, x: f32, y: f32, s: &str, color: Rgba, bold: bool, max_cells: usize) -> usize {
        let cw = self.glyphs.cell_w;
        let mut n = 0;
        let mut buf = [0u8; 4];
        for c in s.chars() {
            if n >= max_cells {
                break;
            }
            let w = char_width(c);
            if w == 0 {
                continue;
            }
            if n + w > max_cells {
                break;
            }
            self.cell_glyph(x + n as f32 * cw, y, c.encode_utf8(&mut buf), bold, false, color);
            n += w;
        }
        n
    }

    /// Interface text in a proportional font (`on`) or on the cell grid.
    pub fn set_ui_font(&mut self, on: bool) {
        if !on {
            self.ui_family = None;
        } else if self.ui_family.is_none() {
            self.ui_family = Some(self.glyphs.pick_family(&["SF Pro Text", "SF Pro", "System Font", ".SF NS", "Helvetica Neue", "Helvetica"]));
        }
    }

    fn ui_px(&self) -> f32 {
        (self.glyphs.size_px() * 0.94).round()
    }

    /// A label that keeps today's look on the cell grid (`text`, cut at
    /// `cells`) and is proportional, cut with "…" to as wide, when
    /// `ui_family` is set. Returns the width drawn, in px.
    pub fn label(&mut self, x: f32, y: f32, s: &str, color: Rgba, bold: bool, cells: usize) -> f32 {
        if self.ui_family.is_none() {
            return self.text(x, y, s, color, bold, cells) as f32 * self.glyphs.cell_w;
        }
        let w = cells as f32 * self.glyphs.cell_w;
        self.ui_text(x, y, s, color, bold, w)
    }

    /// Width in px of interface text (see `ui_text`).
    pub fn ui_width(&mut self, s: &str, bold: bool) -> f32 {
        match self.ui_family.clone() {
            Some(f) => {
                let px = self.ui_px();
                self.glyphs.shape_run(&f, px, if bold { 600 } else { 400 }, false, s).width.ceil()
            }
            None => s.chars().map(char_width).sum::<usize>() as f32 * self.glyphs.cell_w,
        }
    }

    /// Interface text (labels, buttons, lists) at (x, y), the top of a cell
    /// line, cut with "…" to `max_w` px. Proportional when `ui_family` is
    /// set, else on the cell grid. Returns the width drawn, in px.
    pub fn ui_text(&mut self, x: f32, y: f32, s: &str, color: Rgba, bold: bool, max_w: f32) -> f32 {
        let Some(family) = self.ui_family.clone() else {
            let cells = (max_w / self.glyphs.cell_w).max(0.0) as usize;
            let n = if s.chars().map(char_width).sum::<usize>() > cells {
                let mut out = String::new();
                let mut w = 0;
                for c in s.chars() {
                    let cw = char_width(c);
                    if w + cw + 1 > cells {
                        break;
                    }
                    out.push(c);
                    w += cw;
                }
                if cells > 0 {
                    out.push('…');
                }
                self.text(x, y, &out, color, bold, cells)
            } else {
                self.text(x, y, s, color, bold, cells)
            };
            return n as f32 * self.glyphs.cell_w;
        };
        if max_w <= 0.0 || s.is_empty() {
            return 0.0;
        }
        let px = self.ui_px();
        let weight = if bold { 600 } else { 400 };
        let mut run = self.glyphs.shape_run(&family, px, weight, false, s);
        // One symbol is never cut.
        if run.width > max_w && s.chars().count() > 1 {
            // The longest start that fits with "…".
            let chars: Vec<char> = s.chars().collect();
            let (mut lo, mut hi) = (0usize, chars.len());
            while lo < hi {
                let mid = (lo + hi).div_ceil(2);
                let t: String = chars[..mid].iter().collect::<String>().trim_end().to_string() + "…";
                if self.glyphs.shape_run(&family, px, weight, false, &t).width <= max_w {
                    lo = mid;
                } else {
                    hi = mid - 1;
                }
            }
            if lo == 0 {
                return 0.0;
            }
            let t: String = chars[..lo].iter().collect::<String>().trim_end().to_string() + "…";
            run = self.glyphs.shape_run(&family, px, weight, false, &t);
        }
        let (bx, base) = (x.round(), y + self.glyphs.baseline);
        for &(key, gx, gy) in &run.glyphs {
            if let Some(p) = self.glyphs.run_glyph(key) {
                let kind = if p.color { 2 } else { 1 };
                self.push(false, Inst { pos: [bx + gx as f32 + p.dx, base + gy as f32 + p.dy], size: [p.w, p.h], uv: [p.uv[0], p.uv[1], p.w, p.h], color, kind, shape: [0.0; 2], _pad: 0 });
            }
        }
        run.width.ceil()
    }

    pub fn render(&mut self, clear: Rgba) {
        // Upload freshly rasterised glyphs.
        for up in self.glyphs.uploads.drain(..) {
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.atlas,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: up.x, y: up.y, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                &up.rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(up.w * 4),
                    rows_per_image: Some(up.h),
                },
                wgpu::Extent3d { width: up.w, height: up.h, depth_or_array_layers: 1 },
            );
        }
        let mut all = std::mem::take(&mut self.bg);
        all.append(&mut self.fg);
        all.append(&mut self.overlay);
        if all.len() > self.inst_cap {
            self.inst_cap = all.len().next_power_of_two();
            self.inst_buf = make_inst_buf(&self.device, self.inst_cap);
        }
        self.queue.write_buffer(&self.inst_buf, 0, bytemuck::cast_slice(&all));
        let u = Uniforms {
            screen: [self.width as f32, self.height as f32],
            atlas: [ATLAS_SIZE as f32, ATLAS_SIZE as f32],
        };
        self.queue.write_buffer(&self.uniform_buf, 0, bytemuck::bytes_of(&u));

        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                return;
            }
            _ => return,
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("main"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: clear[0] as f64,
                            g: clear[1] as f64,
                            b: clear[2] as f64,
                            a: clear[3] as f64,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.set_vertex_buffer(0, self.inst_buf.slice(..));
            pass.draw(0..6, 0..all.len() as u32);
        }
        self.queue.submit([enc.finish()]);
        self.queue.present(frame);
        // Keep the allocation for next frame.
        all.clear();
        self.bg = all;
    }
}

fn make_inst_buf(device: &wgpu::Device, cap: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("instances"),
        size: (cap * std::mem::size_of::<Inst>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// Rough East-Asian-width check used for UI text (sidebar).
pub fn char_width(c: char) -> usize {
    let u = c as u32;
    if u < 0x300 {
        return 1;
    }
    if (0x300..0x370).contains(&u) || (0x200b..=0x200f).contains(&u) || (0xfe00..=0xfe0f).contains(&u) {
        return 0;
    }
    let wide = (0x1100..=0x115f).contains(&u)
        || (0x2e80..=0xa4cf).contains(&u)
        || (0xac00..=0xd7a3).contains(&u)
        || (0xf900..=0xfaff).contains(&u)
        || (0xfe30..=0xfe4f).contains(&u)
        || (0xff00..=0xff60).contains(&u)
        || (0xffe0..=0xffe6).contains(&u)
        || (0x1f300..=0x1faff).contains(&u)
        || (0x20000..=0x3fffd).contains(&u);
    if wide { 2 } else { 1 }
}
