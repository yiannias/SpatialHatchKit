//! Line-pattern data types (AutoCAD LTYPE model), moved verbatim from `sdb_core`.

use super::provenance::{Fnv, PatternMeta};

/// AutoCAD LTYPE's `A=`/`R=`/`U=` distinction for an embedded `Text`/`Shape`
/// element's rotation, preserved even while unrendered (`docs/linetype.md`
/// §1 D5). All three carry an angle in degrees, same as LTYPE's own field.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum TextRotation {
    /// A fixed world-space angle, ignoring the curve's own direction.
    Absolute(f64),
    /// An offset from the curve's tangent direction at the stamp point —
    /// the common case, and what every source `.lin` file in the starter
    /// set (§2.1) uses.
    Relative(f64),
    /// Like `Relative`, but never renders upside down regardless of which
    /// way the curve runs.
    Upright(f64),
}

/// One element of a pattern's repeating period. Lengths are **paper
/// millimetres** (D1) — the same unit `LineWeight` already uses — not
/// world units and not unitless ratios.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum LinePatternElement {
    /// A drawn run of `length_mm`.
    Dash { length_mm: f64 },
    /// A zero-length drawn point, rendered with a round cap so it reads as
    /// a dot rather than vanishing. Distinct from `Dash { length_mm: 0.0 }`
    /// because DWG's own LTYPE format distinguishes them and because the
    /// renderer treats them differently.
    Dot,
    /// An undrawn gap of `length_mm`.
    Space { length_mm: f64 },
    /// An embedded string (AutoCAD complex linetype, e.g. `GAS----GAS`).
    /// Not rendered until Phase 3b (`docs/linetype.md` §3.5) lands;
    /// `length_mm` reserves its space in the period meanwhile. Typically
    /// `0.0` — a source `.lin` file's own convention is to reserve the
    /// text's space via flanking `Space` elements rather than the text
    /// element itself carrying length (see the 24-file starter set below).
    Text {
        text: String,
        style: String,
        length_mm: f64,
        scale: f64,
        rotation: TextRotation,
        offset_mm: [f64; 2],
    },
    /// An embedded SHX shape. Not a real SHX decode — `sdb_render` stamps a
    /// small built-in vector stand-in per `shape` name (`docs/linetype.md`
    /// §3.6); Autodesk's actual `ltypeshp.shx` glyphs are proprietary and
    /// not present in this repo, and there is no SHX engine to read one
    /// even if it were. `shx_file` still round-trips for DWG/DXF fidelity.
    Shape {
        shape: String,
        shx_file: String,
        length_mm: f64,
        scale: f64,
        rotation: TextRotation,
        offset_mm: [f64; 2],
    },
}

/// The reserved, undeletable pattern name meaning "solid" (D7). Real string
/// constant (not just a convention) so every comparison site — seeding,
/// delete-guard, resolution fallback — reads from one source.
pub const CONTINUOUS_PATTERN_NAME: &str = "Continuous";

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LinePattern {
    pub name: String,
    /// Free-text, round-trips to LTYPE's description field.
    pub description: String,
    pub elements: Vec<LinePatternElement>,
    /// True only for `Continuous`. Blocks Edit/Delete/Rename in the UI and
    /// blocks the CLI's own delete/rename verbs (D7) — enforced by callers
    /// in later phases; this type just carries the flag.
    pub builtin: bool,
    /// Stable id and origin record. Last, with `#[serde(default)]`, because
    /// `.sds` is positional MessagePack: files written before this field
    /// existed decode with an unassigned id and no origin.
    #[serde(default)]
    pub meta: PatternMeta,
}

impl LinePattern {
    pub fn continuous() -> Self {
        LinePattern {
            name: CONTINUOUS_PATTERN_NAME.to_string(),
            description: "Solid line".to_string(),
            elements: Vec::new(),
            builtin: true,
            meta: PatternMeta::default(),
        }
    }
}

fn hash_rotation(h: &mut Fnv, r: &TextRotation) {
    let (t, a) = match r {
        TextRotation::Absolute(a) => (0, *a),
        TextRotation::Relative(a) => (1, *a),
        TextRotation::Upright(a) => (2, *a),
    };
    h.tag(t);
    h.f64(a);
}

impl LinePattern {
    /// A checksum of what the pattern draws: description, elements and the
    /// built-in flag. Not the name (a rename is not an edit) and not `meta`.
    ///
    /// Stored in files, so the algorithm is fixed; see `Fnv`.
    pub fn content_checksum(&self) -> u64 {
        let mut h = Fnv::new();
        h.str(&self.description);
        h.tag(self.builtin as u8);
        h.len(self.elements.len());
        for e in &self.elements {
            match e {
                LinePatternElement::Dash { length_mm } => {
                    h.tag(0);
                    h.f64(*length_mm);
                }
                LinePatternElement::Dot => h.tag(1),
                LinePatternElement::Space { length_mm } => {
                    h.tag(2);
                    h.f64(*length_mm);
                }
                LinePatternElement::Text {
                    text,
                    style,
                    length_mm,
                    scale,
                    rotation,
                    offset_mm,
                } => {
                    h.tag(3);
                    h.str(text);
                    h.str(style);
                    h.f64(*length_mm);
                    h.f64(*scale);
                    hash_rotation(&mut h, rotation);
                    h.f64(offset_mm[0]);
                    h.f64(offset_mm[1]);
                }
                LinePatternElement::Shape {
                    shape,
                    shx_file,
                    length_mm,
                    scale,
                    rotation,
                    offset_mm,
                } => {
                    h.tag(4);
                    h.str(shape);
                    h.str(shx_file);
                    h.f64(*length_mm);
                    h.f64(*scale);
                    hash_rotation(&mut h, rotation);
                    h.f64(offset_mm[0]);
                    h.f64(offset_mm[1]);
                }
            }
        }
        h.finish()
    }
}
