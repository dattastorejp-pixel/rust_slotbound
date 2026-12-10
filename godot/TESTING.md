# Headless Godot workflow

Use Godot 4's command-line runner for routine project validation. No editor
window or graphical desktop is needed for these checks.

Run commands from the repository root. Replace `godot` with the actual
Godot executable name/path on the machine.

## 1. Import resources and validate the project

```sh
godot --headless --editor --path godot --quit
```

This performs the editor's headless project scan/import pass. Review the exit
code and output for parse, resource, and import errors.

## 2. Run the bootstrap smoke test

```sh
godot --headless --path godot --script res://tests/headless_smoke_test.gd
```

The test loads and instantiates the bootstrap scene, then checks that its
expected status label exists. It exits with code 0 on success and non-zero on
failure.

## 3. Run both checks in sequence

```sh
godot --headless --editor --path godot --quit && godot --headless --path godot --script res://tests/headless_smoke_test.gd
```

## What headless tests can cover

- GDScript parsing and resource loading.
- Scene instantiation and node structure.
- Slot/reel probabilities and deterministic test cases.
- Unit data validation, merge rules, and progression calculations.
- Save/load serialization and migration tests.
- Combat calculations, targeting, cooldowns, and status effects.

## What still needs a device or graphical test

- Actual visual parity, scaling, animation appearance, and font rendering.
- Touch hitboxes, drag/drop feel, multi-touch, and Android back behavior.
- Audio playback/mixing and device-specific performance.
- Final Android export/install and lifecycle behavior.

Every gameplay system added to the rewrite should include headless tests for
its rules before visual/device integration. Keep tests deterministic by
injecting a seeded random-number generator rather than depending on global
random state.
