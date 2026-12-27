//! The pattern catalog: the entries a hatch-pattern list shows, the lookup and
//! naming rules every host applies to them, and the choice a host makes when an
//! imported pattern's name is already taken.
//!
//! WHY a trait rather than a concrete type: each app keeps its pattern library
//! in its own storage (a drawing document for one, a plug-in cache for another).
//! The naming rules must still behave identically in all of them, so they live
//! here as defaults and a host supplies only [`PatternCatalog::patterns`].

use super::editor::PatternTile;
use super::fill::FillPatternDef;
use super::provenance::{Fnv, PatternMeta};

/// One pattern in a catalog, with its name and definition.
#[derive(Clone, Debug, PartialEq)]
pub struct FillPatternDefData {
    /// The name the list shows and fills refer to. Unique within a catalog,
    /// compared case-insensitively.
    pub name: String,
    /// The hatch lines this pattern draws.
    pub def: FillPatternDef,
    /// Original editable tile, retained alongside its compiled hatch families.
    pub source_tile: Option<PatternTile>,
    /// This entry is a solid fill, not a set of hatch lines.
    ///
    /// WHY a flag rather than a `Solid` variant: solid fills already exist and
    /// render properly, but as a property of a fill *layer*. A pattern list has
    /// to be able to show "Solid" beside the hatches (AutoCAD's SOLID hatch
    /// convention), so a catalog entry must be able to say "I am solid, ignore
    /// my lines". The alternative, faking it with dense chords, exports to PAT as
    /// lines and still takes a lineweight, which is wrong in three places at once.
    ///
    /// Invariants for a solid entry, relied on by renderers and editors:
    /// `source_tile` is `None` (there is no tile to draw), `def.lines` is empty,
    /// and the colour comes from the layer referencing the entry, not from
    /// here. Stored tiles or stray lines on a solid entry are ignored, not
    /// trusted.
    pub solid: bool,
    /// Stable id and origin record. Last, like every field added after the
    /// first release (the hosts store this positionally).
    pub meta: PatternMeta,
}

/// A read-only pattern entry supplied by a host's pattern library.
#[derive(Clone, Debug, PartialEq)]
pub struct LibraryPattern {
    /// The pattern name and hatch definition.
    pub data: FillPatternDefData,
    /// A person-facing title.
    pub title: String,
    /// The pattern's physical size.
    pub size: String,
    /// A short description of the pattern.
    pub note: String,
    /// A word describing the pattern's scale, or an empty string.
    pub scale: String,
}

/// A named library folder, which may contain nested folders and patterns.
#[derive(Clone, Debug, PartialEq)]
pub struct LibraryFolder {
    /// The folder name.
    pub name: String,
    /// Child folders.
    pub folders: Vec<LibraryFolder>,
    /// Patterns directly in this folder.
    pub patterns: Vec<LibraryPattern>,
}

/// One host-provided section of the pattern library.
#[derive(Default)]
pub struct LibrarySection<'a> {
    /// A unique ID that stays the same when the heading or position changes.
    pub id: String,
    /// The title to display for the section.
    pub heading: &'a str,
    /// Patterns and folders to display. The root's own name is hidden.
    /// The root's `name` identifies the folder: the host should make it unique
    /// (for example, the full path). The view keeps its selection and any
    /// pending save while the name stays the same, even if the contents change.
    /// A different name, or a missing root, resets the section.
    pub root: Option<&'a LibraryFolder>,
    /// An optional status line below the heading.
    pub message: Option<&'a str>,
    /// Whether My Patterns entries can be copied into this library.
    pub can_copy_into: bool,
    /// Whether the heading can be renamed in place.
    pub can_rename: bool,
    /// Whether the library can be removed from the list.
    pub can_remove: bool,
}

impl FillPatternDefData {
    /// A checksum of what the pattern draws: its hatch lines and the solid
    /// flag. Not the name (a rename is not an edit), not the editable source
    /// tile (the lines are what is drawn) and not `meta`.
    ///
    /// Stored in files, so the algorithm is fixed; see `Fnv`.
    pub fn content_checksum(&self) -> u64 {
        let mut h = Fnv::new();
        h.tag(self.solid as u8);
        h.len(self.def.lines.len());
        for l in &self.def.lines {
            h.f64(l.angle);
            h.f64(l.origin.x());
            h.f64(l.origin.y());
            h.f64(l.offset.x());
            h.f64(l.offset.y());
            h.len(l.dash_lengths.len());
            for d in &l.dash_lengths {
                h.f64(*d);
            }
        }
        h.finish()
    }

    /// Whether this entry renders as an unbroken fill rather than hatch lines.
    /// Reads the flag only; the invariants above are enforced where entries are
    /// built, not re-derived on every read.
    pub fn is_solid(&self) -> bool {
        self.solid
    }
}

/// What to do with an imported pattern whose name is already in the catalog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportChoice {
    /// Overwrite the existing pattern's definition, keeping its name, so every
    /// reference to that name keeps working.
    Replace,
    /// Add the imported pattern under a free numbered name. The default for a
    /// name that does not clash, where it simply adds.
    KeepBoth,
    /// Leave the file's pattern out.
    Skip,
}

/// A set of hatch patterns a list can show and a name can be checked against.
///
/// Only [`patterns`](Self::patterns) is required. The other methods have the
/// shared behaviour; a host overrides one only when its storage needs to (for
/// example, a built-in entry that exists whether or not it is stored).
pub trait PatternCatalog {
    /// Every entry, in the order the list shows them.
    fn patterns(&self) -> &[FillPatternDefData];

    /// The patterns of the open drawing, for a host that keeps them apart from
    /// the person's own. The list then shows two sections: these, to look at
    /// and copy, and [`patterns`](Self::patterns), to edit. `None`, the
    /// default, shows the one list. A pattern may be in both.
    fn drawing_patterns(&self) -> Option<&[FillPatternDefData]> {
        None
    }

    /// The optional, read-only pattern library shown by hosts that opt in.
    fn library(&self) -> Option<&[LibraryFolder]> {
        None
    }

    /// Named library sections in display order. With `Some`, these sections
    /// replace [`Self::library`].
    fn library_sections(&self) -> Option<Vec<LibrarySection<'_>>> {
        None
    }

    /// Finds an entry by name. Case-insensitive, matching AutoCAD, so a `.pat`
    /// file's `ansi31` finds `ANSI31`.
    fn find(&self, name: &str) -> Option<&FillPatternDefData> {
        self.patterns()
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(name))
    }

    /// Whether `name` belongs to the host and may not be used by a new or
    /// renamed entry, or overwritten by an import. Nothing is reserved unless
    /// the host says so.
    fn is_reserved(&self, _name: &str) -> bool {
        false
    }

    /// First free name starting from `base`: `base`, then `base 2`, `base 3`...
    /// A name is free when it is not reserved, and no entry and none of the
    /// open drawing's patterns has it, ignoring case.
    fn unique_name(&self, base: &str) -> String {
        let free = |candidate: &str| {
            !self.is_reserved(candidate)
                && !self
                    .patterns()
                    .iter()
                    .chain(self.drawing_patterns().unwrap_or_default())
                    .any(|p| p.name.eq_ignore_ascii_case(candidate))
        };
        if free(base) {
            return base.to_string();
        }
        (2..)
            .map(|n| format!("{base} {n}"))
            .find(|candidate| free(candidate))
            .expect("an unused numbered name always exists")
    }

    /// A free name for an editable copy of `original`, e.g. "ANSI31 copy".
    fn unique_copy_name(&self, original: &str) -> String {
        self.unique_name(&format!("{original} copy"))
    }
}

/// A catalog backed by a plain list, for tests of code written against
/// [`PatternCatalog`]. Implements only the required method, so it also shows
/// the shared defaults at work.
#[cfg(test)]
pub(crate) struct VecCatalog(pub Vec<FillPatternDefData>);

#[cfg(test)]
impl PatternCatalog for VecCatalog {
    fn patterns(&self) -> &[FillPatternDefData] {
        &self.0
    }
}

#[cfg(test)]
pub(crate) fn entry(name: &str) -> FillPatternDefData {
    FillPatternDefData {
        name: name.into(),
        def: FillPatternDef { lines: Vec::new() },
        source_tile: None,
        solid: false,
        meta: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_without_shared_folder_support_defaults_to_none() {
        assert!(VecCatalog(vec![]).library_sections().is_none());
    }

    #[test]
    fn find_is_case_insensitive() {
        let catalog = VecCatalog(vec![entry("ANSI31")]);
        assert_eq!(catalog.find("ansi31").unwrap().name, "ANSI31");
        assert!(catalog.find("ANSI32").is_none());
    }

    #[test]
    fn unique_name_skips_taken_case_insensitively() {
        let catalog = VecCatalog(vec![entry("New Pattern"), entry("new pattern 2")]);
        assert_eq!(catalog.unique_name("New Pattern"), "New Pattern 3");
        assert_eq!(catalog.unique_name("Brick"), "Brick");
    }

    #[test]
    fn unique_copy_name_numbers_taken_copies() {
        let catalog = VecCatalog(vec![entry("Steel copy")]);
        assert_eq!(catalog.unique_copy_name("Steel"), "Steel copy 2");
        assert_eq!(catalog.unique_copy_name("Brick"), "Brick copy");
    }

    #[test]
    fn reserved_names_are_not_free() {
        struct Reserving;
        impl PatternCatalog for Reserving {
            fn patterns(&self) -> &[FillPatternDefData] {
                &[]
            }
            fn is_reserved(&self, name: &str) -> bool {
                name.eq_ignore_ascii_case("Built In")
            }
        }
        assert_eq!(Reserving.unique_name("Built In"), "Built In 2");
    }
}
