# SlotBound Android Mods

## Folder location

Place unpacked mod folders here:

`/storage/emulated/0/Download/slotbound/`

The scanner checks each immediate child folder for a `mod.json` file. The
folder name is not the mod ID; the manifest's `id` is authoritative.

## Custom playable character package format

A character mod contains one `character.json` alongside `mod.json`, plus
its own artwork. Character IDs must be globally unique across installed mods.

```text
my-character/
├── mod.json
├── character.json
└── assets/
    ├── battle.png
    └── portrait.png
```

Example `mod.json`:

```json
{
  "id": "example.aster.pack",
  "name": "Aster Character Pack",
  "version": "1.0.0",
  "description": "Adds Aster",
  "author": "Mod Creator",
  "enabled": false
}
```

Example `character.json`:

```json
{
  "schema_version": 1,
  "id": "example.aster",
  "name": "Aster",
  "class": "warrior",
  "rarity": "rare",
  "stats": {
    "health": 120,
    "attack": 18,
    "attack_speed": 1.2,
    "range": 48,
    "cost": 3
  },
  "attack": {
    "kind": "melee",
    "cooldown": 0.8,
    "projectile_speed": 0
  },
  "assets": {
    "battle_sprite": "assets/battle.png",
    "portrait": "assets/portrait.png"
  },
  "abilities": []
}
```

Supported classes: `warrior`, `archer`, `spear`, `horse`, `mage`,
`jester`, and `duelist`. Supported rarities: `normal`, `advance`,
`rare`, `legend`, and `prism`. Attack kinds are `melee` and
`projectile`; projectile attacks require a positive `projectile_speed`.

Required art: `battle_sprite` and `portrait`. Optional art:
`projectile` and `skill_icon`. All asset paths must stay inside the mod
folder. Each referenced asset must exist, be a regular file, and be no larger
than 32 MiB. The manifest and character definition are size-limited and reject
unknown fields.

## Current implementation status

The Android scanner now validates the data-only character definition, stat
ranges, class/rarity/attack types, required art files, safe asset paths, and
duplicate mod/character IDs. It reports accepted character definitions in
`files/mods/scan-report.json` and Android logcat.

**Important:** this is the package/schema and validation foundation, not yet
full in-game character registration. The next milestone is to bridge validated
definitions into the game's unit/collection/battle data. Custom Lua ability
execution is not enabled. Do not expect a character package to appear in-game
until that runtime integration is implemented and tested.

## Manifest and security rules

Required fields: `id`, `name`, and `version`. The optional `entry` path
must be relative to the mod folder and may not contain parent-directory
traversal. Mods default to disabled. The current character format is data-only;
it does not execute arbitrary mod code or overwrite original game files.

## Android storage access

Android 11 and newer restrict direct access to shared storage. This sideloaded
build declares `MANAGE_EXTERNAL_STORAGE`; the user must grant **All files
access** in Android Settings > Apps > SlotBound Engine > Special app access >
All files access. If the permission is not granted, the scanner will report
that the Download folder is unavailable. Do not distribute this permissioned
build through Google Play without reviewing its all-files-access policy.

ZIP import, in-game mod management, runtime character registration, custom
ability execution, and asset override support remain future milestones.
