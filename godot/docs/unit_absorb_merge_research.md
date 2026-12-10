# Unit absorb / merge research

Status: research only; no merge gameplay has been implemented yet.

## Verified legacy behavior and integration points

- The legacy runtime exposes an explicit `battlefield.absorbMode` toggle. The main runtime toggles it from the absorb control and maintains an absorb-mode visual state.
- Roster units are held and released through `battlefield:setRosterHeld(ref, true/false)`.
- A roster drag begins from the tooltip's roster candidate, stores the selected unit in `drag.ref`, and calls `beginRosterLift` when available.
- On pointer release, the legacy runtime calls `battlefield:dropRoster(drag.ref)`, then clears the held state, and finally clears the drag reference.
- Tooltip state contains absorb-preview fields such as `_predActive`, `_predSrcSym`, `_predTarget`, and `_predTargetSym`.
- The runtime has tutorial gates for absorb-drag steps and allowed absorb victims.
- The asset tree contains distinct absorb-related feedback: `unitabsorbption.wav`, `unitclassup.wav`, `unitclassup2.wav`, `absorbland.wav`, and absorb achievement/slot icons.

## Important source limitation

The main runtime is readable, but the core `game/src/game/battlefield.lua` implementation is compiled LuaJIT bytecode in this repository snapshot. Its exact eligibility checks, resource/stat transfer, unit removal, and class progression cannot currently be verified from readable source. Do not invent those rules.

## Godot implementation requirements

1. Model pointer/touch drag as one input gesture with a single release path; avoid dispatching the same Android gesture twice through touch and mouse handlers.
2. Keep drag state explicit: idle, dragging, resolving, and finished/cancelled.
3. Resolve a drop at most once. Reject self-targets and invalid targets without mutating either unit.
4. Use a guaranteed cleanup path so the source is never left marked held, including cancellation, scene changes, invalid targets, and resolution errors.
5. Keep preview state separate from committed game state. A preview must not mutate units.
6. Preserve absorb-mode gating and tutorial eligibility checks once their rules are reconstructed.
7. Do not implement a guessed merge formula or class-upgrade outcome. First recover rules from readable evidence, runtime behavior, or user-provided reference captures.

## Regression test plan

- Valid absorb drop: one resolution, expected source/target state transition, held flags cleared.
- Invalid target and self-drop: no unit mutation; drag ends cleanly.
- Cancel/outside drop: source returns to a stable state; no stuck held flag.
- Duplicate release / touch-plus-mouse dispatch: only one resolution.
- Rapid successive drags: no stale source or target references.
- Scene transition during drag: cleanup runs and no callback accesses a freed node.
- Preview enter/exit: preview fields reset without committing changes.

## Current project status

The Godot branch currently contains the main-menu slice only. This document records the verified legacy integration points so the absorb system can be implemented and tested when the battlefield slice is reached.
