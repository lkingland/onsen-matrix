// How the spectrum looks. Edit and save: Bevy reloads this file.
//
// One quad, placed in clip space at the band's rectangle at the bottom
// centre of the picture. The fragment shader lays a lattice of square cells
// over it and lights each column of cells up to the music's level at that
// column's frequency, in the rain's own language: the top lit cell is a
// bright head, the cells beneath it fade like a trail, and a peak cap of one
// bright glyph is thrown up above the bar and falls back. Every cell is a
// character of the sutra drawn through the rain's tube look. The lattice
// slides slowly left and right under a frequency axis that stays put, so no
// pixel is always lit.

// The rain's clock, so the band's scanlines and characters keep its time.
import bevy_pbr::render::mesh_view_bindings::globals;
// The atlas, its bindings (0 and 1) and the tube look, shared with the rain.
import super::tube::{tube};

// What drawing needs; matches SpectrumParams in src/spectrum.rs.
struct Params {
  rect: vec4<f32>,  // the band in canvas pixels: left, top, right, bottom (y down)
  ndc: vec4<f32>,   // the same in clip space: left, bottom, right, top (y up)
  bright: f32,      // brightness, presence and the duck, together
  rows: f32,        // cells in a column
  cell: f32,        // a cell's side, in canvas pixels
  offset: f32,      // the lattice's slide, in canvas pixels
  tick: f32,        // seconds between characters, as the rain's fading glyphs
  bands: u32,       // levels in the frame, then as many peaks
  mirror: u32,      // 0 rise (low on the left), 1 mirror (low in the centre)
  slots: u32,       // drops a band
  since: f32,       // seconds since the bars let go, the music having stopped; -1, not
  steady: f32,      // the brightness the bars let go at: as they stood, presence and all
  stride: u32,      // floats a drop slot takes
  drops_at: u32,    // where the drop slots start in the frame
  let_go_at: u32,   // where the bars as they let go start
};

// The frame, as src/spectrum.rs packs it: the levels from 0, the peaks from
// `bands`, the drop slots from `drops_at` (`stride` floats each, `slots` a
// band), the bars as they let go from `let_go_at`. In a drop's slot:
const SLOT_Y: u32 = 0u;        // its height, in rows
const SLOT_OPACITY: u32 = 1u;
const SLOT_READS: u32 = 2u;    // where it reads the text from
const SLOT_BRIGHT: u32 = 3u;
const SLOT_SPEED: u32 = 4u;    // rows a second
const SLOT_START: u32 = 5u;    // the row it started from
const SLOT_WHITE: u32 = 6u;

@group(constants::MATERIAL_BIND_GROUP) @binding(2) var<storage, read> frame: array<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(3) var<storage, read> text: array<u32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(4) var<uniform> params: Params;

// ---------------------------------------------------------------- the look

const HEAD: f32 = 1.3;           // the top lit cell, as bright as a droplet's head
const HEAD_WHITE: f32 = 0.35;    // and pulled toward white as one is
const BODY: f32 = 0.5;           // the cell under the head
const BODY_FLOOR: f32 = 0.08;    // the bottom of a tall bar
const TAIL: f32 = 3.0;           // cells over which the body fades, e-folds
const BOTTOM: f32 = 0.15;        // the opacity of a drop, and the gentle fade's bar, in the bottom row
const GONE: f32 = 2.0;           // rows from the bottom where a bar's body has faded to nothing
const GONE_CURVE: f32 = 2.0;     // how the body fades toward them: 1 evenly, more for a faster fall at the end
const GONE_MIX: f32 = 0.667;     // how far from the gentle fade (to BOTTOM) toward the one to nothing: 0 to 1
const CAP: f32 = 1.4;            // the peak cap
const CAP_WHITE: f32 = 0.6;
const EDGE: f32 = 4.0;           // columns over which the band's ends fade out
const EDGE_LOW: f32 = 0.05;      // the opacity of the outermost whole column, about 15% on screen
const TOP_SOFT: f32 = 0.6;       // cells over which the band's top fades in
const DROP: f32 = 0.9;           // a fresh drop's brightness; overlapping ones add
const DROP_WHITE: f32 = 0.35;    // and how white, going green as it fades
const TRAIL: u32 = 4u;           // cells of trail a drop leaves above it, at most
const TRAIL_BRIGHT: f32 = 0.65;  // a trail cell as the drop left it, of the drop's brightness
const TRAIL_FADE: f32 = 0.6;     // seconds over which a trail cell fades, e-folds
const LIGHT: f32 = 1.5;          // how much a drop passing through a lit cell brightens it: 1 + LIGHT at the full
const LIGHT_WHITE: f32 = 0.3;    // and how much whiter
const SELF_LIGHT: f32 = 0.667;   // a drop's own glow, of its brightness: what the lift above gave it on average
// The bars letting go: src/spectrum.rs keeps them for LET_GO_LIFE seconds,
// which must outlast the fall these four make; change one, check the other.
const LET_GO_SCATTER: f32 = 0.8; // seconds over which a stopped bar's cells let go, each at its own moment
const LET_GO_SPEED: f32 = 1.0;   // rows a second a cell falls as it lets go
const LET_GO_G: f32 = 6.0;       // and its fall's speeding up, rows a second a second
const LET_GO_FADE: f32 = 1.0;    // seconds over which it fades, e-folds
const DROP_SOFT: f32 = 0.15;     // the fraction of a cell over which a lone character's light tapers to its edges

struct Vertex {
  @location(0) position: vec3<f32>,
  @location(1) normal: vec3<f32>,
  @location(2) uv: vec2<f32>,      // the corner's, 0..1 with y down
};

struct VertexOutput {
  @builtin(position) position: vec4<f32>,
  @location(0) uv: vec2<f32>,
};

// The corner's place in clip space. Bevy's depth is reversed and an
// additive material writes none, so any z in (0, 1] draws.
@vertex
fn vertex(v: Vertex) -> VertexOutput {
  var out: VertexOutput;
  let x = mix(params.ndc.x, params.ndc.z, v.uv.x);
  let y = mix(params.ndc.w, params.ndc.y, v.uv.y);
  out.position = vec4<f32>(x, y, 0.5, 1.0);
  out.uv = v.uv;
  return out;
}

fn hash(n: u32) -> u32 {
  var x = n * 747796405u + 2891336453u;
  x = ((x >> ((x >> 28u) + 4u)) ^ x) * 277803737u;
  return (x >> 22u) ^ x;
}

// The level or peak (`base` 0 or `bands`) at `at`, in bands, interpolated
// between the bands either side.
fn curve(base: u32, at: f32) -> f32 {
  let i = u32(floor(at));
  let j = min(i + 1u, params.bands - 1u);
  return mix(frame[base + i], frame[base + j], at - f32(i));
}

// A lone character in a cell, at `uv` in it: the tube look, pulled toward
// white by `white`, its light tapering to the cell's edges so it ends in no
// square.
fn lone(code: u32, uv: vec2<f32>, px: vec2<f32>, white: f32) -> vec3<f32> {
  var c = tube(code, uv, px, globals.time);
  c = mix(c, vec3<f32>(max(max(c.r, c.g), c.b)), white);
  let window = smoothstep(vec2<f32>(0.0), vec2<f32>(DROP_SOFT), uv) * smoothstep(vec2<f32>(0.0), vec2<f32>(DROP_SOFT), 1.0 - uv);
  return c * window.x * window.y;
}

// A body cell's brightness, `row` under a head in `head`: bright under the
// head and dimmer down the body, and fading out toward the bottom of the
// band, so the bar dissolves before it reaches the floor and the drops
// falling through it hold the eye: GONE_MIX of the way from a gentle fade
// (the same factor each row down, to BOTTOM in the bottom row) to one that
// reaches nothing GONE rows above the bottom, easing down by GONE_CURVE.
// Full in the top row. The head and the cap keep their glow wherever they
// are.
fn body(row: f32, head: f32) -> f32 {
  let top_row = params.rows - 1.0;
  let bright = BODY_FLOOR + (BODY - BODY_FLOOR) * exp(-(head - 1.0 - row) / TAIL);
  let gentle = pow(BOTTOM, 1.0 - row / max(top_row, 1.0));
  let rise = clamp((row - GONE + 1.0) / max(top_row - GONE + 1.0, 1.0), 0.0, 1.0);
  return bright * mix(gentle, pow(rise, GONE_CURVE), GONE_MIX);
}

// A body cell's character: each column reads the text upward from a place
// of its own, and reads on every tick, as a fading glyph does.
fn character(column: i32, row: f32) -> u32 {
  let seed = hash(u32(column + 100000));
  let phase = f32(hash(seed) % 1000u) / 1000.0 * params.tick;
  let step = u32(floor((globals.time + phase) / params.tick));
  return text[(seed + u32(row) + step) % arrayLength(&text)];
}

// The largest level or peak across a column's span, `lo` to `hi` along the
// frequency axis (0 to 1): the curve at both edges and every band between.
// A column that covers several bands shows the loudest of them, so a narrow
// peak keeps its height however many columns fit, and holds still as the
// lattice slides.
fn span(base: u32, lo: f32, hi: f32) -> f32 {
  let last = f32(params.bands - 1u);
  let a = clamp(lo, 0.0, 1.0) * last;
  let b = clamp(hi, 0.0, 1.0) * last;
  var v = max(curve(base, a), curve(base, b));
  for (var i = u32(ceil(a)); f32(i) <= b; i++) {
    v = max(v, frame[base + i]);
  }
  return v;
}

// The drops: the characters the peaks leave as they land, falling and
// fading. Each is drawn in the column whose span holds its band's
// centre, at its own height, not on the rows, so they slide down through
// the bars and over each other; light adds, so where they cross they
// glow. They fade toward the bottom as the bars do.
struct Dropped {
  fall: vec3<f32>,
  lit: f32,
}

fn drops(lo: f32, hi: f32, row: f32, up: f32, uv: vec2<f32>, px: vec2<f32>, top_row: f32) -> Dropped {
  let n = arrayLength(&text);
  var lit = 0.0;
  let last = f32(params.bands - 1u);
  let drops = params.drops_at;
  var fall = vec3<f32>(0.0);
  // The bands whose centres the column's span holds, the highest one in the
  // last column.
  for (var b = u32(ceil(lo * last)); b < params.bands && (f32(b) < hi * last || (hi >= 1.0 && b == params.bands - 1u)); b++) {
    for (var k = 0u; k < params.slots; k++) {
      let at = drops + (b * params.slots + k) * params.stride;
      let opacity = frame[at + SLOT_OPACITY];
      if (opacity <= 0.0) {
        continue;
      }
      let y = frame[at + SLOT_Y];
      // It reads the text as it falls: the character at its start where it
      // started, and the next one in each row it reaches.
      let start = frame[at + SLOT_START];
      let reads = u32(frame[at + SLOT_READS]);
      let gain = DROP * frame[at + SLOT_BRIGHT] * opacity;
      // It lights the bar's cell it passes through, by how much it overlaps
      // the cell, as light through a glyph.
      lit += max(1.0 - abs(y - row), 0.0) * frame[at + SLOT_BRIGHT] * opacity;
      let into = up - y;
      if (into >= 0.0 && into < 1.0) {
        let low = pow(BOTTOM, 1.0 - clamp(y / max(top_row, 1.0), 0.0, 1.0));
        // And glows by its own light, as it did when the lift below took the
        // drops too (the look approved), evenly across the character: the
        // lift's average over a fall, SELF_LIGHT of its brightness.
        let glow = min(SELF_LIGHT * frame[at + SLOT_BRIGHT] * opacity, 1.5);
        let white = min(DROP_WHITE * opacity * opacity + frame[at + SLOT_WHITE] * opacity + LIGHT_WHITE * glow, 1.0);
        fall += lone(text[(reads + u32(max(start - y, 0.0))) % n], vec2<f32>(uv.x, 1.0 - into), px, white) * gain * low * (1.0 + LIGHT * glow);
      }
      // Its trail, as a raindrop's: a character in each row it has passed
      // (up to TRAIL of them, none above where it started), set where it
      // was when the drop was there and fading in place from then.
      let speed = frame[at + SLOT_SPEED];
      let ago = row - y;
      if (speed > 0.0 && row <= start && ago >= 1.0 && ago <= f32(TRAIL)) {
        let since = ago / speed;
        let low = pow(BOTTOM, 1.0 - clamp(row / max(top_row, 1.0), 0.0, 1.0));
        let ghost = text[(reads + u32(start - row)) % n];
        fall += lone(ghost, uv, px, 0.0) * gain * TRAIL_BRIGHT * exp(-since / TRAIL_FADE) * low;
      }
    }
  }
  return Dropped(fall, lit);
}

// The bars letting go, the music having stopped: each cell of them as
// they stood lets go at a moment of its own, falls, speeding up, and
// fades, so the band rains away. Cells only fall, so the ones that can
// be here are this row's and those above it.
fn let_go(column: i32, row: f32, up: f32, uv: vec2<f32>, px: vec2<f32>, lo: f32, hi: f32, top_row: f32) -> vec3<f32> {
  var gone = vec3<f32>(0.0);
  if (params.since >= 0.0) {
    let level = span(params.let_go_at, lo, hi) * params.rows;
    let head = min(floor(level), top_row);
    for (var r = row; r <= head; r += 1.0) {
      let wait = f32(hash(u32(column + 100000) * 31u + u32(r)) % 1000u) / 1000.0 * LET_GO_SCATTER;
      let t = max(params.since - wait, 0.0);
      let y = r - LET_GO_SPEED * t - 0.5 * LET_GO_G * t * t;
      let into = up - y;
      if (into < 0.0 || into >= 1.0) {
        continue;
      }
      var b = body(r, head);
      var w = 0.0;
      if (r == head) {
        b = HEAD * min(level - head, 1.0);
        w = HEAD_WHITE;
      }
      let low = pow(BOTTOM, clamp((r - y) / max(top_row, 1.0), 0.0, 1.0));
      gone += lone(character(column, r), vec2<f32>(uv.x, 1.0 - into), px, w) * b * exp(-t / LET_GO_FADE) * low;
    }
  }
  return gone;
}

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
  // Nothing playing, or nothing yet: nothing to draw, and nothing to pay.
  if (params.bright <= 0.0 && params.since < 0.0) {
    discard;
  }
  let px = in.position.xy;
  let width = params.rect.z - params.rect.x;
  let height = params.rect.w - params.rect.y;
  let cell = params.cell;

  // The lattice: which cell this pixel is in, and where in it. Columns
  // slide with the offset; rows count up from the bottom edge.
  let lx = px.x - params.rect.x - params.offset;
  let column = i32(floor(lx / cell));
  let up = (params.rect.w - px.y) / cell;
  let row = floor(up);
  let uv = vec2<f32>(fract(lx / cell), 1.0 - fract(up));

  // The column's span of the frequency axis, from its edges, which the
  // slide carries. Mirrored, low notes are in the centre: a column across
  // the centre reaches down to the lowest band.
  let left = (f32(column) * cell + params.offset) / width;
  let right = left + cell / width;
  var lo = left;
  var hi = right;
  if (params.mirror == 1u) {
    let a = abs(2.0 * left - 1.0);
    let b = abs(2.0 * right - 1.0);
    lo = select(min(a, b), 0.0, left < 0.5 && right > 0.5);
    hi = max(a, b);
  }
  lo = clamp(lo, 0.0, 1.0);
  hi = clamp(hi, 0.0, 1.0);
  let level = span(0u, lo, hi) * params.rows;
  let peak = span(params.bands, lo, hi) * params.rows;

  // How bright this cell is: the head, the body beneath it, the cap above.
  // Full scale (a level of exactly `rows`, where the loudest band rests)
  // keeps its head, and its cap, in the top row.
  let top_row = params.rows - 1.0;
  let head = min(floor(level), top_row);
  var bright = 0.0;
  var white = 0.0;
  // Once the bars have let go, the live ones stand hidden, sinking.
  let standing = params.since < 0.0;
  if (row < head && standing) {
    bright = body(row, head);
  } else if (row == head && standing) {
    // Lit by how much of the cell the level covers, so the bar moves smoothly.
    bright = HEAD * min(level - head, 1.0);
    white = HEAD_WHITE;
  }
  // The head and the cap are the brightest cells and often stand alone
  // above their neighbours, so their glow must not end in the cell's
  // square: it tapers at the edges a neighbour may not continue (the cap's
  // four, the head's top and sides; the body goes on below a head).
  let soft = smoothstep(vec2<f32>(0.0), vec2<f32>(DROP_SOFT), uv) * smoothstep(vec2<f32>(0.0), vec2<f32>(DROP_SOFT), 1.0 - uv);
  if (row == head) {
    bright *= soft.x * smoothstep(0.0, DROP_SOFT, uv.y);
  }
  let cap = min(floor(peak), top_row);
  if (row == cap && cap > head && peak > 0.5) {
    bright = CAP * soft.x * soft.y;
    white = CAP_WHITE;
  }

  var col = vec3<f32>(0.0);
  if (bright > 0.0) {
    col = tube(character(column, row), uv, px, globals.time);
    col = mix(col, vec3<f32>(max(max(col.r, col.g), col.b)), white) * bright;
  }

  let dropped = drops(lo, hi, row, up, uv, px, top_row);
  let fall = dropped.fall;
  let lit = dropped.lit;
  // The bar's cell the drops pass through, lit by them: only the bar's
  // own light, not the drops'.
  if (lit > 0.0 && bright > 0.0) {
    let l = min(lit, 1.5);
    col = mix(col, vec3<f32>(max(max(col.r, col.g), col.b)), min(LIGHT_WHITE * l, 1.0)) * (1.0 + LIGHT * l);
  }
  col += fall;

  let gone = let_go(column, row, up, uv, px, lo, hi, top_row);
  if (all(col + gone <= vec3<f32>(0.0))) {
    discard;
  }
  // The band's ends fade out, a column at a time, so it blends into the
  // rain rather than ending in a ruled line: each column's opacity is set
  // by how far its centre is from the nearer end, full EDGE columns in and
  // falling by the same factor each column out to EDGE_LOW at the outermost
  // whole one. A column the slide carries partly past the end thins on to
  // nothing as it goes, so no character is cut off bright. Heads and caps
  // fade with their columns.
  let centre = (f32(column) + 0.5) * cell + params.offset;
  let inward = min(centre, width - centre) / cell;
  let edges = pow(EDGE_LOW, 1.0 - clamp((inward - 0.5) / EDGE, 0.0, 1.0)) * clamp(inward + 0.5, 0.0, 1.0);
  // And its top fades in.
  let top = smoothstep(0.0, TOP_SOFT * cell, px.y - params.rect.y);

  // Light, additive, alpha 0, as the rain's: nothing here hides anything.
  return vec4<f32>((col * params.bright + gone * params.steady) * edges * top, 0.0);
}
