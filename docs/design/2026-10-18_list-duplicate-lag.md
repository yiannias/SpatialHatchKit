# Pattern list: icon switch (item 17) and Duplicate lag (item 20)

## 17: List / Thumbnails icons
Tabs replaced by two painter-drawn icon buttons (list rules, 2x2 squares) in the
list header's right corner; active one in the state colour (PRIMARY glyph + faint
tint), others muted (bright on hover); tooltips "List"/"Thumbnails"; focusable,
`widget_info` labelled. Preview: `2026-10-18_list-view-switch.png` (CPU raster of
egui shapes, no window; regenerate with
`cargo test --features ui list_view_switch_preview -- --ignored`). Icons only,
no text in the preview.

## 20: Duplicate takes seconds to appear
Trace: Duplicate button -> `list::show` pushes `HatchEvent::Open{copy:true}` ->
`render_viewport` returns it -> SDB (`frame.rs`, PatternEditor deferred viewport)
queues it in `actions_arc` -> the main viewport drains `viewport_actions` and sets
`pattern_editor_request` -> next editor frame shows the draft row.
Root cause: the editor lives in its own OS viewport; egui repaints only the
viewport that received input. Nothing woke the ROOT viewport after the event was
queued, so the action sat until the root's idle 2 s repaint timer (inferred, not measured)
(`request_repaint_after(2s)`, frame.rs ~3752). Other SDB panels call
`request_repaint_of(ROOT)` after pushing actions (frame.rs 3387/3432/3487); the
pattern editor branch (~3616-3640) does not. Not thumbnails, not a slow host call.
Fix (kit, `wake_for_events` in editor.rs): when `render_viewport` returns events,
request a ROOT repaint, an immediate repaint, and one more 60 ms later. Test:
`host_wake_tests` (red without the ROOT request, green with it).
Recommended SDB follow-up (not done; SDB untouched): in the PatternEditor branch
of frame.rs add `viewport_ui.ctx().request_repaint_of(egui::ViewportId::ROOT)`
after extending `actions_arc`, and after handling `Action::OpenPatternEditor`
repaint the editor viewport (`request_repaint_of(detached viewport id)`).
With the kit change alone the 60 ms follow-up repaint usually covers it.
Select/rename: the new copy is a draft row, already highlighted as the selected
row. Kit list has no in-place rename today (rename is a modal, F2 / context menu,
draft only); not auto-opened.
