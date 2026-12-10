# Slot screen asset research

## Verified original artwork

The following assets were copied from the untouched legacy LÖVE tree into the Godot project:

| Godot asset | Legacy source | Role |
|---|---|---|
| `assets/battlefield/main_background.png` | `sprites/background/mainbackground/mainbackground.png` | Main framed battlefield backdrop |
| `assets/battlefield/paper_panel.png` | `sprites/background/mainbackground/mainbackgroundpaper.png` | Paper/panel overlay |
| `assets/battlefield/paper_panel_front.png` | `sprites/background/mainbackground/mainbackgroundpaperfront.png` | Foreground paper frame |
| `assets/battlefield/slot_machine.png` | `sprites/background/mainbackground/slotbackground.png` | Three-column reel cabinet |
| `assets/battlefield/slot_left.png` | `sprites/background/mainbackground/slotleftbackground.png` | Left cabinet overlay |
| `assets/battlefield/slot_rope.png` | `sprites/background/mainbackground/slotrope.png` | Rope overlay |
| `assets/battlefield/slot_shadow.png` | `sprites/background/mainbackground/slotshadow.png` | Cabinet shadow |
| `assets/battlefield/wave_counter.png` | `sprites/background/mainbackground/wavecounter.png` | Wave HUD ornament |
| `assets/battlefield/spin_stick.png` | `sprites/background/button/spinstick.png` | Multi-pose lever sprite sheet |
| `assets/battlefield/nudge_button.png` | `sprites/background/button/nudgebutton.png` | Nudge button sprite sheet |
| `assets/battlefield/blast_button.png` | `sprites/background/button/blastbutton.png` | Blast button sprite sheet |
| `assets/battlefield/stop_button.png` | `sprites/background/button/stopbutton.png` | Stop button sprite sheet |

Original Normal-tier Swordman and Mage portraits are also copied under `assets/units/` for the input QA screen.

## Coordinate system finding

The imported battlefield artwork files are 640 × 360 PNG canvases, including transparent pixels that preserve each layer's original position. The Godot project currently uses a 1280 × 720 viewport, so full-canvas texture layers are displayed at exactly 2× with nearest-neighbor filtering. Keep these as full-screen layers; do not crop each visible fragment and then guess its placement.

The original runtime draws multiple layers independently. The current Godot presentation shell layers the main backdrop, paper frame, slot cabinet, rope, left overlay, shadow, foreground paper frame, and wave-counter art.

## Scope and cautions

The battlefield preview and Drag Input Test are presentation/input QA only. They do not implement reel results, spin/nudge/blast rules, combat, unit absorption, or class progression. The lever and button images are sprite sheets; frame selection, enabled states, and animation must be reconstructed from source behavior before they become functional controls.

The core legacy battlefield module is compiled LuaJIT bytecode in this repository snapshot. Exact absorb eligibility, resource/stat transfer, target mutation, and class progression remain unverified. Do not invent those rules.
