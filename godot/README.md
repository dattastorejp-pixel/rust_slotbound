# Slotbound — Godot rebuild

This directory is the clean Godot 4 implementation. The existing Rust/Lua
project remains intact and is treated as the legacy reference.

## Rules

- Reimplement gameplay in GDScript; do not embed or depend on the old LuaJIT VM.
- Reuse original art, audio, fonts, and other assets when their files can be
  identified and validated.
- Treat readable legacy scripts, native engine code, patch scripts, evidence,
  and observed game behavior as reference material.
- Many original gameplay modules are LuaJIT bytecode rather than readable Lua.
  Their behavior must be reconstructed and verified; do not guess at hidden
  rules or claim source-level understanding where none is available.
- Keep the new project isolated under `godot/` until the replacement is ready.

## Initial technical baseline

- Godot 4 project, GDScript implementation.
- Logical reference viewport: 1280 × 720, matching the legacy bootstrap's
  documented fallback dimensions. Actual device layout and orientation still
  need to be verified against original gameplay captures.
- Compatibility renderer selected as the conservative Android baseline.
- The current bootstrap scene is only a project smoke-test entry point, not a
  recreation of the original menu.

## Planned migration order

1. Inventory original assets and readable source/evidence.
2. Document the original screen flow, gameplay rules, data, and save behavior.
3. Rebuild the menu and navigation using the original assets.
4. Implement the slot/reel system and unit acquisition.
5. Implement battlefield placement, merging, combat, and abilities.
6. Rebuild upgrades, progression, persistence, and settings.
7. Verify parity on Android and package a Godot APK.

Do not remove or overwrite the legacy `engine/`, `game/`, `apk/`, or
`tools/` trees during this migration.
