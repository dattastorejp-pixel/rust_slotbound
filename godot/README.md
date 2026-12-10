# Slotbound — Godot rebuild

This directory is the clean Godot 4 implementation. The existing legacy project remains intact and is treated as the reference.

## Rules

- Reimplement gameplay in GDScript; do not embed or depend on the old LuaJIT VM.
- Reuse original art, audio, fonts, and data when their files can be identified and validated.
- Treat readable legacy scripts, native engine code, patch scripts, evidence, and observed behavior as reference material.
- Many original gameplay modules are LuaJIT bytecode rather than readable Lua. Their behavior must be reconstructed and verified; do not guess hidden rules.
- Keep the new project isolated under `godot/` until the replacement is ready.

## Technical baseline

- Godot 4.4.1, GDScript.
- Compatibility renderer for the Android baseline.
- Project viewport: 1280 × 720. Original battlefield artwork uses 640 × 360 full-canvas layers, displayed at 2× with nearest filtering.
- The current menu and battlefield artwork shell are early migration slices, not a complete game.
- A dedicated Drag Input Test scene exists for device QA. It tests input routing and cleanup only; merge rules are not connected.

## Migration order

1. Inventory original assets and readable source/evidence.
2. Rebuild menu and navigation.
3. Reconstruct slot/reel logic and unit acquisition.
4. Rebuild battlefield placement, absorb/merge, combat, and abilities.
5. Rebuild upgrades, progression, persistence, and settings.
6. Verify parity on Android and package the Godot replacement.

Do not remove or overwrite the legacy `engine/`, `game/`, `apk/`, or `tools/` trees during this migration.
