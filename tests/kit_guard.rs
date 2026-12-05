//! The kit's own guard scan (SDB TASK-488 step 2). SDB's every-window guards
//! scan only the apps, so a private copy inside a kit went unseen. This test
//! scans the hatch kit's own live code with the same rules as SDB and
//! SpatialUiKit (`SpatialUiKit/tests/kit_guard.rs`): the Pattern Editor is a
//! window like any other.
//!
//! Each rule counts uses per file. A file with uses must be in that rule's
//! allow list with exactly that count: a new use fails, and a fix fails too
//! until the entry is lowered, so the lists only shrink. "stays" marks the
//! rule's owner or a use the rule allows; anything else names its step or
//! says "follow-up" (no move-order step yet).

use std::path::{Path, PathBuf};

type Allowed = (&'static str, usize, &'static str);

struct Rule {
    name: &'static str,
    use_instead: &'static str,
    needles: &'static [&'static str],
    allowed: &'static [Allowed],
}

const FOLLOW_UP_HOVER: &str =
    "follow-up: hover text that skips the app-wide tooltip switch; use `spatial_ui_kit::tooltips`";

const RULES: &[Rule] = &[
    Rule {
        name: "layer",
        use_instead: "`spatial_ui_kit::layers::Layer`",
        needles: &[concat!("egui::Order", "::")],
        allowed: &[(
            "ui/editor.rs",
            1,
            "follow-up: picks its own egui order; name a `layers::Layer` once this kit pins a              SpatialUiKit that has `layers`",
        )],
    },
    Rule {
        name: "hover",
        use_instead: "`spatial_ui_kit::tooltips::ResponseTooltipExt`",
        needles: &[
            concat!(".on_hover", "_text("),
            concat!(".on_disabled", "_hover_text("),
            concat!(".on_hover", "_text_at_pointer("),
            concat!(".on_hover", "_ui("),
            concat!(".on_disabled", "_hover_ui("),
        ],
        allowed: &[
            ("ui/editor.rs", 3, FOLLOW_UP_HOVER),
            ("ui/host.rs", 1, FOLLOW_UP_HOVER),
            ("ui/list.rs", 1, FOLLOW_UP_HOVER),
        ],
    },
    Rule {
        name: "dropdown",
        use_instead: "`spatial_ui_kit::dropdown::Dropdown`",
        needles: &[
            concat!("ComboBox", "::from_"),
            concat!("ComboBox", "::new("),
            concat!("popup_below", "_widget("),
        ],
        allowed: &[],
    },
    Rule {
        name: "checkbox",
        use_instead: "`spatial_ui_kit::off_on_switch::knob_switch` for a setting",
        needles: &[concat!(".check", "box("), concat!("Checkbox", "::new(")],
        allowed: &[
            ("ui/editor.rs", 1, "stays: a don't-show-again tick"),
            (
                "ui/list.rs",
                1,
                "stays: a do-this-for-the-rest tick in the import prompt",
            ),
        ],
    },
    Rule {
        name: "on/off painter",
        use_instead: "`spatial_ui_kit::off_on_switch`",
        needles: &[
            concat!("fn", "paint_toggle"),
            concat!("fn", "toggle_switch"),
            concat!("fn", "position_switch("),
        ],
        allowed: &[],
    },
    Rule {
        name: "tree branch",
        use_instead: "`spatial_ui_kit::tree_branches`",
        needles: &[
            concat!("fn", "elbow_points("),
            concat!("fn", "paint_elbow("),
            concat!("FRAC_PI_2*kasf32", "/4.0"),
            concat!("fn", "paint_guides("),
        ],
        allowed: &[],
    },
    Rule {
        name: "view switch",
        use_instead: "`spatial_ui_kit::style_list::view_mode_switch` (or `view_mode_switch_at`)",
        needles: &[
            concat!("fn", "two_position_toggle("),
            concat!("fn", "draw_folder_tabs("),
            concat!("fn", "view_mode_dropdown("),
            concat!("fn", "paint_view_mode_glyph("),
            concat!("\"List\",", "\"Thumbnails\""),
            concat!("\"Thumbnail", "\","),
            concat!("\"Thumbnails", "\")"),
        ],
        allowed: &[],
    },
    Rule {
        name: "footer",
        use_instead: "the shared footer (`spatial_ui_kit::style_list` footer)",
        needles: &[
            concat!("Ctrl+/-or", "Ctrl+wheel"),
            concat!("button(\"", "Apply\")"),
            concat!("button(\"", "Close\")"),
            concat!("Button::new(\"", "Apply\")"),
            concat!("Button::new(\"", "Close\")"),
        ],
        allowed: &[],
    },
];

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("src is readable").flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// The source without `#[cfg(test)]` items and `//` comments, whitespace
/// removed so a call split over lines matches a one-line needle.
fn live_compact(text: &str) -> String {
    let mut out = String::new();
    let mut skipping = false;
    let mut depth = 0_i32;
    let mut opened = false;
    for line in text.lines() {
        if !skipping && line.trim_start().starts_with("#[cfg(test)]") {
            skipping = true;
            depth = 0;
            opened = false;
            continue;
        }
        if skipping {
            for ch in line.chars() {
                match ch {
                    '{' => {
                        depth += 1;
                        opened = true;
                    }
                    '}' => depth -= 1,
                    _ => {}
                }
            }
            if (opened && depth <= 0) || (!opened && line.trim_end().ends_with(';')) {
                skipping = false;
            }
            continue;
        }
        let code = match line.find("//") {
            Some(at) if line[..at].matches('"').count() % 2 == 0 => &line[..at],
            _ => line,
        };
        out.extend(code.chars().filter(|ch| !ch.is_whitespace()));
    }
    out
}

/// (path under `src/`, compact live code) for every kit source file.
fn kit_files() -> Vec<(String, String)> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    assert!(files.len() > 5, "the scan found only {} files", files.len());
    files.sort();
    files
        .into_iter()
        .map(|path| {
            let name = path
                .strip_prefix(&src)
                .expect("under src/")
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/");
            let text = std::fs::read_to_string(&path).expect("source is UTF-8");
            (name, live_compact(&text))
        })
        .collect()
}

#[test]
fn no_kit_part_builds_a_private_copy_of_another() {
    let files = kit_files();
    let mut problems = Vec::new();
    for rule in RULES {
        let found: Vec<(&str, usize)> = files
            .iter()
            .map(|(name, code)| {
                let uses = rule.needles.iter().map(|n| code.matches(n).count()).sum();
                (name.as_str(), uses)
            })
            .filter(|(_, uses)| *uses > 0)
            .collect();
        for (name, uses) in &found {
            let kept = rule
                .allowed
                .iter()
                .find(|(file, _, _)| file == name)
                .map_or(0, |(_, count, _)| *count);
            if *uses > kept {
                problems.push(format!(
                    "{}: {name} has {uses}, {kept} allowed (new breach; use {})",
                    rule.name, rule.use_instead
                ));
            }
        }
        for (file, count, why) in rule.allowed {
            let uses = found
                .iter()
                .find(|(name, _)| name == file)
                .map_or(0, |(_, uses)| *uses);
            if uses < *count {
                problems.push(format!(
                    "{}: {file} now has {uses}, allow list says {count} ({why}); lower the entry",
                    rule.name
                ));
            }
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}
