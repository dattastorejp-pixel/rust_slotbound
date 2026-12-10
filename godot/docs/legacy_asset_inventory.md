# Legacy asset inventory

Source: `game/` tree on legacy `master`, inspected through its recursive Git tree.
This is an inventory only; no legacy assets have been copied or modified yet.

## Tree totals

- 2,066 files under `game/src/`.
- 1,869 PNG images.
- 73 WAV, 8 MP3, and 6 OGG audio files.
- 26 BMFont `.fnt` files.
- 2 TTF and 1 OTF font files.
- 64 Lua files, 13 JSON files, 3 TXT files, and 1 BIN file.

## Confirmed asset families

- `sprites/mainmenu/`: main-menu artwork, machine selection, mode selection, upgrade-section art.
- `sprites/background/`: battlefield backgrounds, menu backgrounds, main backgrounds, button art.
- `sprites/units/`: unit families including ArcherMan, HorseMan, Jester, Mage, PrinceMan, SpearMan, SwordMan, and Summons; several families have Normal, Advance, Rare, Legend, and Prism tiers.
- `sprites/enemy/`: Demon, Eyes, Gnolls, Lizard, Orcs, and Star Wanderers, including boss folders.
- `sprites/icons/`: menu, upgrade, skill, slot, tooltip, relic, achievement, battlefield, and other icon groups.
- `audio/slotmachine/`: reel rolling/stopping, lever, win-tier, stone-slot, and machine effect sounds.
- `audio/soundtrack/`: main-menu, battle, boss, judgement, and stage tracks.
- `data/font/`: Galmuri bitmap fonts and language-specific font assets, including Japanese and Latin variants.

## Migration implications

1. Keep the original directory layout as the source of truth until asset dependencies are mapped.
2. Build a Godot import manifest with source path, destination path, file type, dimensions/duration where applicable, and the scene/system that uses each asset.
3. Preserve animation frame ordering and atlas relationships; do not bulk-rename files before references are mapped.
4. Prefer importing the original PNG/audio/font files unchanged, then configure Godot filtering, compression, and audio import settings deliberately.
5. The old `.lua` files are not uniformly readable source. The root `game/main.lua` and `game/conf.lua` were readable, but sampled gameplay/data modules such as `src/ui/screen.lua`, `src/game/combat.lua`, `src/data/assets.lua`, and `src/data/constants.lua` were not valid UTF-8 text and must be treated as bytecode/binary until proven otherwise.

## Next inventory targets

- Enumerate `sprites/mainmenu/` and identify the original menu composition.
- Identify the slot-machine sprites and their animation sequences.
- Map unit/enemy sprite frame sets and tier variants.
- Inspect readable engine shims and patch/evidence scripts for timing, input, audio, and rendering behavior.
- Obtain original gameplay captures or device screenshots before fixing final aspect ratio/orientation.
