use std::ffi::CString;
use std::io;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::mpsc as std_mpsc;
use std::time::Duration;

use ata_core::{AppState, OverlayConfig, VoiceState};
use thiserror::Error;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_region, wl_registry, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};

const BASE_PILL_W: u32 = 122;
const BASE_PILL_H: u32 = 42;
const BASE_MARGIN: i32 = 28;

#[derive(Debug, Error)]
pub enum OverlayError {
    #[error("wayland display unavailable: {0}")]
    DisplayUnavailable(String),
    #[error("compositor does not expose zwlr_layer_shell_v1 (e.g. GNOME Mutter)")]
    LayerShellUnsupported,
    #[error("wayland protocol error: {0}")]
    Protocol(String),
    #[error("io error: {0}")]
    Io(#[from] io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverlayVisual {
    pub label: &'static str,
    pub rgb: (u8, u8, u8),
    pub visible: bool,
}

pub fn visual_for_status(state: VoiceState, idle_visible: bool) -> OverlayVisual {
    match state {
        VoiceState::Connecting => OverlayVisual {
            label: "CON",
            rgb: (245, 190, 70),
            visible: true,
        },
        VoiceState::Recording => OverlayVisual {
            label: "REC",
            rgb: (255, 65, 65),
            visible: true,
        },
        VoiceState::StoppingDelayed => OverlayVisual {
            label: "STP",
            rgb: (255, 140, 60),
            visible: true,
        },
        VoiceState::Stopping => OverlayVisual {
            label: "WAI",
            rgb: (255, 160, 70),
            visible: true,
        },
        VoiceState::Error => OverlayVisual {
            label: "ERR",
            rgb: (255, 65, 65),
            visible: true,
        },
        VoiceState::Idle => OverlayVisual {
            label: "IDL",
            rgb: (145, 145, 145),
            visible: idle_visible,
        },
    }
}

const MIN_OVERLAY_SCALE: f64 = 0.5;
const MAX_OVERLAY_SCALE: f64 = 4.0;

fn clamp_overlay_scale(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.0 {
        scale.clamp(MIN_OVERLAY_SCALE, MAX_OVERLAY_SCALE)
    } else {
        1.0
    }
}

fn scaled_u32(v: u32, scale: f64) -> u32 {
    let s = clamp_overlay_scale(scale);
    ((f64::from(v) * s + 0.5) as u32).max(1)
}

fn scaled_i32(v: i32, scale: f64) -> i32 {
    let s = clamp_overlay_scale(scale);
    ((f64::from(v) * s + 0.5) as i32).max(1)
}

#[derive(Clone, Copy)]
struct Rgba {
    r: u8,
    g: u8,
    b: u8,
    a: u8,
}

fn glyph_bits(ch: char) -> Option<[u8; 7]> {
    match ch {
        'A' => Some([0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001]),
        'C' => Some([0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110]),
        'D' => Some([0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110]),
        'E' => Some([0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111]),
        'I' => Some([0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b11111]),
        'L' => Some([0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111]),
        'N' => Some([0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001]),
        'O' => Some([0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110]),
        'P' => Some([0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000]),
        'R' => Some([0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001]),
        'S' => Some([0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110]),
        'T' => Some([0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100]),
        'W' => Some([0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b10101, 0b01010]),
        _ => None,
    }
}

fn bitmap_text_width(label: &str, text_scale: i32) -> i32 {
    let chars: Vec<char> = label.to_ascii_uppercase().chars().collect();
    if chars.is_empty() {
        return 0;
    }
    let mut w = 0i32;
    for (i, ch) in chars.iter().enumerate() {
        if glyph_bits(*ch).is_some() {
            w += 5 * text_scale;
        } else {
            w += 4 * text_scale;
        }
        if i + 1 < chars.len() {
            w += text_scale;
        }
    }
    w
}

fn set_pixel(buf: &mut [u8], w: i32, h: i32, x: i32, y: i32, c: Rgba) {
    if x < 0 || y < 0 || x >= w || y >= h {
        return;
    }
    let idx = ((y * w + x) * 4) as usize;
    if idx + 3 >= buf.len() {
        return;
    }
    let a = u16::from(c.a);
    // WL_SHM_FORMAT_ARGB8888 on little-endian: [B, G, R, A] premultiplied.
    buf[idx] = ((u16::from(c.b) * a) / 255) as u8;
    buf[idx + 1] = ((u16::from(c.g) * a) / 255) as u8;
    buf[idx + 2] = ((u16::from(c.r) * a) / 255) as u8;
    buf[idx + 3] = c.a;
}

fn blend_pixel(buf: &mut [u8], w: i32, h: i32, x: i32, y: i32, c: Rgba, coverage: u8) {
    if x < 0 || y < 0 || x >= w || y >= h || coverage == 0 {
        return;
    }
    let idx = ((y * w + x) * 4) as usize;
    if idx + 3 >= buf.len() {
        return;
    }
    let a = u16::from(coverage);
    let inv = u16::from(255 - coverage);
    buf[idx] = ((u16::from(c.b) * a + u16::from(buf[idx]) * inv) / 255) as u8;
    buf[idx + 1] = ((u16::from(c.g) * a + u16::from(buf[idx + 1]) * inv) / 255) as u8;
    buf[idx + 2] = ((u16::from(c.r) * a + u16::from(buf[idx + 2]) * inv) / 255) as u8;
    buf[idx + 3] = 255;
}

fn inside_rounded_rect_sample(x: i32, y: i32, w: i32, h: i32, r: i32) -> bool {
    if x >= r && x < w - r {
        return true;
    }
    let cx = if x >= w - r { w - r - 1 } else { r };
    let cy = if y >= h / 2 { h - r - 1 } else { r };
    let dx = i64::from(x - cx);
    let dy = i64::from(y - cy);
    let rr = i64::from(r);
    dx * dx + dy * dy <= rr * rr
}

fn rounded_rect_coverage(x: i32, y: i32, w: i32, h: i32, r: i32) -> u8 {
    const SAMPLES: i32 = 8;
    let mut inside = 0u32;
    for sy in 0..SAMPLES {
        for sx in 0..SAMPLES {
            if inside_rounded_rect_sample(
                x * SAMPLES + sx,
                y * SAMPLES + sy,
                w * SAMPLES,
                h * SAMPLES,
                r * SAMPLES,
            ) {
                inside += 1;
            }
        }
    }
    ((inside * 255) / (SAMPLES * SAMPLES) as u32) as u8
}

fn fill_circle_aa(buf: &mut [u8], w: i32, h: i32, cx: i32, cy: i32, r: i32, c: Rgba) {
    let rr = i64::from(r) * i64::from(r) * 16;
    for y in (cy - r)..=(cy + r) {
        for x in (cx - r)..=(cx + r) {
            let mut inside = 0u32;
            for sy in 0..4 {
                for sx in 0..4 {
                    let dx = i64::from((x - cx) * 4 + sx - 1);
                    let dy = i64::from((y - cy) * 4 + sy - 1);
                    if dx * dx + dy * dy <= rr {
                        inside += 1;
                    }
                }
            }
            if inside > 0 {
                blend_pixel(buf, w, h, x, y, c, ((inside * 255) / 16) as u8);
            }
        }
    }
}

pub fn render_capsule_argb8888(
    buf: &mut [u8],
    w: u32,
    h: u32,
    label: &str,
    dot_rgb: (u8, u8, u8),
    scale: f64,
) {
    buf.fill(0);
    let wi = w as i32;
    let hi = h as i32;
    let bg = Rgba {
        r: 20,
        g: 20,
        b: 20,
        a: 215,
    };
    let fg = Rgba {
        r: 245,
        g: 245,
        b: 245,
        a: 255,
    };
    let dot = Rgba {
        r: dot_rgb.0,
        g: dot_rgb.1,
        b: dot_rgb.2,
        a: 255,
    };

    let radius = hi / 2;
    for y in 0..hi {
        for x in 0..wi {
            let cov = rounded_rect_coverage(x, y, wi, hi, radius);
            if cov > 0 {
                let mut px = bg;
                px.a = ((u16::from(px.a) * u16::from(cov)) / 255) as u8;
                set_pixel(buf, wi, hi, x, y, px);
            }
        }
    }

    let dot_size = scaled_i32(14, scale);
    let gap = scaled_i32(14, scale);
    let text_scale = scaled_i32(3, scale);
    let text_w = bitmap_text_width(label, text_scale);
    let content_w = dot_size + gap + text_w;
    let dot_x = ((wi - content_w) / 2).max(0);
    let dot_y = (hi - dot_size) / 2;
    fill_circle_aa(
        buf,
        wi,
        hi,
        dot_x + dot_size / 2,
        dot_y + dot_size / 2,
        dot_size / 2,
        dot,
    );

    let text_h = 7 * text_scale;
    let mut text_x = dot_x + dot_size + gap;
    let text_y = (hi - text_h) / 2;
    let max_x = wi - scaled_i32(14, scale) - text_w;
    if text_x > max_x {
        text_x = max_x.max(0);
    }

    for ch in label.to_ascii_uppercase().chars() {
        let Some(rows) = glyph_bits(ch) else {
            text_x += 4 * text_scale;
            continue;
        };
        for (row, bits) in rows.iter().enumerate() {
            for col in 0..5 {
                if (bits & (1 << (4 - col))) == 0 {
                    continue;
                }
                for yy in 0..text_scale {
                    for xx in 0..text_scale {
                        set_pixel(
                            buf,
                            wi,
                            hi,
                            text_x + col * text_scale + xx,
                            text_y + (row as i32) * text_scale + yy,
                            fg,
                        );
                    }
                }
            }
        }
        text_x += 6 * text_scale;
    }
}

// ── Pure-Rust Wayland wlr-layer-shell backend ─────────────────────────────

struct ShmBuffer {
    _fd: OwnedFd,
    ptr: NonNull<u8>,
    len: usize,
    pool: wl_shm_pool::WlShmPool,
    buffer: wl_buffer::WlBuffer,
}

// SAFETY: `ShmBuffer` exclusively owns its anonymous memfd mapping and Wayland handles,
// and is only moved once into the dedicated overlay OS thread (never accessed concurrently).
unsafe impl Send for ShmBuffer {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ShmBufferLayout {
    len: usize,
    pool_size: i32,
    width: i32,
    height: i32,
    stride: i32,
}

fn compute_shm_buffer_layout(w: u32, h: u32) -> Result<ShmBufferLayout, OverlayError> {
    if w == 0 || h == 0 {
        return Err(OverlayError::Protocol(format!(
            "invalid zero shm buffer dimensions: {w}x{h}"
        )));
    }
    let width = i32::try_from(w)
        .map_err(|_| OverlayError::Protocol(format!("shm buffer width overflow: {w}")))?;
    let height = i32::try_from(h)
        .map_err(|_| OverlayError::Protocol(format!("shm buffer height overflow: {h}")))?;
    let stride_u32 = w
        .checked_mul(4)
        .ok_or_else(|| OverlayError::Protocol(format!("shm buffer stride overflow: {w}")))?;
    let stride = i32::try_from(stride_u32)
        .map_err(|_| OverlayError::Protocol(format!("shm buffer stride overflow: {stride_u32}")))?;
    let len_u32 = stride_u32
        .checked_mul(h)
        .ok_or_else(|| OverlayError::Protocol(format!("shm buffer size overflow: {w}x{h}")))?;
    let pool_size = i32::try_from(len_u32)
        .map_err(|_| OverlayError::Protocol(format!("shm buffer pool size overflow: {len_u32}")))?;
    let len = usize::try_from(len_u32)
        .map_err(|_| OverlayError::Protocol(format!("shm buffer size overflow: {len_u32}")))?;
    Ok(ShmBufferLayout {
        len,
        pool_size,
        width,
        height,
        stride,
    })
}

impl ShmBuffer {
    fn new(
        shm: &wl_shm::WlShm,
        qh: &QueueHandle<WaylandState>,
        w: u32,
        h: u32,
    ) -> Result<Self, OverlayError> {
        let layout = compute_shm_buffer_layout(w, h)?;
        let ftruncate_len = libc::off_t::try_from(layout.len).map_err(|_| {
            OverlayError::Protocol(format!("shm buffer off_t overflow: {}", layout.len))
        })?;
        let name = CString::new("ata-overlay").unwrap();
        // SAFETY: Valid NUL-terminated name passed to Linux `memfd_create`.
        let raw_fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
        if raw_fd < 0 {
            return Err(OverlayError::Io(io::Error::last_os_error()));
        }
        // SAFETY: `raw_fd` is a newly created open file descriptor owned by this struct.
        let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
        // SAFETY: Setting memfd length before mmap.
        if unsafe { libc::ftruncate(fd.as_raw_fd(), ftruncate_len) } < 0 {
            return Err(OverlayError::Io(io::Error::last_os_error()));
        }
        // SAFETY: Mapping the freshly sized memfd read/write shared.
        let mapped = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                layout.len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if mapped == libc::MAP_FAILED {
            return Err(OverlayError::Io(io::Error::last_os_error()));
        }
        let ptr = NonNull::new(mapped.cast::<u8>())
            .ok_or_else(|| OverlayError::Protocol("mmap returned null".to_string()))?;

        let pool = shm.create_pool(fd.as_fd(), layout.pool_size, qh, ());
        let buffer = pool.create_buffer(
            0,
            layout.width,
            layout.height,
            layout.stride,
            wl_shm::Format::Argb8888,
            qh,
            (),
        );
        Ok(Self {
            _fd: fd,
            ptr,
            len: layout.len,
            pool,
            buffer,
        })
    }

    fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: `ptr` points to a valid `len`-byte read/write mmap region for the lifetime of `self`.
        unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) }
    }
}

impl Drop for ShmBuffer {
    fn drop(&mut self) {
        self.buffer.destroy();
        self.pool.destroy();
        // SAFETY: `ptr` and `len` came directly from `libc::mmap` in `ShmBuffer::new`.
        unsafe {
            let _ = libc::munmap(self.ptr.as_ptr().cast(), self.len);
        }
    }
}

#[derive(Default)]
struct WaylandState {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    layer_shell: Option<zwlr_layer_shell_v1::ZwlrLayerShellV1>,
    configured: bool,
    closed: bool,
}

impl Dispatch<wl_registry::WlRegistry, ()> for WaylandState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => {
                    state.compositor = Some(registry.bind(name, version.min(4), qh, ()));
                }
                "wl_shm" => {
                    state.shm = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "zwlr_layer_shell_v1" => {
                    state.layer_shell = Some(registry.bind(name, version.min(4), qh, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_compositor::WlCompositor, ()> for WaylandState {
    fn event(
        _: &mut Self,
        _: &wl_compositor::WlCompositor,
        _: wl_compositor::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for WaylandState {
    fn event(
        _: &mut Self,
        _: &wl_surface::WlSurface,
        _: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_region::WlRegion, ()> for WaylandState {
    fn event(
        _: &mut Self,
        _: &wl_region::WlRegion,
        _: wl_region::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_shm::WlShm, ()> for WaylandState {
    fn event(
        _: &mut Self,
        _: &wl_shm::WlShm,
        _: wl_shm::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_shm_pool::WlShmPool, ()> for WaylandState {
    fn event(
        _: &mut Self,
        _: &wl_shm_pool::WlShmPool,
        _: wl_shm_pool::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for WaylandState {
    fn event(
        _: &mut Self,
        _: &wl_buffer::WlBuffer,
        _: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwlr_layer_shell_v1::ZwlrLayerShellV1, ()> for WaylandState {
    fn event(
        _: &mut Self,
        _: &zwlr_layer_shell_v1::ZwlrLayerShellV1,
        _: zwlr_layer_shell_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        surface: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure { serial, .. } => {
                surface.ack_configure(serial);
                state.configured = true;
            }
            zwlr_layer_surface_v1::Event::Closed => {
                state.closed = true;
            }
            _ => {}
        }
    }
}

fn anchor_and_margins(position: &str, margin: i32) -> (zwlr_layer_surface_v1::Anchor, (i32, i32, i32, i32)) {
    use zwlr_layer_surface_v1::Anchor;
    match position.trim().to_ascii_lowercase().as_str() {
        "top-left" => (Anchor::Top | Anchor::Left, (margin, 0, 0, margin)),
        "top-center" => (Anchor::Top, (margin, 0, 0, 0)),
        "bottom-left" => (Anchor::Bottom | Anchor::Left, (0, 0, margin, margin)),
        "bottom-center" => (Anchor::Bottom, (0, 0, margin, 0)),
        "bottom-right" => (Anchor::Bottom | Anchor::Right, (0, margin, margin, 0)),
        _ => (Anchor::Top | Anchor::Right, (margin, margin, 0, 0)),
    }
}

struct ActiveSurface {
    surface: wl_surface::WlSurface,
    layer_surface: zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
    shm_buf: ShmBuffer,
    w: u32,
    h: u32,
    scale: f64,
    visible: bool,
}

impl ActiveSurface {
    fn build(
        state: &mut WaylandState,
        eq: &mut EventQueue<WaylandState>,
        cfg: &OverlayConfig,
    ) -> Result<Self, OverlayError> {
        let compositor = state
            .compositor
            .as_ref()
            .ok_or_else(|| OverlayError::Protocol("missing wl_compositor".to_string()))?
            .clone();
        let shm = state
            .shm
            .as_ref()
            .ok_or_else(|| OverlayError::Protocol("missing wl_shm".to_string()))?
            .clone();
        let layer_shell = state
            .layer_shell
            .as_ref()
            .ok_or(OverlayError::LayerShellUnsupported)?
            .clone();

        let scale = clamp_overlay_scale(cfg.scale);
        let w = scaled_u32(BASE_PILL_W, scale);
        let h = scaled_u32(BASE_PILL_H, scale);
        let margin = scaled_i32(BASE_MARGIN, scale);

        let qh = eq.handle();
        let surface = compositor.create_surface(&qh, ());
        let layer_surface = layer_shell.get_layer_surface(
            &surface,
            None,
            zwlr_layer_shell_v1::Layer::Overlay,
            "audio-talk-ai-overlay".to_string(),
            &qh,
            (),
        );

        let (anchor, (top, right, bottom, left)) = anchor_and_margins(&cfg.position, margin);
        layer_surface.set_size(w, h);
        layer_surface.set_anchor(anchor);
        layer_surface.set_margin(top, right, bottom, left);
        layer_surface
            .set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::None);
        layer_surface.set_exclusive_zone(0);

        // Empty input region makes the overlay completely click-through.
        let region = compositor.create_region(&qh, ());
        surface.set_input_region(Some(&region));
        region.destroy();

        state.configured = false;
        state.closed = false;
        surface.commit();
        eq.roundtrip(state)
            .map_err(|e| OverlayError::Protocol(format!("layer configure roundtrip: {e}")))?;
        if !state.configured {
            layer_surface.destroy();
            surface.destroy();
            return Err(OverlayError::Protocol(
                "layer-shell surface was not configured".to_string(),
            ));
        }

        let shm_buf = ShmBuffer::new(&shm, &qh, w, h)?;
        Ok(Self {
            surface,
            layer_surface,
            shm_buf,
            w,
            h,
            scale,
            visible: false,
        })
    }

    fn show(&mut self, visual: OverlayVisual, conn: &Connection) {
        render_capsule_argb8888(
            self.shm_buf.bytes_mut(),
            self.w,
            self.h,
            visual.label,
            visual.rgb,
            self.scale,
        );
        self.surface.attach(Some(&self.shm_buf.buffer), 0, 0);
        self.surface
            .damage_buffer(0, 0, self.w as i32, self.h as i32);
        self.surface.commit();
        let _ = conn.flush();
        self.visible = true;
    }

    fn hide(&mut self, conn: &Connection) {
        if !self.visible {
            return;
        }
        self.shm_buf.bytes_mut().fill(0);
        self.surface.attach(Some(&self.shm_buf.buffer), 0, 0);
        self.surface
            .damage_buffer(0, 0, self.w as i32, self.h as i32);
        self.surface.commit();
        let _ = conn.flush();
        self.visible = false;
    }
}

impl Drop for ActiveSurface {
    fn drop(&mut self) {
        self.layer_surface.destroy();
        self.surface.destroy();
    }
}

enum OverlayCmd {
    Show(OverlayVisual),
    Hide,
    Rebuild(OverlayConfig),
    Close,
}

pub struct WaylandOverlayHandle {
    tx: std_mpsc::Sender<OverlayCmd>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl WaylandOverlayHandle {
    fn send(&self, cmd: OverlayCmd) {
        let _ = self.tx.send(cmd);
    }
}

impl Drop for WaylandOverlayHandle {
    fn drop(&mut self) {
        let _ = self.tx.send(OverlayCmd::Close);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub fn connect_wayland_overlay(cfg: &OverlayConfig) -> Result<WaylandOverlayHandle, OverlayError> {
    connect_wayland_overlay_with_display(cfg, None)
}

pub(crate) fn connect_wayland_overlay_with_display(
    cfg: &OverlayConfig,
    display_override: Option<&str>,
) -> Result<WaylandOverlayHandle, OverlayError> {
    let conn = if let Some(display_name) = display_override {
        let sock_path = if display_name.starts_with('/') {
            PathBuf::from(display_name)
        } else {
            let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".to_string());
            PathBuf::from(runtime).join(display_name)
        };
        let stream = UnixStream::connect(&sock_path)
            .map_err(|e| OverlayError::DisplayUnavailable(format!("{}: {e}", sock_path.display())))?;
        Connection::from_socket(stream)
            .map_err(|e| OverlayError::DisplayUnavailable(e.to_string()))?
    } else {
        Connection::connect_to_env()
            .map_err(|e| OverlayError::DisplayUnavailable(e.to_string()))?
    };

    let mut eq = conn.new_event_queue::<WaylandState>();
    let qh = eq.handle();
    let display = conn.display();
    let _registry = display.get_registry(&qh, ());
    let mut state = WaylandState::default();
    eq.roundtrip(&mut state)
        .map_err(|e| OverlayError::Protocol(format!("registry roundtrip: {e}")))?;

    if state.compositor.is_none() || state.shm.is_none() {
        return Err(OverlayError::Protocol(
            "missing wl_compositor or wl_shm global".to_string(),
        ));
    }
    if state.layer_shell.is_none() {
        return Err(OverlayError::LayerShellUnsupported);
    }

    let initial_surface = ActiveSurface::build(&mut state, &mut eq, cfg)?;

    let (tx, rx) = std_mpsc::channel::<OverlayCmd>();
    let thread = std::thread::Builder::new()
        .name("ata-wayland-overlay".to_string())
        .spawn(move || {
            let mut active = Some(initial_surface);
            loop {
                if let Err(err) = poll_and_dispatch_wayland(&conn, &mut eq, &mut state) {
                    debug!("overlay wayland connection closed: {err}");
                    break;
                }
                if state.closed {
                    debug!("overlay layer surface closed by compositor");
                    break;
                }
                match rx.recv_timeout(Duration::from_millis(50)) {
                    Ok(OverlayCmd::Show(vis)) => {
                        if let Some(surf) = active.as_mut() {
                            surf.show(vis, &conn);
                        }
                    }
                    Ok(OverlayCmd::Hide) => {
                        if let Some(surf) = active.as_mut() {
                            surf.hide(&conn);
                        }
                    }
                    Ok(OverlayCmd::Rebuild(new_cfg)) => {
                        active.take();
                        match ActiveSurface::build(&mut state, &mut eq, &new_cfg) {
                            Ok(s) => active = Some(s),
                            Err(err) => {
                                warn!("overlay rebuild failed: {err}");
                                break;
                            }
                        }
                    }
                    Ok(OverlayCmd::Close) | Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(std_mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
            drop(active);
            let _ = conn.flush();
        })
        .map_err(OverlayError::Io)?;

    info!("pure-Rust Wayland wlr-layer-shell overlay started");
    Ok(WaylandOverlayHandle {
        tx,
        thread: Some(thread),
    })
}

fn poll_and_dispatch_wayland(
    conn: &Connection,
    eq: &mut EventQueue<WaylandState>,
    state: &mut WaylandState,
) -> Result<(), OverlayError> {
    eq.dispatch_pending(state)
        .map_err(|e| OverlayError::Protocol(format!("dispatch_pending: {e}")))?;

    match conn.flush() {
        Ok(()) => {}
        Err(wayland_client::backend::WaylandError::Io(e))
            if e.kind() == io::ErrorKind::WouldBlock => {}
        Err(e) => return Err(OverlayError::Protocol(format!("wayland flush: {e}"))),
    }

    if let Some(guard) = conn.prepare_read() {
        let mut pfd = libc::pollfd {
            fd: guard.connection_fd().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` references a valid open Wayland socket fd held by `guard`.
        let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::Interrupted {
                return Err(OverlayError::Io(err));
            }
        } else if rc > 0 && (pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
            match guard.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(e))
                    if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(OverlayError::Protocol(format!("wayland read: {e}"))),
            }
        }
    }

    eq.dispatch_pending(state)
        .map_err(|e| OverlayError::Protocol(format!("dispatch_pending: {e}")))?;

    match conn.flush() {
        Ok(()) => {}
        Err(wayland_client::backend::WaylandError::Io(e))
            if e.kind() == io::ErrorKind::WouldBlock => {}
        Err(e) => return Err(OverlayError::Protocol(format!("wayland flush: {e}"))),
    }

    Ok(())
}

pub fn spawn_overlay_task(
    state: Arc<AppState>,
    shutdown: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut status_rx = state.status_rx();
        let mut config_rx = state.config_rx();
        let mut overlay_cfg = config_rx.borrow_and_update().overlay.clone();

        let mut handle: Option<WaylandOverlayHandle> = None;
        let mut unavailable_logged = false;

        if overlay_cfg.enabled {
            match connect_wayland_overlay(&overlay_cfg) {
                Ok(h) => {
                    let vis = visual_for_status(status_rx.borrow().state, overlay_cfg.idle_visible);
                    if vis.visible {
                        h.send(OverlayCmd::Show(vis));
                    }
                    handle = Some(h);
                }
                Err(err) => {
                    warn!("Wayland overlay disabled: {err}");
                    unavailable_logged = true;
                }
            }
        }

        let mut last_visual: Option<OverlayVisual> = None;

        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                changed = status_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let voice_state = status_rx.borrow_and_update().state;
                    if let Some(h) = &handle {
                        let vis = visual_for_status(voice_state, overlay_cfg.idle_visible);
                        if last_visual != Some(vis) {
                            last_visual = Some(vis);
                            if vis.visible {
                                h.send(OverlayCmd::Show(vis));
                            } else {
                                h.send(OverlayCmd::Hide);
                            }
                        }
                    }
                }
                changed = config_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let new_cfg = config_rx.borrow_and_update().overlay.clone();
                    if new_cfg == overlay_cfg {
                        continue;
                    }
                    let geometry_changed = new_cfg.position != overlay_cfg.position
                        || (clamp_overlay_scale(new_cfg.scale)
                            - clamp_overlay_scale(overlay_cfg.scale))
                        .abs()
                            > f64::EPSILON;
                    overlay_cfg = new_cfg;

                    if !overlay_cfg.enabled {
                        handle.take();
                        last_visual = None;
                        continue;
                    }

                    if let Some(h) = &handle {
                        if geometry_changed {
                            h.send(OverlayCmd::Rebuild(overlay_cfg.clone()));
                            last_visual = None;
                        }
                    } else if !unavailable_logged {
                        match connect_wayland_overlay(&overlay_cfg) {
                            Ok(h) => handle = Some(h),
                            Err(err) => {
                                warn!("Wayland overlay disabled: {err}");
                                unavailable_logged = true;
                            }
                        }
                    }

                    if let Some(h) = &handle {
                        let vis = visual_for_status(status_rx.borrow().state, overlay_cfg.idle_visible);
                        last_visual = Some(vis);
                        if vis.visible {
                            h.send(OverlayCmd::Show(vis));
                        } else {
                            h.send(OverlayCmd::Hide);
                        }
                    }
                }
            }
        }

        drop(handle);
    })
}

#[cfg(test)]
mod tests {
    use ata_core::Config;
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn visual_for_status_maps_all_six_states() {
        let con = visual_for_status(VoiceState::Connecting, false);
        assert_eq!(con.label, "CON");
        assert!(con.visible);

        let rec = visual_for_status(VoiceState::Recording, false);
        assert_eq!(rec.label, "REC");
        assert!(rec.visible);

        let stp = visual_for_status(VoiceState::StoppingDelayed, false);
        assert_eq!(stp.label, "STP");
        assert!(stp.visible);

        let wai = visual_for_status(VoiceState::Stopping, false);
        assert_eq!(wai.label, "WAI");
        assert!(wai.visible);

        let err = visual_for_status(VoiceState::Error, false);
        assert_eq!(err.label, "ERR");
        assert!(err.visible);

        let idl_hidden = visual_for_status(VoiceState::Idle, false);
        assert_eq!(idl_hidden.label, "IDL");
        assert!(!idl_hidden.visible);

        let idl_shown = visual_for_status(VoiceState::Idle, true);
        assert_eq!(idl_shown.label, "IDL");
        assert!(idl_shown.visible);
    }

    #[test]
    fn render_capsule_argb8888_draws_transparent_corners_and_opaque_center() {
        let w = 122u32;
        let h = 42u32;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        render_capsule_argb8888(&mut buf, w, h, "REC", (255, 65, 65), 1.0);

        // Corner (0, 0) must be transparent (alpha == 0)
        assert_eq!(buf[3], 0);

        // Top-center interior pill background should have premultiplied dark background (alpha ~215)
        let bg_idx = ((3 * w + w / 2) * 4) as usize;
        assert!(buf[bg_idx + 3] >= 200, "interior alpha = {}", buf[bg_idx + 3]);

        // Must contain red dot pixels and bright glyph pixels
        let mut has_red_dot = false;
        let mut has_white_glyph = false;
        for px in buf.as_chunks::<4>().0 {
            if px[3] == 255 && px[2] > 200 && px[1] < 100 && px[0] < 100 {
                has_red_dot = true;
            }
            if px[3] == 255 && px[2] > 220 && px[1] > 220 && px[0] > 220 {
                has_white_glyph = true;
            }
        }
        assert!(has_red_dot, "expected red status dot pixel");
        assert!(has_white_glyph, "expected bright glyph pixel");
    }

    #[tokio::test]
    async fn overlay_degrades_gracefully_without_wayland_display() {
        let mut cfg = Config::default();
        cfg.overlay.enabled = true;
        let res = connect_wayland_overlay_with_display(
            &cfg.overlay,
            Some("nonexistent-ata-wayland-test-sock"),
        );
        assert!(matches!(res, Err(OverlayError::DisplayUnavailable(_))));

        let dir = tempdir().unwrap();
        let state = AppState::new(cfg, dir.path().join("stats.json"));
        let shutdown = CancellationToken::new();
        let handle = spawn_overlay_task(state, shutdown.clone());
        tokio::time::sleep(Duration::from_millis(50)).await;
        shutdown.cancel();
        handle.await.unwrap();
    }

    #[test]
    fn overlay_scale_clamps_extremes_and_non_finite_values() {
        // Non-finite and non-positive scales fall back to 1.0.
        assert_eq!(scaled_u32(BASE_PILL_W, f64::NAN), BASE_PILL_W);
        assert_eq!(scaled_u32(BASE_PILL_W, f64::INFINITY), BASE_PILL_W);
        assert_eq!(scaled_u32(BASE_PILL_W, f64::NEG_INFINITY), BASE_PILL_W);
        assert_eq!(scaled_u32(BASE_PILL_W, 0.0), BASE_PILL_W);
        assert_eq!(scaled_u32(BASE_PILL_W, -2.5), BASE_PILL_W);

        // Extreme scales clamp to [0.5, 4.0].
        assert_eq!(scaled_u32(BASE_PILL_W, 0.01), BASE_PILL_W / 2);
        assert_eq!(scaled_u32(BASE_PILL_W, 1e9), BASE_PILL_W * 4);
        assert_eq!(scaled_u32(BASE_PILL_H, 100.0), BASE_PILL_H * 4);

        assert_eq!(scaled_i32(BASE_MARGIN, f64::NAN), BASE_MARGIN);
        assert_eq!(scaled_i32(BASE_MARGIN, f64::INFINITY), BASE_MARGIN);
        assert_eq!(scaled_i32(BASE_MARGIN, 0.1), BASE_MARGIN / 2);
        assert_eq!(scaled_i32(BASE_MARGIN, 999.0), BASE_MARGIN * 4);
    }

    #[test]
    fn overlay_event_loop_reads_configure_and_closed_from_compositor_socket() {
        use std::io::{Read, Write};
        use std::os::unix::net::UnixListener;

        fn push_u32(buf: &mut Vec<u8>, v: u32) {
            buf.extend_from_slice(&v.to_le_bytes());
        }

        fn encode_msg(obj_id: u32, opcode: u16, payload: &[u8]) -> Vec<u8> {
            let size = (8 + payload.len()) as u32;
            let mut out = Vec::with_capacity(size as usize);
            push_u32(&mut out, obj_id);
            push_u32(&mut out, (size << 16) | u32::from(opcode));
            out.extend_from_slice(payload);
            out
        }

        fn encode_global(reg_id: u32, name: u32, iface: &str, version: u32) -> Vec<u8> {
            let mut payload = Vec::new();
            push_u32(&mut payload, name);
            let bytes = iface.as_bytes();
            let str_len = (bytes.len() + 1) as u32;
            push_u32(&mut payload, str_len);
            payload.extend_from_slice(bytes);
            payload.push(0);
            while payload.len() % 4 != 0 {
                payload.push(0);
            }
            push_u32(&mut payload, version);
            encode_msg(reg_id, 0, &payload)
        }

        fn encode_callback_done(cb_id: u32, data: u32) -> Vec<u8> {
            let mut payload = Vec::new();
            push_u32(&mut payload, data);
            encode_msg(cb_id, 0, &payload)
        }

        fn encode_layer_configure(layer_surf_id: u32, serial: u32, w: u32, h: u32) -> Vec<u8> {
            let mut payload = Vec::new();
            push_u32(&mut payload, serial);
            push_u32(&mut payload, w);
            push_u32(&mut payload, h);
            encode_msg(layer_surf_id, 0, &payload)
        }

        fn encode_layer_closed(layer_surf_id: u32) -> Vec<u8> {
            encode_msg(layer_surf_id, 1, &[])
        }

        fn read_msg(stream: &mut UnixStream) -> io::Result<(u32, u16, Vec<u8>)> {
            let mut hdr = [0u8; 8];
            stream.read_exact(&mut hdr)?;
            let obj_id = u32::from_le_bytes(hdr[0..4].try_into().unwrap());
            let word1 = u32::from_le_bytes(hdr[4..8].try_into().unwrap());
            let size = (word1 >> 16) as usize;
            let opcode = (word1 & 0xffff) as u16;
            let mut payload = vec![0u8; size.saturating_sub(8)];
            stream.read_exact(&mut payload)?;
            Ok((obj_id, opcode, payload))
        }

        let dir = tempdir().unwrap();
        let sock_path = dir.path().join("mock-wayland.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();

        let (ready_tx, ready_rx) = std_mpsc::channel::<()>();
        let (ack_tx, ack_rx) = std_mpsc::channel::<u32>();
        let (closed_ack_tx, closed_ack_rx) = std_mpsc::channel::<bool>();

        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_millis(600)))
                .unwrap();

            let mut reg_id = 0u32;
            let mut layer_shell_id = 0u32;
            let mut layer_surf_id = 0u32;

            // Phase 1: registry roundtrip
            loop {
                let (obj, op, payload) = read_msg(&mut stream).unwrap();
                if obj == 1 && op == 1 {
                    // wl_display.get_registry(new_id)
                    reg_id = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                } else if obj == 1 && op == 0 {
                    // wl_display.sync(new_id)
                    let cb_id = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                    stream
                        .write_all(&encode_global(reg_id, 1, "wl_compositor", 4))
                        .unwrap();
                    stream
                        .write_all(&encode_global(reg_id, 2, "wl_shm", 1))
                        .unwrap();
                    stream
                        .write_all(&encode_global(reg_id, 3, "zwlr_layer_shell_v1", 4))
                        .unwrap();
                    stream.write_all(&encode_callback_done(cb_id, 0)).unwrap();
                    break;
                }
            }

            // Phase 2: bind globals + create layer surface + configure roundtrip
            loop {
                let (obj, op, payload) = read_msg(&mut stream).unwrap();
                if obj == reg_id && op == 0 {
                    // wl_registry.bind(name: u32, iface: str, version: u32, new_id: u32)
                    let global_name = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                    let new_id =
                        u32::from_le_bytes(payload[payload.len() - 4..].try_into().unwrap());
                    if global_name == 3 {
                        layer_shell_id = new_id;
                    }
                } else if obj == layer_shell_id && op == 0 {
                    // zwlr_layer_shell_v1.get_layer_surface(new_id, ...)
                    layer_surf_id = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                } else if obj == 1 && op == 0 {
                    // Initial configure roundtrip sync
                    let cb_id = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                    stream
                        .write_all(&encode_layer_configure(layer_surf_id, 42, 122, 42))
                        .unwrap();
                    stream.write_all(&encode_callback_done(cb_id, 1)).unwrap();
                    break;
                }
            }

            // Wait until connect_wayland_overlay_with_display has spawned the overlay thread.
            ready_rx.recv_timeout(Duration::from_millis(800)).unwrap();

            // Phase 3: send a post-startup Configure event and verify the overlay thread reads
            // it from the socket and replies with ack_configure(99).
            stream
                .write_all(&encode_layer_configure(layer_surf_id, 99, 122, 42))
                .unwrap();

            let mut saw_ack_99 = false;
            for _ in 0..32 {
                match read_msg(&mut stream) {
                    Ok((obj, op, payload)) if obj == layer_surf_id && op == 6 => {
                        let serial = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                        if serial == 99 {
                            saw_ack_99 = true;
                            let _ = ack_tx.send(serial);
                            break;
                        }
                    }
                    Ok(_) => continue,
                    Err(_) => break,
                }
            }
            if !saw_ack_99 {
                let _ = ack_tx.send(0);
                return;
            }

            // Phase 4: send Closed event; overlay thread must observe state.closed and destroy the layer surface.
            stream
                .write_all(&encode_layer_closed(layer_surf_id))
                .unwrap();

            let mut saw_destroy = false;
            for _ in 0..32 {
                match read_msg(&mut stream) {
                    Ok((obj, op, _)) if obj == layer_surf_id && op == 7 => {
                        saw_destroy = true;
                        break;
                    }
                    Ok(_) => continue,
                    Err(_) => break,
                }
            }
            let _ = closed_ack_tx.send(saw_destroy);
        });

        let cfg = OverlayConfig::default();
        let mut handle = connect_wayland_overlay_with_display(&cfg, Some(sock_path.to_str().unwrap()))
            .expect("mock compositor handshake should succeed");
        ready_tx.send(()).unwrap();

        let acked_serial = ack_rx
            .recv_timeout(Duration::from_millis(800))
            .expect("timed out waiting for server to receive ack_configure(99)");
        assert_eq!(
            acked_serial, 99,
            "overlay thread must read Configure from socket and ack serial 99"
        );

        let saw_destroy = closed_ack_rx
            .recv_timeout(Duration::from_millis(800))
            .expect("timed out waiting for overlay thread to react to Closed");
        assert!(
            saw_destroy,
            "overlay thread must exit and destroy layer surface upon Closed event"
        );

        // Thread should have already exited on Closed without needing OverlayCmd::Close.
        if let Some(t) = handle.thread.take() {
            t.join().unwrap();
        }
        server.join().unwrap();
    }

    #[test]
    fn shm_buffer_layout_rejects_overflow_and_zero_dimensions() {
        let ok = compute_shm_buffer_layout(BASE_PILL_W, BASE_PILL_H).unwrap();
        assert_eq!(ok.width, BASE_PILL_W as i32);
        assert_eq!(ok.height, BASE_PILL_H as i32);
        assert_eq!(ok.stride, (BASE_PILL_W * 4) as i32);
        assert_eq!(ok.pool_size, (BASE_PILL_W * BASE_PILL_H * 4) as i32);
        assert_eq!(ok.len, (BASE_PILL_W * BASE_PILL_H * 4) as usize);

        assert!(compute_shm_buffer_layout(0, 42).is_err());
        assert!(compute_shm_buffer_layout(122, 0).is_err());
        assert!(compute_shm_buffer_layout(u32::MAX, 1).is_err());
        assert!(compute_shm_buffer_layout(u32::MAX, u32::MAX).is_err());
        assert!(compute_shm_buffer_layout(65_536, 65_536).is_err());
        assert!(compute_shm_buffer_layout(i32::MAX as u32, 1).is_err());
        // 32768 * 32768 * 4 = 4 GiB > i32::MAX (would wrap to negative i32 pool_size)
        assert!(compute_shm_buffer_layout(32_768, 16_384).is_err());
    }

    #[test]
    fn poll_and_dispatch_wayland_detects_compositor_disconnect() {
        let (client_sock, server_sock) = UnixStream::pair().unwrap();
        let conn = Connection::from_socket(client_sock).unwrap();
        let mut eq = conn.new_event_queue::<WaylandState>();
        let mut state = WaylandState::default();

        // Idle live socket succeeds without blocking.
        poll_and_dispatch_wayland(&conn, &mut eq, &mut state).unwrap();

        // Dropping the compositor side causes poll_and_dispatch_wayland to report an error.
        drop(server_sock);
        assert!(
            poll_and_dispatch_wayland(&conn, &mut eq, &mut state).is_err(),
            "disconnected compositor socket must return Err so overlay thread exits"
        );
    }
}
