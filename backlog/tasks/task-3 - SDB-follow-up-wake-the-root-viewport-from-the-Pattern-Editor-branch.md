---
id: TASK-3
title: 'SDB follow-up: wake the root viewport from the Pattern Editor branch'
status: To Do
assignee: []
created_date: '2026-11-11T05:40:00Z'
labels:
  - ui
dependencies: []
priority: medium
type: bug
ordinal: 3000
---

## Description

<!-- SECTION:DESCRIPTION:BEGIN -->
Kit side landed (wake_for_events in src/ui/editor.rs). The SDB-side follow-up is not done: in frame.rs's PatternEditor branch, request_repaint_of(ROOT) after extending actions_arc, and repaint the editor viewport after Action::OpenPatternEditor. Do in SDB, after a pin bump if needed.
<!-- SECTION:DESCRIPTION:END -->
