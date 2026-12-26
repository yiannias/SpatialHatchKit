//! Fine patterns (AutoCAD `acad.pat` numbers read as millimetres) must return
//! promptly: `Ok` or `Err`, never a long search.

use super::*;
use std::time::{Duration, Instant};

/// The first family of a `.pat` text, parsed by the real importer.
fn pat_def(family_lines: &[&str]) -> FillPatternDef {
    let mut text = String::from("*TEST\n");
    for line in family_lines {
        text.push_str(line);
        text.push('\n');
    }
    crate::model::editor::parse_pat_text(&text)
        .patterns
        .into_iter()
        .next()
        .expect("one pattern")
        .def
}

/// Runs the import and checks it returned. Prints the wall time so the
/// before and after numbers can be read from the test output.
fn assert_returns_promptly(label: &str, def: &FillPatternDef) {
    let started = Instant::now();
    let result = tile_from_fill_pattern_def_with_notes(def);
    let elapsed = started.elapsed();
    println!("{label}: {elapsed:?} -> {:?}", result.as_ref().map(|_| "Ok").map_err(|e| *e));
    assert!(
        elapsed < Duration::from_secs(20),
        "{label} took {elapsed:?}, too long for a fine pattern"
    );
}

#[test]
fn fine_ansi31_returns_promptly() {
    assert_returns_promptly("ANSI31", &pat_def(&["45, 0,0, 0,0.125"]));
}

#[test]
fn fine_dots_return_promptly() {
    assert_returns_promptly("DOTS", &pat_def(&["0, 0,0, 0,0.0625, 0,-0.0625"]));
}

#[test]
fn fine_net_returns_promptly() {
    assert_returns_promptly("NET", &pat_def(&["0, 0,0, 0,0.1875", "90, 0,0, 0,0.1875"]));
}

#[test]
fn fine_ansi37_returns_promptly() {
    assert_returns_promptly("ANSI37", &pat_def(&["45, 0,0, 0,0.125", "135, 0,0, 0,0.125"]));
}

/// The 6 decimal rounded pass of ANSI31 would check about 11 million pairs.
/// It is refused as too large, deterministically, rather than searched.
#[test]
fn rounded_pass_over_the_pair_budget_is_refused_as_too_large() {
    let def = pat_def(&["45, 0,0, 0,0.125"]);
    let fams = families(&def).expect("one family");
    let six_decimals = Repeat::Rounded(ROUNDING_SAFETY_FACTOR * 0.5e-6 * 25.4);
    assert_eq!(
        candidate_tiles(&fams, six_decimals).err(),
        Some(CopyTileError::TooLarge)
    );
}
