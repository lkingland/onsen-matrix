//! The settings, from `config.toml`: `ONSEN_MATRIX_CONFIG` if set, else
//! `~/.config/onsen-matrix/config.toml`. A setting left out keeps its
//! default, which is what the `config.toml` in the repository shows. The
//! command line overrides the file.

use bevy::prelude::*;
use serde::Deserialize;

#[derive(Resource, Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub struct Config {
    pub run: Run,
    pub camera: Camera,
    pub rain: Rain,
    pub droplet: Droplet,
    pub glyph: Glyph,
    pub media: Media,
    pub spectrum: Spectrum,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(default)]
pub struct Run {
    pub fps: u32,
    pub limit: f32,
    pub then: String,
    pub outputs: Vec<String>,
    pub exclude: Vec<String>,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(default)]
pub struct Camera {
    pub walk: f32,
    pub rise: f32,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(default)]
pub struct Rain {
    pub droplets: usize,
    pub rate: f32,
    pub near: f32,
    pub far: f32,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(default)]
pub struct Droplet {
    pub fall: f32,
    pub spawn: f32,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(default)]
pub struct Glyph {
    pub size: f32,
    pub life: f32,
    pub tick: f32,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(default)]
pub struct Media {
    pub show: bool,
    pub size: f32,
    pub margin: f32,
    pub hold: f32,
    pub fade: f32,
    pub scan: f32,
    pub scan_max: f32,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(default)]
pub struct Spectrum {
    pub show: bool,
    pub width: f32,
    pub height: f32,
    pub rows: u32,
    pub brightness: f32,
    pub duck: f32,
    pub drift: f32,
    pub drift_period: f32,
    pub layout: Layout,
    pub fall: f32,
    pub fade: f32,
    pub weight: f32,
    pub loud: f32,
    pub breath: f32,
    pub tilt: f32,
    pub range: f32,
}

/// Where the frequencies go along the band.
#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Layout {
    /// Low notes on the left, high on the right.
    #[default]
    Rise,
    /// Low notes in the centre, high at both ends.
    Mirror,
}

impl Default for Run {
    fn default() -> Self {
        Run { fps: 60, limit: 30.0, then: "omarchy-system-lock && sleep 1 && omarchy-brightness-display off".into(), outputs: vec![], exclude: vec![] }
    }
}
impl Default for Camera {
    fn default() -> Self {
        Camera { walk: 0.2, rise: 0.0 }
    }
}
impl Default for Rain {
    fn default() -> Self {
        Rain { droplets: 1120, rate: 40.0, near: 0.3, far: 14.0 }
    }
}
impl Default for Droplet {
    fn default() -> Self {
        Droplet { fall: 0.28125, spawn: 0.125 }
    }
}
impl Default for Glyph {
    fn default() -> Self {
        Glyph { size: 0.03125, life: 10.0, tick: 0.75 }
    }
}
impl Default for Media {
    fn default() -> Self {
        Media { show: true, size: 0.052, margin: 0.05, hold: 10.0, fade: 0.6, scan: 8.0, scan_max: 20.0 }
    }
}

impl Default for Spectrum {
    fn default() -> Self {
        Spectrum { show: true, width: 0.32, height: 0.139, rows: 12, brightness: 0.6, duck: 0.75, drift: 2.0, drift_period: 120.0, layout: Layout::Rise, fall: 2.0, fade: 1.0, weight: 0.5, loud: 0.5, breath: 0.25, tilt: 4.5, range: 40.0 }
    }
}

impl Config {
    /// The file's settings over the defaults; the defaults alone when there
    /// is no file, and when the file does not parse, which is said.
    pub fn load() -> Self {
        let path = std::env::var("ONSEN_MATRIX_CONFIG").map(std::path::PathBuf::from).unwrap_or_else(|_| {
            std::env::var("XDG_CONFIG_HOME")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|_| std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".config"))
                .join("onsen-matrix/config.toml")
        });
        match std::fs::read_to_string(&path) {
            Ok(text) => match toml::from_str(&text) {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("{}: {e}; using the defaults", path.display());
                    Config::default()
                }
            },
            Err(_) => Config::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shipped_config_is_the_defaults() {
        let shipped: Config = toml::from_str(include_str!("../config.toml")).expect("config.toml parses");
        let d = Config::default();
        assert_eq!((shipped.run.fps, shipped.run.limit, shipped.run.then.as_str(), shipped.run.outputs.len()), (d.run.fps, d.run.limit, d.run.then.as_str(), 0));
        assert_eq!((shipped.camera.walk, shipped.camera.rise), (d.camera.walk, d.camera.rise));
        assert_eq!((shipped.rain.droplets, shipped.rain.rate, shipped.rain.near, shipped.rain.far), (d.rain.droplets, d.rain.rate, d.rain.near, d.rain.far));
        assert_eq!((shipped.droplet.fall, shipped.droplet.spawn), (d.droplet.fall, d.droplet.spawn));
        assert_eq!((shipped.glyph.size, shipped.glyph.life, shipped.glyph.tick), (d.glyph.size, d.glyph.life, d.glyph.tick));
        assert_eq!((shipped.media.show, shipped.media.size, shipped.media.margin), (d.media.show, d.media.size, d.media.margin));
        assert_eq!((shipped.media.hold, shipped.media.fade, shipped.media.scan, shipped.media.scan_max), (d.media.hold, d.media.fade, d.media.scan, d.media.scan_max));
        let (s, ds) = (&shipped.spectrum, &d.spectrum);
        assert_eq!((s.show, s.width, s.height, s.rows), (ds.show, ds.width, ds.height, ds.rows));
        assert_eq!((s.brightness, s.duck, s.drift, s.drift_period), (ds.brightness, ds.duck, ds.drift, ds.drift_period));
        assert_eq!((s.layout, s.tilt, s.range), (ds.layout, ds.tilt, ds.range));
        assert_eq!((s.fall, s.fade, s.weight, s.loud, s.breath), (ds.fall, ds.fade, ds.weight, ds.loud, ds.breath));
    }

    #[test]
    fn a_partial_file_keeps_the_rest() {
        let c: Config = toml::from_str("[rain]\ndroplets = 10\n").unwrap();
        assert_eq!(c.rain.droplets, 10);
        assert_eq!(c.rain.far, Config::default().rain.far);
        assert_eq!(c.run.fps, 60);
    }
}
