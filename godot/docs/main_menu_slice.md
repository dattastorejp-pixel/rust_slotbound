# Godot main-menu migration slice

This is the first interactive presentation slice in the Godot 4 rebuild.

## Reused legacy art

The files under `godot/assets/mainmenu/` are byte-for-byte copies of these legacy assets:

| Godot asset | Legacy source |
|---|---|
| `main.png` | `game/src/sprites/mainmenu/mainbackground/main.png` |
| `logo.png` | `game/src/sprites/mainmenu/logo.png` |
| `menubuttonbackground.png` | `game/src/sprites/mainmenu/menubuttonbackground.png` |
| `playbutton.png` | `game/src/sprites/mainmenu/playbutton.png` |
| `optionbutton.png` | `game/src/sprites/mainmenu/optionbutton.png` |
| `quitbutton.png` | `game/src/sprites/mainmenu/quitbutton.png` |
| `stoneslot.png` | `game/src/sprites/mainmenu/machineselect/stoneslot.png` |
| `card_nudge.png`, `card_blast.png` | `game/src/sprites/mainmenu/machineselect/` |
| `card_campaign.png`, `card_endless.png`, `modetitle.png` | `game/src/sprites/mainmenu/modeselect/` |

## Implemented navigation

- Main menu: Play, Options status placeholder, Quit.
- Play opens machine selection.
- Selecting Nudge or Blast opens mode selection.
- Campaign and Endless choices update the selected-mode status.
- Back returns to the main menu.

The selection flow is intentionally presentation-only at this milestone. It does not start combat or invent gameplay rules. Those systems will be ported after the original menu flow and machine behavior have been checked against the legacy reference.

## Validation

The headless smoke test loads the bootstrap scene and drives the Play → Machine → Campaign path by emitting button signals. Run the import pass before the test:

```sh
godot --headless --editor --path godot --quit
godot --headless --path godot --script res://tests/headless_smoke_test.gd
```

A passing CI run verifies import and scripted navigation, not visual fidelity or touch behavior on a device.
