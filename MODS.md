# SlotBound Android Mods

## Folder location

Place unpacked mod folders here:

`/storage/emulated/0/Download/slotbound/`

The scanner checks each immediate child folder for a `mod.json` file. The
folder name is not the mod ID; the manifest's `id` is authoritative.

Example:

```text
Download/
└── slotbound/
    └── example-first-mod/
        ├── mod.json
        ├── main.lua
        └── overrides/
            └── src/
                └── ui/
                    └── mainmenu.lua
```

## Manifest

```json
{
  "id": "example.first",
  "name": "Example First Mod",
  "version": "1.0.0",
  "description": "An example SlotBound mod",
  "author": "Mod Creator",
  "entry": "main.lua",
  "enabled": false
}
```

Required fields: `id`, `name`, and `version`. The optional `entry` path
must be relative to the mod folder and may not contain parent-directory
traversal. Mods default to disabled. The first loader milestone only scans and
validates packages; it does not execute Lua code or apply asset overrides.

## Android storage access

Android 11 and newer restrict direct access to shared storage. This sideloaded
build declares `MANAGE_EXTERNAL_STORAGE`; the user must grant **All files
access** in Android Settings > Apps > SlotBound Engine > Special app access >
All files access. If the permission is not granted, the scanner will report
that the Download folder is unavailable. Do not distribute this permissioned
build through Google Play without reviewing its all-files-access policy.

ZIP import, mod activation, Lua execution, asset overrides, and the in-game
manager are later milestones.
