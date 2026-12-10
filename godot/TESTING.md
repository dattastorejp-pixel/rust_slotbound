# Headless Godot workflow

Use Godot 4's command-line runner for routine project validation. No editor window or graphical desktop is needed for these checks.

Run commands from the repository root. Replace `godot` with the actual Godot executable name/path on the machine.

## 1. Import resources and validate the project

```sh
godot --headless --editor --path godot --quit
```

## 2. Run the automated tests

```sh
godot --headless --path godot --script res://tests/headless_smoke_test.gd
godot --headless --path godot --script res://tests/unit_drag_controller_test.gd
godot --headless --path godot --script res://tests/drag_input_scene_test.gd
```

The tests cover menu navigation, touch-versus-mouse input filtering, one-shot drag release, cancellation cleanup, and the Drag Input Test scene's drop delivery. The drag QA scene intentionally does not merge units.

## 3. Android device QA APK

A manual/push GitHub Actions workflow named **Android drag QA APK** exports a debug APK using the committed Android preset and uploads it as the `Slotbound-Drag-QA` artifact. It is a temporary input QA build, not a playable replacement for the legacy game.

## What still needs a device or graphical test

- Visual parity, scaling, animation appearance, and font rendering.
- Native touch hitboxes, drag/drop feel, and cancellation when the app loses focus.
- Android back behavior, audio, and device-specific performance.
- APK installation and Android lifecycle behavior.

A device test is required before declaring touch handling stable. The current QA screen only tests drag delivery/cleanup; it does not validate merge results.
