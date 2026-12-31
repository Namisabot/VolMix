// Parts of this file (opening the graphics device, the surface's configuration, the engine's settings, changing
// presets with retries, the upscaling pass, the frame counter) follow infrasonic
// (https://github.com/FionaPreroll/infrasonic, crates/visualizer/src/render.rs, GPL-3.0-only there), used with its
// author's permission.
//! Zeichnet die Presets: Grafikgerät, Engine (Lactea), Wechsel der Presets und das Bild in
//! kleinerer Auflösung, das auf die Fenstergröße gestreckt wird.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use lactea::{Engine, EngineConfig, FrameClock, Transition};
use volmix_core::vis::Draw;

use crate::collections::{Collections, Sources, TEXTURE_BYTES, preset_name};
use crate::order::Sequence;

/// So viel Stack braucht der Thread, der Presets lädt und zeichnet. lactea übersetzt Presets
/// rekursiv: mit Optimierung reicht 1 MiB, ohne (Tests, Debug-Bau) sind es etwa 4 MiB; der
/// Rest ist Luft für den Grafiktreiber. Das Hilfsprogramm zeichnet auf dem Haupt-Thread, der
/// unter macOS 8 MiB hat. Ein Überlauf lässt sich nicht abfangen: Er beendet den Prozess.
pub const RENDER_STACK: usize = 8 << 20;

/// So viele Presets werden nacheinander versucht, wenn sich eins nicht laden lässt.
const LOAD_RETRIES: u32 = 8;
/// Grenzen für das, was ein Preset tun darf (siehe docs/security.md von Lactea): Schleifen
/// pro Bild, Speicher für Ausdrücke, Schleifen pro Bildpunkt im Shader. Dieselben Werte
/// wie in infrasonic; die große Sammlung ist gegen sie geprüft.
const LOOP_BUDGET: u64 = 1 << 20;
const MEMORY_BUDGET: usize = 32 << 20;
const SHADER_LOOP_BUDGET: u32 = 4096;

/// Wohin gezeichnet wird.
enum Output {
    /// In ein Fenster
    Surface(wgpu::Surface<'static>),
    /// In eine Textur (Tests und Vorschaubilder)
    Texture(wgpu::Texture),
}

/// Ein Bild, in das gerade gezeichnet wird.
enum Frame {
    Surface(wgpu::SurfaceTexture),
    Texture(wgpu::Texture),
}

impl Frame {
    fn texture(&self) -> &wgpu::Texture {
        match self {
            Frame::Surface(s) => &s.texture,
            Frame::Texture(t) => t,
        }
    }
}

/// Grafikgerät und Ziel.
pub struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    output: Output,
    config: wgpu::SurfaceConfiguration,
    /// Warum das Gerät verloren ging, falls es das tat.
    lost: Arc<Mutex<Option<String>>>,
    configured: bool,
    /// Name der Grafikkarte, fürs Protokoll
    pub adapter: String,
}

fn open_device(adapter: &wgpu::Adapter) -> Result<(wgpu::Device, wgpu::Queue, Arc<Mutex<Option<String>>>), String> {
    // Was die Grafikkarte kann: die Engine prüft Größen gegen diese Grenzen.
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("VolMix visualizer"),
        required_limits: adapter.limits(),
        ..Default::default()
    }))
    .map_err(|e| format!("cannot open the graphics device: {e}"))?;
    // Ein Fehler bei der Prüfung darf das Programm nicht beenden; die Engine prüft Presets selbst.
    device.on_uncaptured_error(Arc::new(|e| log::error!("wgpu: {e}")));
    let lost = Arc::new(Mutex::new(None));
    let why = Arc::clone(&lost);
    device.set_device_lost_callback(move |reason, msg| {
        *why.lock().unwrap_or_else(PoisonError::into_inner) = Some(format!("{reason:?}: {msg}"));
    });
    Ok((device, queue, lost))
}

impl Gpu {
    /// Öffnet das Grafikgerät für die Fläche `surface` eines Fensters von `width` × `height`
    /// Pixeln.
    pub fn open(instance: &wgpu::Instance, surface: wgpu::Surface<'static>, width: u32, height: u32) -> Result<Self, String> {
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .map_err(|e| format!("no graphics adapter: {e}"))?;
        let info = adapter.get_info();
        let (device, queue, lost) = open_device(&adapter)?;
        let caps = surface.get_capabilities(&adapter);
        let mut config = surface.get_default_config(&adapter, width.max(1), height.max(1)).ok_or("the surface does not work with this adapter")?;
        // Die Engine schreibt ihr Bild ohne Gamma: eine sRGB-Fläche würde es aufhellen.
        use wgpu::TextureFormat as F;
        if let Some(f) = [F::Rgba8Unorm, F::Bgra8Unorm].into_iter().find(|f| caps.formats.contains(f)) {
            config.format = f;
        }
        config.present_mode = wgpu::PresentMode::Fifo;
        config.desired_maximum_frame_latency = 2;
        if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::Opaque) {
            config.alpha_mode = wgpu::CompositeAlphaMode::Opaque;
        }
        let mut gpu = Self { device, queue, output: Output::Surface(surface), config, lost, configured: false, adapter: format!("{} ({:?})", info.name, info.backend) };
        gpu.configure();
        if !gpu.configured {
            return Err("the screen does not let the visualizer draw".into());
        }
        Ok(gpu)
    }

    /// Ein Grafikgerät ohne Fenster, das in eine Textur von `width` × `height` Pixeln
    /// zeichnet (Tests und Vorschaubilder). Fehler, wenn es keine Grafikkarte gibt.
    pub fn offscreen(width: u32, height: u32) -> Result<Self, String> {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).map_err(|e| format!("no graphics adapter: {e}"))?;
        let info = adapter.get_info();
        let (device, queue, lost) = open_device(&adapter)?;
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::TEXTURE_BINDING,
            format: wgpu::TextureFormat::Rgba8Unorm,
            width: width.max(1),
            height: height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::Opaque,
            view_formats: Vec::new(),
            color_space: wgpu::SurfaceColorSpace::default(),
        };
        let texture = target_texture(&device, &config);
        Ok(Self { device, queue, output: Output::Texture(texture), config, lost, configured: true, adapter: format!("{} ({:?})", info.name, info.backend) })
    }

    /// Stellt die Fläche auf ihre Größe ein. Wo das scheitert, würde wgpu beim nächsten Bild
    /// abbrechen: dann wird nichts gezeichnet, bis es wieder geht.
    fn configure(&mut self) {
        match &mut self.output {
            Output::Texture(texture) => {
                *texture = target_texture(&self.device, &self.config);
                self.configured = true;
            }
            Output::Surface(surface) => {
                let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
                surface.configure(&self.device, &self.config);
                let error = pollster::block_on(scope.pop());
                if let Some(e) = &error {
                    log::warn!("visualizer: the surface cannot be configured: {e}");
                }
                self.configured = error.is_none();
            }
        }
    }

    fn resize(&mut self, width: u32, height: u32) -> bool {
        if width == 0 || height == 0 || (width, height) == (self.config.width, self.config.height) {
            return false;
        }
        self.config.width = width;
        self.config.height = height;
        self.configure();
        true
    }

    fn acquire(&mut self) -> Option<Frame> {
        use wgpu::CurrentSurfaceTexture as C;
        if !self.configured {
            self.configure();
            if !self.configured {
                return None;
            }
        }
        let surface = match &mut self.output {
            Output::Surface(surface) => surface,
            Output::Texture(t) => return Some(Frame::Texture(t.clone())),
        };
        match surface.get_current_texture() {
            C::Success(t) => Some(Frame::Surface(t)),
            C::Suboptimal(t) => {
                self.configured = false;
                Some(Frame::Surface(t))
            }
            C::Timeout | C::Occluded => None,
            C::Outdated | C::Lost | C::Validation => {
                self.configure();
                None
            }
        }
    }

    fn present(&mut self, frame: Frame) {
        if let Frame::Surface(f) = frame {
            self.queue.present(f);
        }
    }

    /// Größe des Ziels in Pixeln.
    pub fn size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    /// Die Bildpunkte des zuletzt gezeichneten Bildes (RGBA, Zeile 0 oben); nur ohne Fenster.
    pub fn pixels(&self) -> Result<Vec<u8>, String> {
        match &self.output {
            Output::Texture(t) => lactea_render::readback_rgba8(&self.device, &self.queue, t, self.config.width, self.config.height).map_err(|e| e.to_string()),
            Output::Surface(_) => Err("a window's picture cannot be read back".into()),
        }
    }
}

fn target_texture(device: &wgpu::Device, config: &wgpu::SurfaceConfiguration) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("visualizer frame"),
        size: wgpu::Extent3d { width: config.width, height: config.height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: config.format,
        usage: config.usage,
        view_formats: &[],
    })
}

/// Das Bild der Engine in kleinerer Auflösung, auf die Fenstergröße gestreckt.
struct Upscale {
    view: wgpu::TextureView,
    size: (u32, u32),
    pipeline: wgpu::RenderPipeline,
    group: wgpu::BindGroup,
}

const UPSCALE: &str = r"
@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var scaling: sampler;
struct Out { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32> };
@vertex fn vs(@builtin(vertex_index) i: u32) -> Out {
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return Out(vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0), uv);
}
@fragment fn fs(o: Out) -> @location(0) vec4<f32> {
    return vec4<f32>(textureSample(picture, scaling, o.uv).rgb, 1.0);
}
";

impl Upscale {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat, (width, height): (u32, u32)) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("picture"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("upscale"), source: wgpu::ShaderSource::Wgsl(UPSCALE.into()) });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("upscale"),
            layout: None,
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fs"), compilation_options: Default::default(), targets: &[Some(format.into())] }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("upscale"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("upscale"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&sampler) },
            ],
        });
        Self { view, size: (width, height), pipeline, group }
    }

    fn draw(&self, enc: &mut wgpu::CommandEncoder, out: &wgpu::TextureView) {
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("upscale"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: out,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        pass.draw(0..3, 0..1);
    }
}

/// Zählt die gezeigten Bilder: einmal pro Sekunde die Bildrate der letzten Sekunde.
struct FrameRate {
    since: Instant,
    frames: u32,
    last: Instant,
}

/// Nach so langer Pause (Stille, verdeckter Bildschirm) beginnt das Zählen neu.
const PAUSE: Duration = Duration::from_secs(2);

impl FrameRate {
    fn new(now: Instant) -> Self {
        Self { since: now, frames: 0, last: now }
    }

    fn frame(&mut self, now: Instant) -> Option<f32> {
        if now.saturating_duration_since(self.last) > PAUSE {
            *self = Self::new(now);
            return None;
        }
        self.last = now;
        self.frames += 1;
        let span = now.saturating_duration_since(self.since);
        (span >= Duration::from_secs(1)).then(|| {
            let fps = self.frames as f32 / span.as_secs_f32();
            self.since = now;
            self.frames = 0;
            fps
        })
    }
}

fn new_engine(gpu: &Gpu, (width, height): (u32, u32), rate: u32, fps: u32, collections: &Collections) -> Result<Engine, String> {
    let cfg = EngineConfig {
        width,
        height,
        output_format: gpu.config.format,
        sample_rate: rate,
        fps: fps.clamp(1, 120),
        auto_compat: true,
        // Wann gewechselt wird, entscheidet VolMix.
        preset_duration: 1e9,
        loop_budget: Some(LOOP_BUDGET),
        memory_budget: Some(MEMORY_BUDGET),
        shader_loop_budget: Some(SHADER_LOOP_BUDGET),
        ..EngineConfig::default()
    };
    let mut engine = Engine::new(&gpu.device, &gpu.queue, cfg).map_err(|e| format!("cannot start the engine: {e}"))?;
    // Lacteas Standard zeichnet jede Linie Punkt für Punkt auf der CPU (genau wie projectM, für
    // Vergleiche); die Linien der Grafikkarte sehen gleich aus und kosten einen Bruchteil.
    engine.renderer_mut().set_stroke_raster(lactea_render::StrokeRaster::Native);
    engine.set_texture_provider(collections.textures(TEXTURE_BYTES));
    Ok(engine)
}

enum Switch {
    Next,
    Previous,
    /// Dasselbe Preset noch einmal laden (nach einem Neustart der Engine)
    Again(String),
}

/// Zeigt Presets: lädt sie, wechselt sie und zeichnet Bild für Bild.
pub struct Player {
    gpu: Gpu,
    engine: Engine,
    rate: u32,
    collections: Collections,
    sequence: Sequence,
    draw: Draw,
    upscale: Option<Upscale>,
    start: Instant,
    frame: u32,
    /// Kennung des Presets auf dem Bildschirm
    on_screen: Option<String>,
    shown_since: Instant,
    counter: FrameRate,
    fps: f32,
}

impl Player {
    /// Beginnt mit einem zufälligen Preset aus `sources`. `rate` ist die Abtastrate des Tons.
    pub fn new(gpu: Gpu, sources: &Sources, draw: Draw, rate: u32, now: Instant) -> Result<Self, String> {
        let collections = Collections::new(sources);
        let window = gpu.size();
        let picture = draw.picture(window.0, window.1);
        let engine = new_engine(&gpu, picture, rate, draw.fps, &collections)?;
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
        let mut sequence = Sequence::new(seed);
        sequence.set(collections.ids().map(str::to_owned));
        let mut player = Self {
            gpu,
            engine,
            rate,
            collections,
            sequence,
            draw,
            upscale: None,
            start: now,
            frame: 0,
            on_screen: None,
            shown_since: now,
            counter: FrameRate::new(now),
            fps: 0.0,
        };
        player.fit()?;
        player.switch(Switch::Next, true, now);
        Ok(player)
    }

    /// Größe des Bildes an Fenster und Einstellungen anpassen.
    fn fit(&mut self) -> Result<(), String> {
        let window = self.gpu.size();
        let picture = self.draw.picture(window.0, window.1);
        if picture == window {
            self.upscale = None;
        } else if self.upscale.as_ref().is_none_or(|u| u.size != picture) {
            self.upscale = Some(Upscale::new(&self.gpu.device, self.gpu.config.format, picture));
        }
        self.engine.resize(picture.0, picture.1).map_err(|e| format!("cannot resize the picture: {e}"))
    }

    /// Neue Einstellungen.
    pub fn set_draw(&mut self, draw: Draw) -> Result<(), String> {
        let fit = (draw.max_side, draw.half) != (self.draw.max_side, self.draw.half);
        self.draw = draw;
        self.engine.set_fps(self.draw.fps.clamp(1, 120));
        if fit { self.fit() } else { Ok(()) }
    }

    /// Das Fenster hat eine neue Größe (anderer Bildschirm, andere Auflösung).
    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), String> {
        if self.gpu.resize(width, height) { self.fit() } else { Ok(()) }
    }

    /// Neue Quellen für Presets. Was gerade läuft, bleibt, bis gewechselt wird.
    pub fn set_sources(&mut self, sources: &Sources, now: Instant) {
        self.collections = Collections::new(sources);
        self.engine.set_texture_provider(self.collections.textures(TEXTURE_BYTES));
        self.sequence.set(self.collections.ids().map(str::to_owned));
        if self.on_screen.as_ref().is_none_or(|id| !self.collections.contains(id)) {
            self.on_screen = None;
            self.switch(Switch::Next, false, now);
        }
    }

    /// Der Ton hat eine andere Abtastrate: Die Engine beginnt neu, mit demselben Preset.
    pub fn set_rate(&mut self, rate: u32, now: Instant) -> Result<(), String> {
        if rate == self.rate {
            return Ok(());
        }
        let window = self.gpu.size();
        let picture = self.draw.picture(window.0, window.1);
        self.engine = new_engine(&self.gpu, picture, rate, self.draw.fps, &self.collections)?;
        self.rate = rate;
        if let Some(id) = self.on_screen.take() {
            self.switch(Switch::Again(id), true, now);
        }
        Ok(())
    }

    /// Nächstes (`dir` > 0) oder voriges Preset, mit Überblenden.
    pub fn step(&mut self, dir: i32, now: Instant) {
        self.switch(if dir < 0 { Switch::Previous } else { Switch::Next }, false, now);
    }

    fn switch(&mut self, mut to: Switch, cut: bool, now: Instant) {
        let transition = if cut || self.draw.blend == 0 || self.on_screen.is_none() {
            Transition::Cut
        } else {
            Transition::Soft { seconds: f64::from(self.draw.blend) / 10.0 }
        };
        for _ in 0..LOAD_RETRIES {
            let next = match &to {
                Switch::Next => self.sequence.next(),
                Switch::Previous => self.sequence.previous(),
                Switch::Again(id) => Some(id.clone()),
            };
            let Some(id) = next else { break };
            self.shown_since = now;
            if self.on_screen.as_ref() == Some(&id) {
                return;
            }
            let loaded = self.collections.read(&id).and_then(|bytes| self.engine.load_preset(&bytes, preset_name(&id), transition).map(|_| ()).map_err(|e| e.to_string()));
            match loaded {
                Ok(()) => {
                    self.on_screen = Some(id);
                    return;
                }
                Err(e) => {
                    log::warn!("visualizer: cannot show preset {id}: {e}");
                    self.sequence.failed(&id);
                    to = Switch::Next;
                }
            }
        }
        // Nichts ließ sich laden: das Ruhebild der Engine, bis es wieder Presets gibt.
        if self.on_screen.is_none() {
            let _ = self.engine.load_preset(lactea::IDLE_PRESET.as_ref(), lactea::IDLE_PRESET_NAME, Transition::Cut);
        }
    }

    /// Ton für die nächsten Bilder, abwechselnd links und rechts.
    pub fn feed(&mut self, stereo: &[f32]) {
        if !stereo.is_empty() {
            self.engine.push_pcm_f32(stereo, 2);
        }
    }

    /// Zeichnet ein Bild. `Ok(false)`, wenn gerade keins gezeigt werden kann (verdeckt).
    pub fn frame(&mut self, now: Instant) -> Result<bool, String> {
        if let Some(why) = self.gpu.lost.lock().unwrap_or_else(PoisonError::into_inner).clone() {
            return Err(format!("the graphics device was lost ({why})"));
        }
        if self.draw.auto && self.draw.seconds > 0 && now.saturating_duration_since(self.shown_since) >= Duration::from_secs(u64::from(self.draw.seconds)) {
            self.switch(Switch::Next, false, now);
        }
        let Some(frame) = self.gpu.acquire() else {
            return Ok(false);
        };
        let view = frame.texture().create_view(&Default::default());
        let mut enc = self.gpu.device.create_command_encoder(&Default::default());
        let clock = FrameClock { time: now.saturating_duration_since(self.start).as_secs_f64(), frame: self.frame };
        let picture = self.upscale.as_ref().map_or(&view, |up| &up.view);
        self.engine.render(&mut enc, picture, clock);
        if let Some(up) = &self.upscale {
            up.draw(&mut enc, &view);
        }
        self.gpu.queue.submit(Some(enc.finish()));
        self.gpu.present(frame);
        self.frame = self.frame.wrapping_add(1);
        if let Some(fps) = self.counter.frame(now) {
            self.fps = fps;
        }
        Ok(true)
    }

    /// Name des Presets auf dem Bildschirm (leer: keins).
    pub fn preset(&self) -> &str {
        self.on_screen.as_deref().map(preset_name).unwrap_or("")
    }

    /// So viele Presets stehen zur Wahl.
    pub fn presets(&self) -> usize {
        self.sequence.len()
    }

    /// Bilder pro Sekunde in der letzten Sekunde.
    pub fn fps(&self) -> f32 {
        self.fps
    }

    pub fn gpu(&self) -> &Gpu {
        &self.gpu
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::STARTER;
    use crate::testing::{TempDir, on_render_stack};

    /// Ein Grafikgerät ohne Fenster; `None` (Test übersprungen), wenn es hier keins gibt.
    fn gpu(width: u32, height: u32) -> Option<Gpu> {
        match Gpu::offscreen(width, height) {
            Ok(gpu) => Some(gpu),
            Err(e) => {
                // In den Abläufen auf GitHub muss gezeichnet werden (dort gibt es Vulkan in Software).
                assert!(std::env::var_os("VOLMIX_NEED_GPU").is_none(), "keine Grafik: {e}");
                eprintln!("übersprungen: {e}");
                None
            }
        }
    }

    fn starter() -> Sources {
        Sources { builtin: STARTER, collection: None, folders: Vec::new() }
    }

    fn tone(frames: usize, phase: usize) -> Vec<f32> {
        (0..frames).flat_map(|i| [(((i + phase) as f32) * 0.06).sin() * 0.6, (((i + phase) as f32) * 0.045).sin() * 0.6]).collect()
    }

    /// Zeichnet `frames` Bilder mit Ton, 30 pro Sekunde ab `from`.
    fn play(player: &mut Player, from: Instant, frames: u32) -> Instant {
        let mut now = from;
        for i in 0..frames {
            player.feed(&tone(1600, i as usize * 1600));
            now = from + Duration::from_secs_f64(f64::from(i + 1) / 30.0);
            assert_eq!(player.frame(now), Ok(true));
        }
        now
    }

    fn lit(pixels: &[u8]) -> usize {
        pixels.chunks_exact(4).filter(|p| p[0] > 8 || p[1] > 8 || p[2] > 8).count()
    }

    #[test]
    fn frame_rate_of_the_last_second() {
        let start = Instant::now();
        let mut rate = FrameRate::new(start);
        let at = |n: u32| start + Duration::from_secs_f64(f64::from(n) / 30.0);
        assert_eq!((1..30).filter_map(|n| rate.frame(at(n))).count(), 0);
        let fps = rate.frame(at(30)).expect("nach einer Sekunde");
        assert!((fps - 30.0).abs() < 0.1, "{fps}");
        // Nach einer Pause beginnt das Zählen neu.
        assert_eq!(rate.frame(at(30) + Duration::from_secs(5)), None);
        assert_eq!(rate.frames, 0);
    }

    #[test]
    fn draws_the_built_in_presets() {
        on_render_stack(|| {
            let Some(gpu) = gpu(320, 180) else { return };
            let t0 = Instant::now();
            let mut player = Player::new(gpu, &starter(), Draw::default(), 48_000, t0).expect("player");
            assert_eq!(player.presets(), STARTER.len());
            assert!(!player.preset().is_empty());
            let now = play(&mut player, t0, 20);
            let pixels = player.gpu().pixels().expect("pixels");
            assert_eq!(pixels.len(), 320 * 180 * 4);
            assert!(lit(&pixels) > 100, "das Bild ist schwarz: {}", player.preset());
            // Weiter und zurück
            let first = player.preset().to_owned();
            player.step(1, now);
            let second = player.preset().to_owned();
            assert_ne!(first, second);
            player.step(-1, now);
            assert_eq!(player.preset(), first);
            player.step(1, now);
            assert_eq!(player.preset(), second);
            play(&mut player, now, 5);
        });
    }

    #[test]
    fn every_built_in_preset_loads() {
        on_render_stack(|| {
            let Some(gpu) = gpu(160, 90) else { return };
            let t0 = Instant::now();
            let mut player = Player::new(gpu, &starter(), Draw { blend: 0, ..Draw::default() }, 48_000, t0).expect("player");
            let mut seen = std::collections::HashSet::new();
            let mut now = t0;
            for _ in 0..STARTER.len() {
                seen.insert(player.preset().to_owned());
                now = play(&mut player, now, 2);
                player.step(1, now);
            }
            assert_eq!(seen.len(), STARTER.len(), "ein Preset ließ sich nicht laden");
        });
    }

    #[test]
    fn presets_change_by_themselves_unless_held() {
        on_render_stack(|| {
            let Some(gpu) = gpu(160, 90) else { return };
            let t0 = Instant::now();
            let mut player = Player::new(gpu, &starter(), Draw { seconds: 5, ..Draw::default() }, 48_000, t0).expect("player");
            let first = player.preset().to_owned();
            assert_eq!(player.frame(t0 + Duration::from_secs(4)), Ok(true));
            assert_eq!(player.preset(), first);
            assert_eq!(player.frame(t0 + Duration::from_secs(5)), Ok(true));
            let second = player.preset().to_owned();
            assert_ne!(second, first);
            // „Automatisch“ aus: das Preset bleibt.
            player.set_draw(Draw { seconds: 5, auto: false, ..Draw::default() }).expect("settings");
            assert_eq!(player.frame(t0 + Duration::from_secs(60)), Ok(true));
            assert_eq!(player.preset(), second);
            // „Von Hand“ (0 Sekunden): bleibt auch.
            player.set_draw(Draw { seconds: 0, ..Draw::default() }).expect("settings");
            assert_eq!(player.frame(t0 + Duration::from_secs(600)), Ok(true));
            assert_eq!(player.preset(), second);
        });
    }

    #[test]
    fn smaller_pictures_fill_the_window() {
        on_render_stack(|| {
            let Some(gpu) = gpu(640, 360) else { return };
            let t0 = Instant::now();
            // Sparmodus: halbe Auflösung, gestreckt auf das Fenster
            let saver = Draw { half: true, ..Draw::default() };
            let mut player = Player::new(gpu, &starter(), saver.clone(), 48_000, t0).expect("player");
            assert_eq!(player.upscale.as_ref().map(|u| u.size), Some((320, 180)));
            let now = play(&mut player, t0, 20);
            let pixels = player.gpu().pixels().expect("pixels");
            assert_eq!(pixels.len(), 640 * 360 * 4);
            assert!(lit(&pixels) > 400, "das Bild ist schwarz: {}", player.preset());
            // Volle Auflösung: ohne Strecken
            player.set_draw(Draw { half: false, ..saver }).expect("settings");
            assert!(player.upscale.is_none());
            let now = play(&mut player, now, 3);
            // Anderes Fenster, andere Abtastrate: dasselbe Preset läuft weiter.
            let preset = player.preset().to_owned();
            player.resize(2000, 1000).expect("resize");
            assert_eq!(player.gpu().size(), (2000, 1000));
            assert_eq!(player.upscale.as_ref().map(|u| u.size), Some((1280, 640)));
            player.set_rate(44_100, now).expect("rate");
            assert_eq!(player.preset(), preset);
            play(&mut player, now, 3);
            assert_eq!(player.gpu().pixels().expect("pixels").len(), 2000 * 1000 * 4);
        });
    }

    #[test]
    fn broken_presets_are_passed_over_and_sources_can_change() {
        on_render_stack(|| {
            let Some(gpu) = gpu(160, 90) else { return };
            let dir = TempDir::new("render-own");
            std::fs::write(dir.path().join("broken.milk"), b"per_frame_1=this is (((not a preset").expect("write");
            std::fs::write(dir.path().join("good.milk"), b"[preset00]\nzoom=1.01\nwave_r=1\nwave_a=1\n").expect("write");
            let own = Sources { builtin: &[], collection: None, folders: vec![dir.path().into()] };
            let t0 = Instant::now();
            let mut player = Player::new(gpu, &own, Draw::default(), 48_000, t0).expect("player");
            assert_eq!(player.presets(), 2);
            for _ in 0..6 {
                player.step(1, t0);
                assert_ne!(player.preset(), "", "etwas wird immer gezeigt");
            }
            let now = play(&mut player, t0, 3);
            // Andere Quellen: das laufende Preset gibt es nicht mehr, also kommt ein neues.
            player.set_sources(&starter(), now);
            assert_eq!(player.presets(), STARTER.len());
            assert!(STARTER.iter().any(|(id, _)| preset_name(id) == player.preset()));
            // Gar keine Presets: das Ruhebild, kein Absturz.
            player.set_sources(&Sources::default(), now);
            assert_eq!(player.presets(), 0);
            assert_eq!(player.preset(), "");
            play(&mut player, now, 2);
        });
    }
}
