// The tube look, shared by the rain (glyph.wesl) and the spectrum
// (spectrum.wesl): a character drawn from the signed-distance atlas as a
// phosphor on a tube would show it. The glow is the character's light
// scattered and smeared downward; the core is the character sharp. Both sit
// under an aperture grille of red, green and blue stripes and slowly rolling
// scanlines, the light breathing a little. Edit and save: Bevy reloads it,
// and both shaders with it.
//
// This module owns the atlas's bindings, 0 and 1 of the material's group:
// a shader that imports it declares neither.

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var atlas: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(1) var atlas_sampler: sampler;

// ------------------------------------------------------------------- atlas
//
// One signed distance field per character in a grid of cells: 0.5 at the
// glyph's edge, above inside, below outside, the full range spanning
// ATLAS_SPREAD pixels of the cell either side of the edge. Matches src/atlas.rs.

const ATLAS_COLS: u32 = 64u;
const ATLAS_ROWS: u32 = 12u;
const ATLAS_CELL: f32 = 128.0;
const ATLAS_SPREAD: f32 = 20.0;

fn glyph_sdf(code: u32, uv: vec2<f32>) -> f32 {
  let cell = vec2<f32>(f32(code % ATLAS_COLS), f32(code / ATLAS_COLS));
  let inset = 0.5 / ATLAS_CELL;
  let cuv = clamp(uv, vec2<f32>(inset), vec2<f32>(1.0 - inset));
  return textureSample(atlas, atlas_sampler, (cell + cuv) / vec2<f32>(f32(ATLAS_COLS), f32(ATLAS_ROWS))).r;
}

// Crisp coverage, antialiased over one screen pixel.
fn glyph_cover(code: u32, uv: vec2<f32>) -> f32 {
  let d = glyph_sdf(code, uv);
  let aa = 0.7 * fwidth(d);
  return smoothstep(0.5 - aa, 0.5 + aa, d);
}

fn cell_fade(uv: vec2<f32>) -> f32 {
  let e = 0.18;
  return smoothstep(0.0, e, uv.x) * smoothstep(0.0, e, 1.0 - uv.x) * smoothstep(0.0, e, uv.y) * smoothstep(0.0, e, 1.0 - uv.y);
}

fn in_cell(uv: vec2<f32>) -> f32 {
  return step(0.0, uv.x) * step(uv.x, 1.0) * step(0.0, uv.y) * step(uv.y, 1.0);
}

// --------------------------------------------------------------- tube look

const INK: vec3<f32> = vec3<f32>(0.2, 1.0, 0.35);
const STRIPE_PERIOD: f32 = 6.0;  // scanline spacing, in screen pixels
const STRIPE_DEPTH: f32 = 0.55;
const ROLL: f32 = 18.0;          // scanline roll, in pixels per second
const GRILLE_PITCH: f32 = 3.0;   // width of one phosphor stripe, in screen pixels
const GRILLE_FLOOR: f32 = 0.35;
const GRILLE_GAIN: f32 = 1.6;
const BREATHE: f32 = 0.1;
const EDGE_BLUR: f32 = 0.13;
const SCATTER: f32 = 0.8;
const SCATTER_REACH: f32 = 0.3;
const SMEAR: f32 = 0.045;
const SMEAR_GAIN: f32 = 0.9;
const CORE: f32 = 0.85;
const CORE_GRILLE: f32 = 0.5;
const BACK: f32 = 0.7;

fn grille(px: vec2<f32>) -> vec3<f32> {
  let sub = u32(floor(px.x / GRILLE_PITCH)) % 3u;
  var mask = vec3<f32>(GRILLE_FLOOR);
  if (sub == 0u) { mask.r = 1.0; } else if (sub == 1u) { mask.g = 1.0; } else { mask.b = 1.0; }
  return mask * GRILLE_GAIN;
}

fn scanlines(px: vec2<f32>, t: f32) -> f32 {
  let phase = fract((px.y + t * ROLL) / STRIPE_PERIOD);
  let line = 0.5 + 0.5 * cos(phase * 6.2831853);
  return 1.0 - STRIPE_DEPTH * (1.0 - line);
}

fn glow(code: u32, uv: vec2<f32>) -> f32 {
  let d = glyph_sdf(code, uv);
  let smear = max(d, SMEAR_GAIN * glyph_sdf(code, uv - vec2<f32>(0.0, SMEAR)));
  let body = smoothstep(0.5 - EDGE_BLUR, 0.5 + EDGE_BLUR, smear);
  let halo = SCATTER * exp(-max(0.5 - smear, 0.0) / SCATTER_REACH * 3.0) * (1.0 - body) * smoothstep(0.0, 0.2, smear);
  return (body + halo) * cell_fade(uv);
}

fn tube(code: u32, uv: vec2<f32>, px: vec2<f32>, t: f32) -> vec3<f32> {
  let breathe = 1.0 - BREATHE + BREATHE * sin(t * 9.0) * sin(t * 2.3);
  let back = BACK * INK * glow(code, uv) * grille(px) * breathe;
  let front = CORE * INK * glyph_cover(code, uv) * mix(vec3<f32>(1.0), grille(px), CORE_GRILLE);
  return min((back + front) * scanlines(px, t), vec3<f32>(1.0)) * in_cell(uv);
}
