//! The spectrum: while music plays, a band of the sutra's glyphs at the
//! bottom centre of the picture, rising with each frequency band of what the
//! speakers play. The sound and its bands come from the `spectrum` crate
//! (crates/spectrum); this side decides when to listen, and draws the band
//! as one quad with one material, `assets/shaders/spectrum.wesl`, in the
//! rain's own look and from the rain's own atlas and text.
//!
//! It listens while a player says it is playing, and for a few seconds
//! after; with no watcher on the bus (the panel off, or no bus), it listens
//! for the whole run and the sound alone decides. The band dims while the
//! now-playing panel is in, which sits over it.

use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::NoFrustumCulling;
use bevy::material::AlphaMode;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::pbr::{MaterialPipeline, MaterialPipelineKey};
use bevy::prelude::*;
use bevy::render::mesh::MeshVertexBufferLayoutRef;
use bevy::render::render_resource::{AsBindGroup, RenderPipelineDescriptor, ShaderType, SpecializedMeshPipelineError};
use bevy::render::storage::ShaderBuffer;
use bevy::shader::ShaderRef;
use spectrum::{Analyzer, Frame, Settings, Source, Synth};

use crate::config::{Config, Layout};
use crate::host::Canvas;
use crate::look::Rain;
use crate::media::{MediaSet, NowPlaying};

mod state;
use state::{Breath, Drops, Fall, LetGo, Linger, SLOTS, STRIDE};
#[cfg(test)]
use state::LINGER;

/// Frequency bands analysed. The lattice's columns sample the curve through
/// them, so the two counts are independent.
const BANDS: usize = 96;

pub struct SpectrumPlugin;

impl Plugin for SpectrumPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(MaterialPlugin::<SpectrumMaterial>::default()).add_systems(Startup, start).add_systems(
            Update,
            (spawn_band.run_if(resource_exists::<Listener>).run_if(not(resource_exists::<Band>)), follow.run_if(resource_exists::<Band>)).chain().after(MediaSet),
        );
    }
}

/// What drawing needs. Layout matches `Params` in the shader.
#[derive(ShaderType, Debug, Clone, Copy, Default)]
pub struct SpectrumParams {
    pub rect: Vec4,   // the band in canvas pixels: left, top, right, bottom (y down)
    pub ndc: Vec4,    // the same in clip space: left, bottom, right, top (y up)
    pub bright: f32,  // brightness, presence and the duck, together
    pub rows: f32,    // cells in a column
    pub cell: f32,    // a cell's side, in canvas pixels
    pub offset: f32,  // the lattice's slide, in canvas pixels
    pub tick: f32,    // seconds between characters
    pub bands: u32,   // levels in the frame, then as many peaks
    pub mirror: u32,  // 0 rise, 1 mirror
    pub slots: u32,   // drops a band
    pub since: f32,   // seconds since the bars let go, the music having stopped; -1, not
    pub steady: f32,  // the brightness the bars let go at: as they stood, presence and all
    pub stride: u32,  // floats a drop slot takes
    pub drops_at: u32, // where the drop slots start in the frame
    pub let_go_at: u32, // where the bars as they let go start
}

#[derive(Asset, TypePath, AsBindGroup, Debug, Clone)]
pub struct SpectrumMaterial {
    #[texture(0)]
    #[sampler(1)]
    pub atlas: Handle<Image>,
    /// The frame (`pack`): never empty, since an empty buffer cannot be
    /// bound.
    #[storage(2, read_only)]
    pub frame: Handle<ShaderBuffer>,
    #[storage(3, read_only)]
    pub text: Handle<ShaderBuffer>,
    #[uniform(4)]
    pub params: SpectrumParams,
}

impl Material for SpectrumMaterial {
    fn vertex_shader() -> ShaderRef {
        "shaders/spectrum.wesl".into()
    }
    fn fragment_shader() -> ShaderRef {
        "shaders/spectrum.wesl".into()
    }
    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Add
    }
    fn specialize(_: &MaterialPipeline, descriptor: &mut RenderPipelineDescriptor, _: &MeshVertexBufferLayoutRef, _: MaterialPipelineKey<Self>) -> Result<(), SpecializedMeshPipelineError> {
        descriptor.primitive.cull_mode = None;
        Ok(())
    }
}

/// The analyzer and what this side keeps of it.
#[derive(Resource)]
struct Listener {
    analyzer: Analyzer,
    frame: Frame,
    linger: Linger,
    /// A synthetic source listens whatever is playing.
    synthetic: bool,
}

/// The band, once drawn.
#[derive(Resource)]
struct Band {
    material: Handle<SpectrumMaterial>,
    buffer: Handle<ShaderBuffer>,
    data: Vec<f32>,
    drops: Drops,
    written: Vec<f32>,
    gone: Vec<f32>,
    let_go: LetGo,
    breath: Breath,
}

/// The frame buffer, as the shader reads it: where each block starts, and
/// its length. The levels and the peaks, a float a band; the drop slots,
/// STRIDE floats each, SLOTS a band; the bars as they let go, a float a
/// band. `pack` writes it; the shader is told the stride and where the
/// drops and the let-go start (`SpectrumParams`), so this is the one place
/// the layout is decided.
const LEVELS: usize = 0;
const PEAKS: usize = LEVELS + BANDS;
const DROPS: usize = PEAKS + BANDS;
const LET_GO: usize = DROPS + BANDS * SLOTS * STRIDE;
const FRAME: usize = LET_GO + BANDS;

/// The frame from its blocks, each of its length or empty (nothing yet:
/// zeros). A block of any other length is a mistake in this file, and is
/// refused rather than padded into place.
fn pack(levels: &[f32], peaks: &[f32], drops: &[f32], let_go: &[f32], out: &mut Vec<f32>) {
    out.clear();
    for (block, len) in [(levels, PEAKS - LEVELS), (peaks, DROPS - PEAKS), (drops, LET_GO - DROPS), (let_go, FRAME - LET_GO)] {
        if block.is_empty() {
            out.resize(out.len() + len, 0.0);
        } else {
            assert_eq!(block.len(), len, "a frame block of the wrong length");
            out.extend_from_slice(block);
        }
    }
}

/// Starts the analyzer: the capture, or the synthetic sound named by
/// `ONSEN_MATRIX_SPECTRUM` (any of `Synth::NAMES`). Failure is a warning
/// and no spectrum.
fn start(mut commands: Commands, cfg: Res<Config>) {
    if !cfg.spectrum.show {
        return;
    }
    let synth = std::env::var("ONSEN_MATRIX_SPECTRUM").ok().and_then(|v| match v.parse::<Synth>() {
        Ok(synth) => {
            info!("spectrum: showing a synthetic sound, ONSEN_MATRIX_SPECTRUM={v}");
            Some(synth)
        }
        Err(e) => {
            warn!("spectrum: ONSEN_MATRIX_SPECTRUM={e}; showing the speakers");
            None
        }
    });
    let source = synth.map_or(Source::Capture, Source::Synth);
    let settings = Settings { bands: BANDS, tilt: cfg.spectrum.tilt, range: cfg.spectrum.range };
    match Analyzer::start(settings, source) {
        Ok(analyzer) => commands.insert_resource(Listener { analyzer, frame: Frame::default(), linger: Linger::default(), synthetic: synth.is_some() }),
        Err(e) => warn!("spectrum: none shown: {e}"),
    }
}

/// The band, once the canvas exists to size it by: one quad, one material,
/// the rain's atlas and text.
#[allow(clippy::too_many_arguments)]
fn spawn_band(mut commands: Commands, cfg: Res<Config>, canvas: Option<Res<Canvas>>, rain: Option<Res<Rain>>, images: Res<Assets<Image>>, mut meshes: ResMut<Assets<Mesh>>, mut buffers: ResMut<Assets<ShaderBuffer>>, mut materials: ResMut<Assets<SpectrumMaterial>>) {
    let (Some(canvas), Some(rain)) = (canvas, rain) else { return };
    let Some(size) = images.get(&canvas.0).map(|i| i.size()) else { return };
    let geometry = Geometry::new(size, cfg.spectrum.width, cfg.spectrum.height, cfg.spectrum.rows);
    let data = vec![0.0f32; FRAME];
    let buffer = buffers.add(ShaderBuffer::new(data.clone(), RenderAssetUsages::RENDER_WORLD));
    let params = SpectrumParams {
        rect: geometry.rect,
        ndc: geometry.ndc,
        rows: cfg.spectrum.rows.max(1) as f32,
        cell: geometry.cell,
        tick: cfg.glyph.tick,
        bands: BANDS as u32,
        mirror: u32::from(cfg.spectrum.layout == Layout::Mirror),
        slots: SLOTS as u32,
        stride: STRIDE as u32,
        drops_at: DROPS as u32,
        let_go_at: LET_GO as u32,
        ..default()
    };
    let material = materials.add(SpectrumMaterial { atlas: rain.atlas.clone(), frame: buffer.clone(), text: rain.text_buffer.clone(), params });
    commands.spawn((Mesh3d(meshes.add(quad())), MeshMaterial3d(material.clone()), Transform::default(), NoFrustumCulling));
    commands.insert_resource(Band { material, buffer, data, drops: Drops::new(BANDS, rain.text.len()), written: Vec::new(), gone: Vec::new(), let_go: LetGo::default(), breath: Breath::default() });
}

/// Once a frame: listen or not, read the bands, and send them and the look
/// to the GPU.
#[allow(clippy::too_many_arguments)]
fn follow(time: Res<Time>, real: Res<Time<Real>>, cfg: Res<Config>, playing: Res<NowPlaying>, mut listener: ResMut<Listener>, mut band: ResMut<Band>, mut buffers: ResMut<Assets<ShaderBuffer>>, mut materials: ResMut<Assets<SpectrumMaterial>>) {
    let now = time.elapsed_secs();
    let listener = &mut *listener;
    // The linger is kept by the wall clock, the frame clock stretching on a
    // dark output; what is drawn follows the frame clock.
    let wanted = listener.synthetic || listener.linger.wants(real.elapsed_secs(), &playing);
    listener.analyzer.listen(wanted);
    listener.analyzer.read(now, &mut listener.frame);
    let frame = &listener.frame;

    let band = &mut *band;
    // The drops the landing peaks leave; none with `fall = 0`.
    let s = &cfg.spectrum;
    if s.fall > 0.0 {
        band.drops.update(now, &frame.hits, s.rows.max(1) as f32);
    }
    band.drops.write(now, Fall { speed: s.fall, fade: s.fade, weight: s.weight, loud: s.loud }, &mut band.written);
    band.let_go.update(now, frame.sound, &frame.levels, frame.presence);
    band.let_go.write(&mut band.gone);
    let breath = band.breath.update(now, &frame.levels, s.breath);
    pack(&frame.levels, &frame.peaks, &band.written, &band.gone, &mut band.data);
    if let Some(mut buffer) = buffers.get_mut(&band.buffer) {
        buffer.clear();
        buffer.extend_from_slice(&band.data);
    }
    if let Some(mut material) = materials.get_mut(&band.material) {
        let s = &cfg.spectrum;
        let p = &mut material.params;
        p.bright = brightness(s.brightness, frame.presence, playing.panel, s.duck) * breath;
        p.steady = brightness(s.brightness, band.let_go.presence(), playing.panel, s.duck) * breath;
        p.since = band.let_go.since(now);
        p.offset = slide(now, s.drift, s.drift_period) * p.cell;
    }
}

/// The band's brightness: the setting, times the presence of the music,
/// dimmed to `1 - duck` while the panel is in.
pub fn brightness(setting: f32, presence: f32, panel: f32, duck: f32) -> f32 {
    setting * presence * (1.0 - duck.clamp(0.0, 1.0) * panel.clamp(0.0, 1.0))
}

/// The lattice's slide, in cells: `drift` either way over `period` seconds.
pub fn slide(now: f32, drift: f32, period: f32) -> f32 {
    if period <= 0.0 {
        return 0.0;
    }
    drift * (std::f32::consts::TAU * now / period).sin()
}

/// Where the band is on the canvas.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Geometry {
    /// Canvas pixels, y down: left, top, right, bottom.
    rect: Vec4,
    /// Clip space, y up: left, bottom, right, top.
    ndc: Vec4,
    /// A cell's side, in canvas pixels.
    cell: f32,
}

impl Geometry {
    /// The band centred on a canvas of `size`, `width` and `height` of it,
    /// its bottom edge the canvas's, `rows` cells tall.
    fn new(size: UVec2, width: f32, height: f32, rows: u32) -> Self {
        let (w, h) = (size.x as f32, size.y as f32);
        let (width, height) = (width.clamp(0.0, 1.0), height.clamp(0.0, 1.0));
        let rect = Vec4::new(w * (0.5 - width / 2.0), h * (1.0 - height), w * (0.5 + width / 2.0), h);
        let ndc = Vec4::new(-width, -1.0, width, -1.0 + 2.0 * height);
        Self { rect, ndc, cell: h * height / rows.max(1) as f32 }
    }
}

/// One quad, its corners' uv 0..1 with y down; the shader places it.
fn quad() -> Mesh {
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0f32, 0.0, 0.0]; 4])
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0f32, 0.0, 1.0]; 4])
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, vec![[0.0f32, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]])
        .with_inserted_indices(Indices::U32(vec![0, 2, 1, 0, 3, 2]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;
    use state::{SLOT_BRIGHT, SLOT_OPACITY, SLOT_READS, SLOT_SPEED, SLOT_START, SLOT_WHITE, SLOT_Y};
    use std::time::Duration;

    /// A world `follow` can run in: the band drawn, a listener on a
    /// synthetic sound (never the speakers, so no capture child), and a
    /// player said to be playing.
    fn following(cfg: Config, synth: Synth) -> World {
        let mut world = World::new();
        let settings = Settings { bands: BANDS, tilt: cfg.spectrum.tilt, range: cfg.spectrum.range };
        let analyzer = Analyzer::start(settings, Source::Synth(synth)).expect("a worker thread");
        world.insert_resource(Listener { analyzer, frame: Frame::default(), linger: Linger::default(), synthetic: true });
        world.insert_resource(NowPlaying { watching: true, playing: true, panel: 0.0 });
        let mut buffers = Assets::<ShaderBuffer>::default();
        let buffer = buffers.add(ShaderBuffer::new(vec![0.0f32; FRAME], RenderAssetUsages::RENDER_WORLD));
        let mut materials = Assets::<SpectrumMaterial>::default();
        let params = SpectrumParams { cell: 20.0, ..default() };
        let material = materials.add(SpectrumMaterial { atlas: Handle::default(), frame: buffer.clone(), text: Handle::default(), params });
        world.insert_resource(Band { material, buffer, data: Vec::new(), drops: Drops::new(BANDS, 100), written: Vec::new(), gone: Vec::new(), let_go: LetGo::default(), breath: Breath::default() });
        world.insert_resource(buffers);
        world.insert_resource(materials);
        world.insert_resource(cfg);
        world.insert_resource(Time::<()>::default());
        world.insert_resource(Time::<Real>::default());
        world
    }

    /// `follow` once, at `now` seconds; the parameters it sent.
    fn follow_at(world: &mut World, now: f32) -> SpectrumParams {
        world.resource_mut::<Time>().advance_to(Duration::from_secs_f32(now));
        world.run_system_once(follow).expect("follow ran");
        let material = world.resource::<Band>().material.clone();
        world.resource::<Assets<SpectrumMaterial>>().get(&material).expect("the material").params
    }

    #[test]
    fn the_linger_after_a_pause_is_five_seconds_by_the_wall_even_at_a_frame_a_second() {
        // A dark output draws about a frame a second, and the frame clock
        // takes at most a quarter of a second a frame: the linger must not
        // stretch with it.
        let mut app = App::new();
        app.add_plugins(bevy::time::TimePlugin).insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(Duration::from_secs(1)));
        let mut world = following(Config::default(), Synth::Silence);
        // A synthetic sound listens whatever plays; this one follows the player.
        let listener = Listener { synthetic: false, ..world.remove_resource::<Listener>().unwrap() };
        let band = world.remove_resource::<Band>().unwrap();
        app.insert_resource(listener).insert_resource(band);
        app.insert_resource(world.remove_resource::<Assets<ShaderBuffer>>().unwrap()).insert_resource(world.remove_resource::<Assets<SpectrumMaterial>>().unwrap());
        app.insert_resource(Config::default()).insert_resource(NowPlaying { watching: true, playing: true, panel: 0.0 });
        app.add_systems(Update, follow);
        for _ in 0..3 {
            app.update();
        }
        assert!(app.world().resource::<Listener>().analyzer.listening(), "listening while it plays");
        app.world_mut().resource_mut::<NowPlaying>().playing = false;
        let mut steps = 0;
        while app.world().resource::<Listener>().analyzer.listening() && steps < 60 {
            app.update();
            steps += 1;
        }
        assert!((LINGER as i32 - steps).abs() <= 1, "the linger ended after {steps} one-second frames, want {LINGER}");
    }

    #[test]
    fn the_drift_reaches_the_shader() {
        let mut cfg = Config::default();
        (cfg.spectrum.drift, cfg.spectrum.drift_period) = (2.0, 120.0);
        let mut world = following(cfg, Synth::Silence);
        let p = follow_at(&mut world, 10.0);
        let want = slide(10.0, 2.0, 120.0) * 20.0;
        assert!(want.abs() > 1.0, "the check needs a slide to see: {want}");
        assert!((p.offset - want).abs() < 1e-3, "offset {} sent, the drift is {want}", p.offset);
    }

    #[test]
    fn the_brightness_follows_the_music() {
        for (synth, sounds) in [(Synth::Silence, false), (Synth::Tone(1000.0), true)] {
            let mut cfg = Config::default();
            (cfg.spectrum.brightness, cfg.spectrum.breath) = (0.6, 0.0);
            let mut world = following(cfg, synth);
            let started = std::time::Instant::now();
            let mut p = follow_at(&mut world, 0.0);
            // The worker runs on the wall clock: follow the tone for up to
            // two seconds, until its presence is well in; silence, long
            // enough for any to show.
            let mut presence = 0.0;
            let enough = Duration::from_millis(if sounds { 2000 } else { 400 });
            while started.elapsed() < enough {
                std::thread::sleep(Duration::from_millis(10));
                p = follow_at(&mut world, started.elapsed().as_secs_f32());
                presence = world.resource::<Listener>().frame.presence;
                if presence > 0.9 {
                    break;
                }
            }
            if sounds {
                assert!(presence > 0.9, "the tone's presence came in: {presence}");
            } else {
                assert_eq!(presence, 0.0, "silence has no presence");
            }
            assert!((p.bright - 0.6 * presence).abs() < 1e-4, "{synth:?}: brightness {} at presence {presence}", p.bright);
        }
    }

    #[test]
    fn show_false_starts_no_listener() {
        for show in [false, true] {
            let mut world = World::new();
            let mut cfg = Config::default();
            cfg.spectrum.show = show;
            world.insert_resource(cfg);
            world.run_system_once(start).expect("start ran");
            // A listener is a worker thread only: nothing has asked it to
            // listen, so no capture child runs either way.
            assert_eq!(world.contains_resource::<Listener>(), show, "show = {show}");
        }
    }

    #[test]
    fn the_frame_is_laid_out_as_pinned() {
        assert_eq!((LEVELS, PEAKS, DROPS, LET_GO, FRAME), (0, 96, 192, 4800, 4896));
        let (levels, peaks, drops, gone) = ([0.1; BANDS], [0.2; BANDS], vec![0.3; BANDS * SLOTS * STRIDE], [0.4; BANDS]);
        let mut out = Vec::new();
        pack(&levels, &peaks, &drops, &gone, &mut out);
        assert_eq!(out.len(), FRAME);
        assert_eq!((out[LEVELS], out[PEAKS - 1], out[PEAKS], out[DROPS], out[LET_GO - 1], out[LET_GO], out[FRAME - 1]), (0.1, 0.1, 0.2, 0.3, 0.3, 0.4, 0.4));
        // Nothing yet in a block is nothing: zeros.
        pack(&[], &[], &drops, &[], &mut out);
        assert_eq!((out.len(), out[LEVELS], out[PEAKS], out[LET_GO]), (FRAME, 0.0, 0.0, 0.0));
    }

    #[test]
    #[should_panic(expected = "frame block")]
    fn a_block_of_the_wrong_length_is_refused_not_padded() {
        pack(&[0.1; BANDS], &[0.2; BANDS], &[0.3; 7], &[], &mut Vec::new());
    }

    #[test]
    fn the_shader_reads_a_drop_slot_as_it_is_written() {
        let shader = include_str!("../assets/shaders/spectrum.wesl");
        for (name, at) in [("Y", SLOT_Y), ("OPACITY", SLOT_OPACITY), ("READS", SLOT_READS), ("BRIGHT", SLOT_BRIGHT), ("SPEED", SLOT_SPEED), ("START", SLOT_START), ("WHITE", SLOT_WHITE)] {
            let line = format!("const SLOT_{name}: u32 = {at}u;");
            assert!(shader.contains(&line), "spectrum.wesl must say {line}");
        }
        assert!(!shader.contains("const STRIDE"), "the stride comes in the params");
        assert!(shader.contains("params.drops_at") && shader.contains("params.let_go_at"), "and so do the blocks' places");
        // The params' last fields are alike in type, so a swap would pass
        // unseen: they stand in the same order on both sides.
        let rust = include_str!("spectrum.rs");
        let order = |text: &str, names: [&str; 3]| names.map(|n| text.find(n).unwrap_or_else(|| panic!("{n}")));
        let (r, w) = (order(rust, ["pub stride: u32", "pub drops_at: u32", "pub let_go_at: u32"]), order(shader, ["  stride: u32", "  drops_at: u32", "  let_go_at: u32"]));
        assert!(r[0] < r[1] && r[1] < r[2] && w[0] < w[1] && w[1] < w[2], "stride, drops_at, let_go_at in order: {r:?} {w:?}");
        assert_eq!((LEVELS, PEAKS), (0, BANDS), "the shader finds the levels at 0 and the peaks at bands");
    }

    #[test]
    fn the_band_dims_with_the_panel_and_follows_the_music() {
        assert_eq!(brightness(0.6, 1.0, 0.0, 0.75), 0.6);
        assert!((brightness(0.6, 1.0, 1.0, 0.75) - 0.15).abs() < 1e-6, "to 1 - duck while the panel is in");
        assert!((brightness(0.6, 1.0, 0.5, 0.75) - 0.375).abs() < 1e-6, "following the panel's fade");
        assert_eq!(brightness(0.6, 0.0, 0.0, 0.75), 0.0, "nothing with no music");
        assert!((brightness(0.6, 0.5, 0.0, 0.75) - 0.3).abs() < 1e-6);
    }

    #[test]
    fn the_lattice_slides_drift_cells_either_way_over_the_period() {
        assert_eq!(slide(0.0, 2.0, 120.0), 0.0);
        assert!((slide(30.0, 2.0, 120.0) - 2.0).abs() < 1e-5, "a quarter of the way: all the way right");
        assert!(slide(60.0, 2.0, 120.0).abs() < 1e-4, "half: back in the middle");
        assert!((slide(90.0, 2.0, 120.0) + 2.0).abs() < 1e-5, "three quarters: all the way left");
        assert!((slide(150.0, 2.0, 120.0) - 2.0).abs() < 1e-4, "and again");
        assert_eq!(slide(30.0, 2.0, 0.0), 0.0, "no period, no slide");
    }

    #[test]
    fn the_band_sits_at_the_bottom_centre_in_square_cells() {
        // Today's canvas: three 4K displays side by side.
        let g = Geometry::new(UVec2::new(11520, 2160), 0.2, 0.139, 12);
        assert!((g.rect.z - g.rect.x - 2304.0).abs() < 0.5, "a fifth of the width: {:?}", g.rect);
        assert!(((g.rect.x + g.rect.z) / 2.0 - 5760.0).abs() < 0.5, "centred");
        assert!((g.rect.w - g.rect.y - 300.24).abs() < 0.5, "{:?}", g.rect);
        assert_eq!(g.rect.w, 2160.0, "its bottom is the canvas's");
        assert!((g.cell - 25.02).abs() < 0.01);
        assert!(g.rect.x > 3840.0 && g.rect.z < 7680.0, "inside the middle display");
        assert_eq!(g.ndc, Vec4::new(-0.2, -1.0, 0.2, -1.0 + 0.278));
        // The default width, too, stays on the middle display.
        let d = Geometry::new(UVec2::new(11520, 2160), crate::config::Spectrum::default().width, 0.139, 12);
        assert!(d.rect.x > 3840.0 && d.rect.z < 7680.0, "{:?}", d.rect);
    }
}
