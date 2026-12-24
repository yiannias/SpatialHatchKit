---
id: TASK-2
title: Pattern Editor midpoint snap
status: Done
assignee: []
created_date: '2026-11-11T05:40:00Z'
updated_date: '2026-12-24T08:56:24Z'
labels:
  - editor
dependencies: []
priority: medium
type: feature
ordinal: 2000
---

## Description

<!-- SECTION:DESCRIPTION:BEGIN -->
Still open in SDB's CONTINUITY ('Pattern Editor midpoint snap'). The snap logic lives in the kit: src/model/editor/snap.rs has no midpoint candidate yet. Kit change first, pushed in the same sitting; SDB then picks up the rev.
<!-- SECTION:DESCRIPTION:END -->

## Implementation Notes

<!-- SECTION:NOTES:BEGIN -->
December 24: done. Midpoint snap is in src/model/editor/snap.rs (nearest_element_midpoint); object snap wins as of 239ccd9.
<!-- SECTION:NOTES:END -->
