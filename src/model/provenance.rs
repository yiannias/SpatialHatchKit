//! Stable ids and origin records for patterns.
//!
//! A pattern's name is a label the user can change, so two files can disagree
//! about what "ANSI31" means and one file can rename it freely. The id is what
//! stays put: it is assigned once and survives renames, so a load can tell
//! "the same pattern, renamed" from "a different pattern that happens to share
//! a name". The origin record says where a loaded pattern came from and what
//! its content looked like at that moment.
//!
//! WHY no uuid dependency: the kit stays model-only and dependency-light, and
//! every host already has its own way to make a random 128-bit value. The id is
//! two `u64` halves, which is also a plain positional array in `.sds`.
//!
//! These types are stored in positional MessagePack: new fields go last with
//! `#[serde(default)]`, enums keep serde's default tagging.

use serde::{Deserialize, Serialize};

/// A stable 128-bit id. All zeros means "not assigned yet".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StableId(pub u64, pub u64);

impl StableId {
    /// The "not assigned" value.
    pub const NIL: StableId = StableId(0, 0);

    /// Builds an id from a host's 128-bit value (for example a UUID's bytes).
    pub fn from_u128(v: u128) -> Self {
        StableId((v >> 64) as u64, v as u64)
    }

    /// The same value as one `u128`.
    pub fn as_u128(self) -> u128 {
        ((self.0 as u128) << 64) | self.1 as u128
    }

    /// Whether no id has been assigned.
    pub fn is_nil(self) -> bool {
        self == Self::NIL
    }
}

/// Where a library file was found when something was loaded from it.
///
/// Only `library_id` is trusted; the rest are hints for finding the file again.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibrarySource {
    /// The library file's own id, which survives moving or renaming the file.
    pub library_id: StableId,
    /// The named library root on this machine (never a drive letter).
    pub root_name: String,
    /// Path below that root.
    pub relative_path: String,
    /// The absolute path last seen. A hint only.
    pub path_hint: String,
}

/// What a loaded pattern remembers about its source.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DefinitionOrigin {
    /// The library it was loaded from.
    pub imported_from: LibrarySource,
    /// The content checksum at load time (see `content_checksum`). Comparing it
    /// with a fresh checksum says whether the pattern was edited here since.
    pub checksum: u64,
    /// The load date, as `YYYY-MM-DD`.
    pub imported_on: String,
}

/// The id and origin a pattern carries. One field on the pattern, so adding to
/// this later does not touch every place a pattern is built.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatternMeta {
    /// Assigned once, survives renames. [`StableId::NIL`] until a host sets it.
    pub id: StableId,
    /// Set when the pattern was loaded from a library.
    pub origin: Option<DefinitionOrigin>,
}

/// A small, stable 64-bit FNV-1a hasher for content checksums.
///
/// WHY hand-rolled: the checksum is stored in files, so it must give the same
/// answer in every build and on every machine. `std`'s hashers make no such
/// promise.
pub(crate) struct Fnv(u64);

impl Fnv {
    pub(crate) fn new() -> Self {
        Fnv(0xcbf2_9ce4_8422_2325)
    }

    pub(crate) fn bytes(&mut self, b: &[u8]) {
        for &x in b {
            self.0 ^= x as u64;
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    pub(crate) fn tag(&mut self, t: u8) {
        self.bytes(&[t]);
    }

    /// Hashes a float by value, treating `-0.0` and `0.0` as the same number.
    pub(crate) fn f64(&mut self, v: f64) {
        let v = if v == 0.0 { 0.0 } else { v };
        self.bytes(&v.to_bits().to_le_bytes());
    }

    pub(crate) fn str(&mut self, s: &str) {
        self.bytes(&(s.len() as u64).to_le_bytes());
        self.bytes(s.as_bytes());
    }

    pub(crate) fn len(&mut self, n: usize) {
        self.bytes(&(n as u64).to_le_bytes());
    }

    pub(crate) fn finish(&self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_round_trips_through_u128() {
        let v = 0x0123_4567_89ab_cdef_fedc_ba98_7654_3210u128;
        assert_eq!(StableId::from_u128(v).as_u128(), v);
        assert!(StableId::NIL.is_nil());
        assert!(!StableId::from_u128(1).is_nil());
    }

    #[test]
    fn fnv_is_stable() {
        let mut h = Fnv::new();
        h.str("abc");
        // Pinned: a change here means stored checksums would stop matching.
        assert_eq!(h.finish(), 0xc11a_b6d2_519b_c2b2);
    }

    fn line_pattern() -> crate::model::line_pattern::LinePattern {
        use crate::model::line_pattern::{LinePattern, LinePatternElement};
        LinePattern {
            name: "Dashed".into(),
            description: "dashes".into(),
            elements: vec![
                LinePatternElement::Dash { length_mm: 3.0 },
                LinePatternElement::Space { length_mm: 1.5 },
            ],
            builtin: false,
            meta: PatternMeta::default(),
        }
    }

    #[test]
    fn line_pattern_meta_survives_positional_round_trip() {
        let mut lp = line_pattern();
        lp.meta = PatternMeta {
            id: StableId::from_u128(0xabcdef),
            origin: Some(DefinitionOrigin {
                imported_from: LibrarySource {
                    library_id: StableId::from_u128(7),
                    root_name: "Office".into(),
                    relative_path: "std/Office.library.sds".into(),
                    path_hint: "D:/lib/Office.library.sds".into(),
                },
                checksum: lp.content_checksum(),
                imported_on: "2026-10-31".into(),
            }),
        };
        let bytes = rmp_serde::to_vec(&lp).unwrap();
        let back: crate::model::line_pattern::LinePattern = rmp_serde::from_slice(&bytes).unwrap();
        assert_eq!(back, lp);
    }

    #[test]
    fn line_pattern_from_before_meta_loads_with_no_id_or_origin() {
        // The shape a file had before `meta` existed: four fields, positional.
        #[derive(Serialize)]
        struct OldLinePattern {
            name: String,
            description: String,
            elements: Vec<crate::model::line_pattern::LinePatternElement>,
            builtin: bool,
        }
        let lp = line_pattern();
        let old = OldLinePattern {
            name: lp.name.clone(),
            description: lp.description.clone(),
            elements: lp.elements.clone(),
            builtin: lp.builtin,
        };
        let bytes = rmp_serde::to_vec(&old).unwrap();
        let back: crate::model::line_pattern::LinePattern = rmp_serde::from_slice(&bytes).unwrap();
        assert_eq!(back, lp);
        assert!(back.meta.id.is_nil());
        assert!(back.meta.origin.is_none());
    }

    #[test]
    fn line_pattern_checksum_ignores_name_and_meta_but_not_content() {
        let a = line_pattern();
        let mut renamed = a.clone();
        renamed.name = "Other name".into();
        renamed.meta.id = StableId::from_u128(5);
        assert_eq!(a.content_checksum(), renamed.content_checksum());

        let mut edited = a.clone();
        edited.elements[0] =
            crate::model::line_pattern::LinePatternElement::Dash { length_mm: 3.5 };
        assert_ne!(a.content_checksum(), edited.content_checksum());
    }

    #[test]
    fn fill_pattern_checksum_ignores_name_and_meta_but_not_content() {
        use crate::model::Coordinate;
        use crate::model::catalog::FillPatternDefData;
        use crate::model::fill::{FillPatternDef, FillPatternLine};
        let make = |name: &str, angle: f64| FillPatternDefData {
            name: name.into(),
            def: FillPatternDef {
                lines: vec![FillPatternLine {
                    angle,
                    origin: Coordinate::new(0.0, 0.0),
                    offset: Coordinate::new(0.0, 2.0),
                    dash_lengths: vec![],
                }],
            },
            source_tile: None,
            solid: false,
            meta: PatternMeta::default(),
        };
        let a = make("ANSI31", 0.78);
        let mut b = make("Renamed", 0.78);
        b.meta.id = StableId::from_u128(9);
        assert_eq!(a.content_checksum(), b.content_checksum());
        assert_ne!(
            a.content_checksum(),
            make("ANSI31", 0.79).content_checksum()
        );
        // -0.0 and 0.0 are the same number to a user.
        assert_eq!(
            make("x", 0.0).content_checksum(),
            make("x", -0.0).content_checksum()
        );
    }
}
