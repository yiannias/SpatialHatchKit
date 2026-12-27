//! The decisions behind a hatch-pattern list: the unapplied-changes prompt
//! ([`SwitchGuard`]), the import name-clash prompt ([`ImportSession`]), and the
//! names offered to a new draft.
//!
//! These are plain structs with no UI toolkit in them, so the rules are tested
//! without a window. A host feeds them clicks and draws whatever they report.

use crate::model::catalog::{ImportChoice, PatternCatalog};
use crate::model::editor::ParsedPattern;

// ---------------------------------------------------------------------------
// Switch guard: "unapplied changes" prompt
// ---------------------------------------------------------------------------

/// Where a list action wants the editor to go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SwitchTarget {
    /// Load this catalog pattern.
    Existing(String),
    /// A blank square tile under a fresh name.
    New,
    /// An editable copy of this catalog pattern under a fresh name.
    Copy(String),
    /// The person's own copy of this pattern of the open drawing.
    SaveCopy(String),
    /// Close the editor window.
    Close,
}

/// The user's answer to the unapplied-changes prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchChoice {
    /// Apply the draft first, then switch if the apply worked.
    Apply,
    /// Drop the draft and switch.
    Discard,
    /// Keep the draft and stay where we are.
    Cancel,
}

/// What the caller must do after [`SwitchGuard::choose`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuardStep {
    /// Nothing; the prompt closed.
    Idle,
    /// Send the editor's Apply, then call [`SwitchGuard::apply_finished`].
    StartApply,
    /// Drop the draft and go.
    Go(SwitchTarget),
}

/// Never switches away from unapplied edits without asking, and never applies
/// without being told to.
///
/// Apply is asynchronous (the app commits it and answers later), so choosing it
/// does not switch: the guard waits in `awaiting_apply` until the app's answer
/// arrives, switches if the apply worked, and stays put if it did not -- the
/// editor then shows the apply's own error and the user's edits are intact.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SwitchGuard {
    pending: Option<(SwitchTarget, bool)>,
}

impl SwitchGuard {
    /// A list action asks to go to `target`. `Some` means go now; `None` means
    /// either the prompt is now open (the draft is `dirty`) or one already was.
    pub fn request(&mut self, target: SwitchTarget, dirty: bool) -> Option<SwitchTarget> {
        if self.pending.is_some() {
            return None;
        }
        if dirty {
            self.pending = Some((target, false));
            None
        } else {
            Some(target)
        }
    }

    /// The target the open prompt is asking about.
    pub fn asking(&self) -> Option<&SwitchTarget> {
        self.pending
            .as_ref()
            .filter(|(_, awaiting)| !awaiting)
            .map(|(target, _)| target)
    }

    /// The pending switch, including one waiting for Apply to finish.
    #[cfg(feature = "ui")]
    pub(crate) fn target(&self) -> Option<&SwitchTarget> {
        self.pending.as_ref().map(|(target, _)| target)
    }

    /// Whether Apply was chosen and its answer has not come back yet.
    pub fn awaiting_apply(&self) -> bool {
        self.pending.as_ref().is_some_and(|(_, awaiting)| *awaiting)
    }

    /// Answers the open prompt.
    pub fn choose(&mut self, choice: SwitchChoice) -> GuardStep {
        let Some((target, awaiting)) = self.pending.take() else {
            return GuardStep::Idle;
        };
        if awaiting {
            // Already applying; a stray choice must not cancel that.
            self.pending = Some((target, true));
            return GuardStep::Idle;
        }
        match choice {
            SwitchChoice::Apply => {
                self.pending = Some((target, true));
                GuardStep::StartApply
            }
            SwitchChoice::Discard => GuardStep::Go(target),
            SwitchChoice::Cancel => GuardStep::Idle,
        }
    }

    /// The app answered the Apply this guard started. Returns where to go if
    /// it worked; on failure the switch is cancelled and `None` comes back.
    pub fn apply_finished(&mut self, succeeded: bool) -> Option<SwitchTarget> {
        if !self.awaiting_apply() {
            return None;
        }
        let (target, _) = self.pending.take()?;
        succeeded.then_some(target)
    }
}

// ---------------------------------------------------------------------------
// Import session: name-clash prompt
// ---------------------------------------------------------------------------

/// Whether `name` would clash with an entry already in `catalog`, or with a
/// name the host reserves. Case-insensitive, like every name lookup here.
fn name_clashes(catalog: &dyn PatternCatalog, name: &str) -> bool {
    catalog.is_reserved(name)
        || catalog
            .patterns()
            .iter()
            .any(|p| p.name.eq_ignore_ascii_case(name))
}

/// A `.pat` file being imported, with one decision per clashing name.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportSession {
    items: Vec<ParsedPattern>,
    /// `None` = a clash still to be decided. Names that do not clash default to
    /// `KeepBoth`, which for them just means "add".
    choices: Vec<Option<ImportChoice>>,
    /// Lines of the file that could not be read.
    pub warning_count: usize,
}

impl ImportSession {
    /// Starts a session for `items`, deciding every name that does not clash
    /// up front. `warning_count` is passed through for the caller to report.
    pub fn new(
        items: Vec<ParsedPattern>,
        warning_count: usize,
        catalog: &dyn PatternCatalog,
    ) -> Self {
        let choices = items
            .iter()
            .map(|p| {
                if name_clashes(catalog, &p.name) {
                    None
                } else {
                    Some(ImportChoice::KeepBoth)
                }
            })
            .collect();
        Self {
            items,
            choices,
            warning_count,
        }
    }

    /// The first clashing pattern with no decision yet, and how many are left.
    pub fn pending(&self) -> Option<(&ParsedPattern, usize)> {
        let left = self.choices.iter().filter(|c| c.is_none()).count();
        self.choices
            .iter()
            .position(|c| c.is_none())
            .map(|i| (&self.items[i], left))
    }

    /// The names of every clashing pattern still awaiting a decision, in file
    /// order. The first is the one [`pending`](Self::pending) asks about.
    pub fn pending_names(&self) -> Vec<&str> {
        self.items
            .iter()
            .zip(&self.choices)
            .filter(|(_, choice)| choice.is_none())
            .map(|(item, _)| item.name.as_str())
            .collect()
    }

    /// Decides the first undecided clash, or every remaining one with `to_all`.
    pub fn decide(&mut self, choice: ImportChoice, to_all: bool) {
        for slot in self.choices.iter_mut().filter(|c| c.is_none()) {
            *slot = Some(choice);
            if !to_all {
                break;
            }
        }
    }

    /// Whether every clash has a decision, so the import can be applied.
    pub fn is_complete(&self) -> bool {
        self.choices.iter().all(Option::is_some)
    }

    /// The decided items, in file order. Only meaningful once complete.
    pub fn into_items(self) -> Vec<(ParsedPattern, ImportChoice)> {
        self.items
            .into_iter()
            .zip(self.choices)
            .map(|(item, choice)| (item, choice.unwrap_or(ImportChoice::Skip)))
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Draft naming
// ---------------------------------------------------------------------------

/// Name for a New pattern's draft.
pub fn new_draft_name(catalog: &dyn PatternCatalog) -> String {
    catalog.unique_name("New Pattern")
}

/// Name for a Copy's draft.
pub fn copy_draft_name(catalog: &dyn PatternCatalog, original: &str) -> String {
    catalog.unique_copy_name(original)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::catalog::{VecCatalog, entry};
    use crate::model::fill::FillPatternDef;

    fn parsed(name: &str) -> ParsedPattern {
        ParsedPattern {
            name: name.into(),
            description: String::new(),
            def: FillPatternDef { lines: Vec::new() },
            unit: None,
        }
    }

    /// A small catalog with two known names, so the clash tests have a target.
    fn catalog() -> VecCatalog {
        VecCatalog(vec![entry("Steel"), entry("Brick")])
    }

    // --- switch prompt -----------------------------------------------------

    #[test]
    fn a_clean_draft_switches_without_asking() {
        let mut guard = SwitchGuard::default();
        assert_eq!(
            guard.request(SwitchTarget::New, false),
            Some(SwitchTarget::New)
        );
        assert_eq!(guard.asking(), None);
    }

    #[test]
    fn a_dirty_draft_asks_and_ignores_further_requests_meanwhile() {
        let mut guard = SwitchGuard::default();
        let target = SwitchTarget::Existing("Steel".into());
        assert_eq!(guard.request(target.clone(), true), None);
        assert_eq!(guard.asking(), Some(&target));
        assert_eq!(guard.request(SwitchTarget::New, false), None);
        assert_eq!(guard.asking(), Some(&target));
    }

    #[test]
    fn discard_goes_and_cancel_stays() {
        let mut guard = SwitchGuard::default();
        let target = SwitchTarget::Copy("Steel".into());
        guard.request(target.clone(), true);
        assert_eq!(guard.choose(SwitchChoice::Cancel), GuardStep::Idle);
        assert_eq!(guard.asking(), None);
        guard.request(target.clone(), true);
        assert_eq!(guard.choose(SwitchChoice::Discard), GuardStep::Go(target));
        assert_eq!(guard.asking(), None);
    }

    #[test]
    fn apply_waits_for_the_answer_and_never_switches_on_failure() {
        let target = SwitchTarget::Existing("Steel".into());
        let mut guard = SwitchGuard::default();
        guard.request(target.clone(), true);
        assert_eq!(guard.choose(SwitchChoice::Apply), GuardStep::StartApply);
        assert!(guard.awaiting_apply());
        assert_eq!(guard.asking(), None, "the prompt is closed while applying");
        // A stray choice must not cancel the apply that is in flight.
        assert_eq!(guard.choose(SwitchChoice::Cancel), GuardStep::Idle);
        assert!(guard.awaiting_apply());
        assert_eq!(guard.apply_finished(true), Some(target.clone()));
        assert!(!guard.awaiting_apply());

        guard.request(target, true);
        guard.choose(SwitchChoice::Apply);
        assert_eq!(guard.apply_finished(false), None);
        assert!(!guard.awaiting_apply(), "a failed apply cancels the switch");
        assert_eq!(
            guard.request(SwitchTarget::New, false),
            Some(SwitchTarget::New)
        );
    }

    #[test]
    fn apply_finished_without_a_waiting_switch_is_ignored() {
        let mut guard = SwitchGuard::default();
        assert_eq!(guard.apply_finished(true), None);
    }

    // --- import clash prompt ----------------------------------------------

    #[test]
    fn only_clashing_names_need_a_decision() {
        let mut session = ImportSession::new(
            vec![parsed("Brand New"), parsed("Steel"), parsed("Another")],
            0,
            &catalog(),
        );
        assert!(!session.is_complete());
        let (pending, left) = session.pending().unwrap();
        assert_eq!((pending.name.as_str(), left), ("Steel", 1));
        session.decide(ImportChoice::Replace, false);
        assert!(session.is_complete());
        let items = session.into_items();
        assert_eq!(items[0].1, ImportChoice::KeepBoth);
        assert_eq!(items[1].1, ImportChoice::Replace);
    }

    #[test]
    fn decide_to_all_settles_every_remaining_clash() {
        let mut session = ImportSession::new(vec![parsed("Steel"), parsed("Brick")], 0, &catalog());
        assert_eq!(session.pending().unwrap().1, 2);
        session.decide(ImportChoice::Skip, false);
        assert_eq!(session.pending().unwrap().1, 1);
        session.decide(ImportChoice::KeepBoth, true);
        assert!(session.is_complete());
        let choices: Vec<_> = session.into_items().into_iter().map(|(_, c)| c).collect();
        assert_eq!(choices, [ImportChoice::Skip, ImportChoice::KeepBoth]);
    }

    #[test]
    fn a_file_with_no_clashes_is_complete_immediately() {
        let session = ImportSession::new(vec![parsed("Fresh")], 2, &catalog());
        assert!(session.is_complete());
        assert_eq!(session.warning_count, 2);
    }

    #[test]
    fn import_clash_is_case_insensitive() {
        let session =
            ImportSession::new(vec![parsed("Brick")], 0, &VecCatalog(vec![entry("BRICK")]));
        let (pending, left) = session.pending().unwrap();
        assert_eq!((pending.name.as_str(), left), ("Brick", 1));
    }

    // --- draft names -------------------------------------------------------

    #[test]
    fn draft_names_skip_names_already_taken() {
        let catalog = VecCatalog(vec![entry("Steel"), entry("Steel copy")]);
        assert_eq!(new_draft_name(&catalog), "New Pattern");
        assert_eq!(copy_draft_name(&catalog, "Steel"), "Steel copy 2");
    }
}
