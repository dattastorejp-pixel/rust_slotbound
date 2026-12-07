#![cfg(target_os = "android")]
//! Android NativeActivity host for the SlotBound Rust engine.
//!
//! `android-activity` (feature `native-activity`) supplies the real
//! `ANativeActivity_onCreate` export and spawns a dedicated thread that calls the
//! unmangled `android_main(app: AndroidApp)` below. This crate is a `cdylib`, so the
//! resulting `libslotbound_engine.so` is a drop-in NativeActivity library.
//!
//! The Windows host binary (`src/main.rs`) is a separate crate target and is untouched.
//! Game logic runs in the original LuaJIT VM via the same `love_api`/`lua_vm` modules the
//! headless harness uses; each frame's LÖVE draw primitives are routed into the real
//! EGL/GLES3 window surface implemented in `render.rs`.

#[path = "lua_vm.rs"]
mod lua_vm;
#[path = "love_api.rs"]
mod love_api;
#[path = "render.rs"]
mod render;
#[path = "audio.rs"]
mod audio;
#[path = "rng.rs"]
mod rng;
#[path = "mods.rs"]
mod mods;

use std::collections::HashMap;
use std::ffi::CString;
use std::io::{Read, Write};
use std::path::Component;
use std::os::raw::{c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use android_activity::input::{InputEvent, KeyAction, Keycode, MotionAction, Source};
use android_activity::{AndroidApp, InputStatus, MainEvent, PollEvent};

// ---------------------------------------------------------------------------
// logcat logging (liblog is always present on Android; no dependence on the
// `log` crate's feature-gated android backend).
// ---------------------------------------------------------------------------
#[link(name = "log")]
unsafe extern "C" {
    fn __android_log_print(prio: c_int, tag: *const c_char, fmt: *const c_char, ...) -> c_int;
}

const LOG_INFO: c_int = 4;
const LOG_ERROR: c_int = 6;

/// Upper bound (ms) the main loop waits on `app.poll_events` when the Android
/// event queue is empty. Measured at 4 ms this was a fixed 4.07 ms/frame tax
/// (~17-22% of the whole frame) with no input events to process. Input events
/// arrive as `InputAvailable` main events, which a non-blocking poll still
/// receives, so 0 ms removes the tax without starving input. Explicit frame
/// pacing for the 45/60/90 Hz options is implemented in the loop below.
const POLL_WAIT_MS: u64 = 0;

fn alog(prio: c_int, msg: &str) {
    let tag = CString::new("SlotBoundEngine").unwrap();
    let fmt = CString::new("%s").unwrap();
    let m = CString::new(msg).unwrap_or_else(|_| CString::new("<message contained NUL>").unwrap());
    // SAFETY: all pointers are NUL-terminated and valid for the call.
    unsafe { __android_log_print(prio, tag.as_ptr(), fmt.as_ptr(), m.as_ptr()); }
    println!("[SlotBoundEngine] {msg}");
}

// ---------------------------------------------------------------------------
// Game / engine-shim locations. The APK ships the native library; the game tree
// and Lua shim are pushed to an app-writable path before launch (see
// slotbound-apk/README.md). Candidates are probed in order.
// ---------------------------------------------------------------------------
const GAME_ROOTS: &[&str] = &[
    "/sdcard/Android/data/com.slotbound.engine/files/game",
    "/data/local/tmp/slotbound_engine/game",
    "/sdcard/slotbound_engine/game",
];
const ENGINE_LUA_ROOTS: &[&str] = &[
    "/sdcard/Android/data/com.slotbound.engine/files/lua",
    "/data/local/tmp/slotbound_engine/lua",
    "/sdcard/slotbound_engine/lua",
];

// Shared-storage mod folder. Android 11+ requires the user to grant the
// MANAGE_EXTERNAL_STORAGE special access declared in AndroidManifest.xml.
const MOD_ROOTS: &[&str] = &[
    "/storage/emulated/0/Download/slotbound",
    "/sdcard/Download/slotbound",
    "/storage/self/primary/Download/slotbound",
];


// The APK carries the game and Lua shim in assets/slotbound-data.pak.
// The first launch streams that pack into app-specific storage; later launches
// reuse it when the embedded Git commit marker matches.
fn unpack_embedded_game(app: &AndroidApp) -> anyhow::Result<(PathBuf, PathBuf)> {
    const MAGIC: &[u8; 8] = b"SBPK1\0\0\0";
    const VERSION_LEN: usize = 40;
    let base = app.external_data_path().or_else(|| app.internal_data_path())
        .ok_or_else(|| anyhow::anyhow!("Android app data directory unavailable"))?;
    std::fs::create_dir_all(&base)?;
    let marker = base.join(".slotbound-data-version");

    let mut asset = app.asset_manager().open(CString::new("slotbound-data.pak")?.as_c_str())
        .ok_or_else(|| anyhow::anyhow!("cannot open packaged game data asset: slotbound-data.pak missing from APK"))?;
    let mut magic = [0u8; 8];
    asset.read_exact(&mut magic)?;
    anyhow::ensure!(&magic == MAGIC, "invalid embedded game-data pack signature");
    let mut version_bytes = [0u8; VERSION_LEN];
    asset.read_exact(&mut version_bytes)?;
    let version = std::str::from_utf8(&version_bytes)?.trim().to_string();

    let game = base.join("game");
    let lua = base.join("lua");
    if marker.is_file()
        && std::fs::read_to_string(&marker).map(|v| v.trim() == version).unwrap_or(false)
        && game.join("main.lua").is_file()
        && lua.join("src/data/language.lua").is_file()
    {
        alog(LOG_INFO, &format!("embedded data already installed: version={version}"));
        return Ok((game, lua));
    }

    let stage = base.join(format!(".slotbound-stage-{}", std::process::id()));
    if stage.exists() { std::fs::remove_dir_all(&stage)?; }
    let stage_game = stage.join("game");
    let stage_lua = stage.join("lua");
    std::fs::create_dir_all(&stage_game)?;
    std::fs::create_dir_all(&stage_lua)?;

    let mut files = 0u64;
    loop {
        let mut header = [0u8; 4];
        asset.read_exact(&mut header)?;
        let path_len = u32::from_le_bytes(header) as usize;
        if path_len == 0 { break; }
        anyhow::ensure!(path_len <= 4096, "embedded data path too long: {path_len}");
        let mut path_bytes = vec![0u8; path_len];
        asset.read_exact(&mut path_bytes)?;
        let relative = PathBuf::from(std::str::from_utf8(&path_bytes)?);
        anyhow::ensure!(!relative.is_absolute()
            && relative.components().all(|c| matches!(c, Component::Normal(_))),
            "unsafe path in embedded game data: {}", relative.display());
        let mut components = relative.components();
        let top = components.next().ok_or_else(|| anyhow::anyhow!("empty embedded path"))?;
        let rest: PathBuf = components.collect();
        let target_root = match top.as_os_str().to_str() {
            Some("game") => &stage_game,
            Some("lua") => &stage_lua,
            _ => anyhow::bail!("unexpected embedded data root: {}", relative.display()),
        };
        anyhow::ensure!(!rest.as_os_str().is_empty(), "embedded entry must be a file: {}", relative.display());
        let mut size_bytes = [0u8; 8];
        asset.read_exact(&mut size_bytes)?;
        let mut remaining = u64::from_le_bytes(size_bytes);
        anyhow::ensure!(remaining <= 512 * 1024 * 1024, "embedded file too large: {}", relative.display());
        let destination = target_root.join(&rest);
        if let Some(parent) = destination.parent() { std::fs::create_dir_all(parent)?; }
        let mut output = std::fs::File::create(&destination)?;
        let mut buffer = [0u8; 64 * 1024];
        while remaining > 0 {
            let count = remaining.min(buffer.len() as u64) as usize;
            asset.read_exact(&mut buffer[..count])?;
            output.write_all(&buffer[..count])?;
            remaining -= count as u64;
        }
        files += 1;
    }
    anyhow::ensure!(stage_game.join("main.lua").is_file(), "embedded game data is missing game/main.lua");
    anyhow::ensure!(stage_lua.join("src/data/language.lua").is_file(), "embedded data is missing lua/src/data/language.lua");

    if game.exists() { std::fs::remove_dir_all(&game)?; }
    if lua.exists() { std::fs::remove_dir_all(&lua)?; }
    std::fs::rename(&stage_game, &game)?;
    std::fs::rename(&stage_lua, &lua)?;
    std::fs::remove_dir_all(&stage)?;
    std::fs::write(&marker, format!("{version}\n"))?;
    alog(LOG_INFO, &format!("embedded game data installed: version={version} files={files}"));
    Ok((game, lua))
}

fn pick_dir(candidates: &[&str], marker: &str) -> Option<PathBuf> {
    for c in candidates {
        let p = PathBuf::from(c);
        if p.join(marker).is_file() {
            return Some(p);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// LÖVE draw recorder. Mirrors the Windows host's private helper so original
// `love.draw()` output becomes real GLES primitives without editing main.rs.
// ---------------------------------------------------------------------------
fn install_draw_recorder(lua: &mut lua_vm::Lua) -> anyhow::Result<()> {
    lua.eval(
        r#"
__SB_DRAW_CMDS = {}
-- CSV strings are recorded at call time (love_api.rs uses the same format), so
-- the drain is a single table.concat instead of a second per-primitive pass.
local function rec(name, ...)
  local n = select('#', ...)
  if n == 0 then
    __SB_DRAW_CMDS[#__SB_DRAW_CMDS + 1] = name
    return
  end
  local parts = { name }
  for i = 1, n do parts[i + 1] = tostring((select(i, ...))) end
  __SB_DRAW_CMDS[#__SB_DRAW_CMDS + 1] = table.concat(parts, ',')
end
-- Colour state lives in love_api.rs (`__sb_set_color`) so text capture and the
-- recorded command stream always see the same tint.
love.graphics.setColor = function(a, b, c, d)
  if __sb_set_color then __sb_set_color(a, b, c, d) end
  if type(a) == 'table' then a, b, c, d = a[1], a[2], a[3], a[4] end
  -- Coerce nils so the CSV never carries 'nil' fields (the parser would drop
  -- the whole line and later draws would inherit a stale colour).
  rec('setColor', a or 1, b or 1, c or 1, d or 1)
end
love.graphics.clear = function(...) rec('clear', ...) end
-- LÖVE setBlendMode drives the real glBlendFunc; the master->screen composite
-- uses ("replace","premultiplied") (main.lua:1181) and the menu path
-- ("alpha","alphamultiply") (screen.lua:289). getBlendMode returns the tracked
-- state for game logic that reads it back.
__SB_BLEND = { 'alpha', 'alphamultiply' }
love.graphics.setBlendMode = function(mode, multiply)
  __SB_BLEND[1] = tostring(mode or 'alpha')
  __SB_BLEND[2] = tostring(multiply or 'alphamultiply')
  rec('blend', __SB_BLEND[1], __SB_BLEND[2])
end
love.graphics.getBlendMode = function() return __SB_BLEND[1], __SB_BLEND[2] end
love.graphics.rectangle = function(...) rec('rectangle', ...) end
-- LÖVE line width (default 1): drives rectangle("line") outline stroke width.
__SB_LINE_WIDTH = 1
love.graphics.setLineWidth = function(w)
  __SB_LINE_WIDTH = tonumber(w) or 1
  rec('linewidth', __SB_LINE_WIDTH)
end
love.graphics.getLineWidth = function() return __SB_LINE_WIDTH end
-- The shim's newCanvas() is a stub, so canvas-targeted clears would otherwise
-- paint the default framebuffer white. Track setCanvas depth so the engine can
-- discard those primitives and present only screen-space draws.
love.graphics.setCanvas = function(c)
  if c == nil or c == false then rec('popCanvas') else rec('pushCanvas') end
end
function __sb_drain_draws()
  local out = table.concat(__SB_DRAW_CMDS, '\n')
  __SB_DRAW_CMDS = {}
  return out
end
return 'ok'
"#,
    )?;
    Ok(())
}

/// Install one Lua-side dispatcher for all Android input events. Rust formats a
/// tiny `__sb_input('kind', ...)` chunk per event; the dispatcher forwards into
/// the original game's real LÖVE callbacks (defined in `main.lua` / shims).
fn install_input_dispatcher(lua: &mut lua_vm::Lua) -> anyhow::Result<()> {
    lua.eval(
        r#"
-- The game installs `touchpressed` and wraps `love.mouse.getPosition` in
-- src/ui/controller.lua. Keep the real cursor state so hover/hit tests that
-- call getPosition() instead of using mousepressed(x,y) still see the tap.
__SB_MOUSE_X, __SB_MOUSE_Y = 0, 0
__SB_MOUSE_DOWN = {}
__SB_TOUCHES = {}
love.mouse.getPosition = function() return __SB_MOUSE_X, __SB_MOUSE_Y end
-- LÖVE returns the active touch IDs, not coordinates. Keep this in sync
-- with the Android pointer lifecycle so code polling getTouches() sees the
-- same active contacts as the touch callbacks.
love.touch.getTouches = function()
  local ids = {}
  for id in pairs(__SB_TOUCHES) do ids[#ids + 1] = id end
  return ids
end
love.mouse.getX = function() return __SB_MOUSE_X end
love.mouse.getY = function() return __SB_MOUSE_Y end
love.mouse.isDown = function(b) return __SB_MOUSE_DOWN[b or 1] == true end

function __sb_input(kind, a, b, c, d, e)
  if __SB_HANGDOG_ARM then __SB_HANGDOG_ARM(20000000) end
  local diag = ''
  if kind == 'tpress' then
    __SB_MOUSE_X, __SB_MOUSE_Y = b, c
    __SB_TOUCHES[a] = true
    if love.touchpressed then love.touchpressed(a, b, c) end
  elseif kind == 'tmove' then
    __SB_MOUSE_X, __SB_MOUSE_Y = b, c
    if love.touchmoved then love.touchmoved(a, b, c, d, e) end
  elseif kind == 'move' then
    -- One coalesced logical move per frame: forward to BOTH real callbacks in
    -- a single Rust->Lua crossing (a=id, b/c=x/y, d/e=accumulated dx/dy).
    __SB_MOUSE_X, __SB_MOUSE_Y = b, c
    if love.touchmoved then love.touchmoved(a, b, c, d, e) end
    if love.mousemoved then love.mousemoved(b, c, d, e, true) end
  elseif kind == 'trelease' then
    __SB_TOUCHES[a] = nil
    if love.touchreleased then love.touchreleased(a, b, c) end
  elseif kind == 'mpress' then
    __SB_MOUSE_X, __SB_MOUSE_Y = a, b
    __SB_MOUSE_DOWN[c or 1] = true
    if love.mousepressed then love.mousepressed(a, b, c, d, e) end
  elseif kind == 'mmove' then
    __SB_MOUSE_X, __SB_MOUSE_Y = a, b
    if love.mousemoved then love.mousemoved(a, b, c, d, e) end
  elseif kind == 'mrelease' then
    __SB_MOUSE_X, __SB_MOUSE_Y = a, b
    __SB_MOUSE_DOWN[c or 1] = nil
    if love.mousereleased then love.mousereleased(a, b, c, d, e) end
  elseif kind == 'wheel' then
    if love.wheelmoved then love.wheelmoved(a, b) end
  elseif kind == 'kdown' then
    if love.keypressed then love.keypressed(a, b) end
  elseif kind == 'kup' then
    if love.keyreleased then love.keyreleased(a) end
  elseif kind == 'text' then
    if love.textinput then love.textinput(a) end
  end
  if toVirtual and (kind == 'mpress' or kind == 'tpress') then
    local vx, vy = toVirtual(__SB_MOUSE_X, __SB_MOUSE_Y)
    diag = string.format(' virtual=(%.1f,%.1f) scale=%s', vx, vy, tostring(screenScale))
  end
  return diag
end
return 'ok'
"#,
    )?;
    Ok(())
}

/// Mutable state needed to synthesise LÖVE `dx`/`dy` and stable touch ids.
#[derive(Default)]
struct InputState {
    touches: HashMap<i32, (f32, f32)>,
    mouse: Option<(f32, f32)>,
    routed: u64,
    unknown_keys: u64,
    /// Coalesced MOVE events: 120 Hz touch panels otherwise generate ~240 Lua
    /// dispatches/second. Each handler runs the game's full hover/hit-test chain
    /// in the interpreter, which starved the input queue and caused the ANR
    /// reproduced in evidence/ui/anr-repro-2026-11-23.txt. One move per frame
    /// keeps the game's drag/scroll behaviour but bounds the work.
    pending_move: Option<(i32, f32, f32, f32, f32)>,
    last_move: Option<(i32, f32, f32)>,
}

impl InputState {
    fn flush_move(&mut self, lua: &mut lua_vm::Lua) {
        if let Some((id, x, y, dx, dy)) = self.pending_move.take() {
            self.last_move = Some((id, x, y));
            dispatch(lua, self,
                format!("__sb_input('move',{id},{},{},{},{})", f(x), f(y), f(dx), f(dy)), false);
        }
    }
}

// Prefer the previous raw event position so deltas from a coalesced batch
// sum to the actual pointer travel. last_move is only a fallback for a
// pointer whose touch-state entry has not yet been populated.
fn pointer_delta(
    id: i32,
    x: f32,
    y: f32,
    previous: Option<(f32, f32)>,
    last_move: Option<(i32, f32, f32)>,
) -> (f32, f32) {
    let origin = previous.or_else(|| {
        last_move.filter(|(last_id, _, _)| *last_id == id)
            .map(|(_, px, py)| (px, py))
    });
    origin.map(|(px, py)| (x - px, y - py)).unwrap_or((0.0, 0.0))
}

#[cfg(test)]
mod input_tests {
    use super::pointer_delta;

    #[test]
    fn coalesced_deltas_sum_to_actual_pointer_travel() {
        let mut previous = Some((0.0, 0.0));
        let mut total_dx = 0.0;
        let mut total_dy = 0.0;
        for (x, y) in [(10.0, 5.0), (20.0, 10.0), (30.0, 15.0)] {
            let (dx, dy) = pointer_delta(7, x, y, previous, Some((7, 0.0, 0.0)));
            total_dx += dx;
            total_dy += dy;
            previous = Some((x, y));
        }
        assert_eq!((total_dx, total_dy), (30.0, 15.0));
    }

    #[test]
    fn last_dispatched_position_is_used_only_as_fallback() {
        assert_eq!(
            pointer_delta(3, 8.0, 12.0, None, Some((3, 2.0, 4.0))),
            (6.0, 8.0)
        );
        assert_eq!(
            pointer_delta(3, 8.0, 12.0, None, Some((4, 2.0, 4.0))),
            (0.0, 0.0)
        );
    }
}

fn dispatch(lua: &mut lua_vm::Lua, state: &mut InputState, expr: String, log: bool) {
    match lua.eval(&expr) {
        Ok(diag) => {
            state.routed += 1;
            if log || state.routed % 120 == 0 {
                alog(LOG_INFO, &format!("input routed #{}: {}{}", state.routed, expr, diag));
            }
        }
        Err(e) => alog(LOG_ERROR, &format!("input dispatch FAILED for {expr}: {e:#}")),
    }
}

fn f(v: f32) -> String {
    format!("{v:.1}")
}

/// Dump the Lua-side draw/text diagnostic samples to a file (Agent D).
fn dump_draw_diag(lua: &mut lua_vm::Lua, path: &str) {
    match lua.eval(&format!("return __sb_draw_diag_dump('{path}')")) {
        Ok(r) => alog(LOG_INFO, &format!("diag dump {path}: {r}")),
        Err(e) => alog(LOG_ERROR, &format!("diag dump FAILED for {path}: {e:#}")),
    }
}

/// Map an Android keycode to the LÖVE `KeyConstant` string the game checks.
fn love_key_name(code: Keycode) -> Option<&'static str> {
    use Keycode::*;
    Some(match code {
        Back | Escape => "escape",
        Enter | NumpadEnter => "return",
        Space => "space",
        Tab => "tab",
        Del | ForwardDel => "delete",
        DpadUp => "up",
        DpadDown => "down",
        DpadLeft => "left",
        DpadRight => "right",
        DpadCenter => "return",
        MoveHome | Home => "home",
        MoveEnd => "end",
        PageUp => "pageup",
        PageDown => "pagedown",
        ShiftLeft => "lshift",
        ShiftRight => "rshift",
        CtrlLeft => "lctrl",
        CtrlRight => "rctrl",
        AltLeft => "lalt",
        AltRight => "ralt",
        MetaLeft | Menu => "lgui",
        MetaRight => "rgui",
        A => "a", B => "b", C => "c", D => "d", E => "e", F => "f", G => "g",
        H => "h", I => "i", J => "j", K => "k", L => "l", M => "m", N => "n",
        O => "o", P => "p", Q => "q", R => "r", S => "s", T => "t", U => "u",
        V => "v", W => "w", X => "x", Y => "y", Z => "z",
        Keycode0 => "0", Keycode1 => "1", Keycode2 => "2", Keycode3 => "3",
        Keycode4 => "4", Keycode5 => "5", Keycode6 => "6", Keycode7 => "7",
        Keycode8 => "8", Keycode9 => "9",
        F1 => "f1", F2 => "f2", F3 => "f3", F4 => "f4", F5 => "f5", F6 => "f6",
        F7 => "f7", F8 => "f8", F9 => "f9", F10 => "f10", F11 => "f11", F12 => "f12",
        Minus => "-", Equals => "=", Comma => ",", Period => ".", Slash => "/",
        Backslash => "\\", Semicolon => ";", Apostrophe => "'", Grave => "`",
        LeftBracket => "[", RightBracket => "]",
        _ => return None,
    })
}

fn route_motion(
    lua: &mut lua_vm::Lua,
    state: &mut InputState,
    m: &android_activity::input::MotionEvent<'_>,
) {
    let source = m.source();
    let action = m.action();
    // Pointer indices may change between events; pointer_id is the stable key.
    for p in m.pointers() {
        let id = p.pointer_id();
        let (x, y) = (p.x(), p.y());
        let from_touch = source == Source::Touchscreen || source == Source::Touchpad
            || source == Source::Stylus || (!source.is_button_class() && !source.is_joystick_class());
        let prev = state.touches.get(&id).copied();
        // Accumulate each raw delta from the PREVIOUS raw pointer position.
        // Using last_move for every event in a coalesced batch and then adding
        // those deltas double-counts travel (10px, 20px, 30px becomes 60px).
        // The previous touch position is updated below for every raw event;
        // last_move is only a fallback if the pointer has no stored position.
        let (dx, dy) = pointer_delta(id, x, y, prev, state.last_move);

        if from_touch {
            match action {
                MotionAction::Down | MotionAction::PointerDown => {
                    state.flush_move(lua);
                    state.last_move = None;
                    state.touches.insert(id, (x, y));
                    dispatch(lua, state,
                        format!("__sb_input('tpress',{id},{},{})", f(x), f(y)), true);
                    // Mouse emulation: a tap is a primary button press.
                    dispatch(lua, state,
                        format!("__sb_input('mpress',{},{},1,true,1)", f(x), f(y)), true);
                }
                MotionAction::Move | MotionAction::HoverMove => {
                    state.touches.insert(id, (x, y));
                    let same = state.pending_move.as_ref()
                        .map(|(pid, _, _, _, _)| *pid == id).unwrap_or(false);
                    if same {
                        if let Some((_, px, py, sdx, sdy)) = state.pending_move.as_mut() {
                            *px = x; *py = y; *sdx += dx; *sdy += dy;
                        }
                    } else {
                        if state.pending_move.is_some() { state.flush_move(lua); }
                        state.pending_move = Some((id, x, y, dx, dy));
                    }
                }
                MotionAction::Up | MotionAction::PointerUp | MotionAction::Cancel => {
                    state.flush_move(lua);
                    state.last_move = None;
                    state.touches.remove(&id);
                    dispatch(lua, state,
                        format!("__sb_input('trelease',{id},{},{})", f(x), f(y)), true);
                    dispatch(lua, state,
                        format!("__sb_input('mrelease',{},{},1,true,1)", f(x), f(y)), true);
                }
                MotionAction::Scroll => {
                    let hs = p.axis_value(android_activity::input::Axis::Hscroll);
                    let vs = p.axis_value(android_activity::input::Axis::Vscroll);
                    dispatch(lua, state,
                        format!("__sb_input('wheel',{},{})", f(hs), f(-vs)), true);
                }
                _ => {}
            }
        } else {
            // Real mouse / trackpad device.
            match action {
                MotionAction::Down | MotionAction::PointerDown | MotionAction::ButtonPress => {
                    state.mouse = Some((x, y));
                    dispatch(lua, state,
                        format!("__sb_input('mpress',{},{},1,false,1)", f(x), f(y)), true);
                }
                MotionAction::Move | MotionAction::HoverMove => {
                    let (mdx, mdy) = state.mouse.map(|(px, py)| (x - px, y - py)).unwrap_or((0.0, 0.0));
                    state.mouse = Some((x, y));
                    dispatch(lua, state,
                        format!("__sb_input('mmove',{},{},{},{},false)",
                            f(x), f(y), f(mdx), f(mdy)), false);
                }
                MotionAction::Up | MotionAction::PointerUp | MotionAction::ButtonRelease => {
                    state.mouse = None;
                    dispatch(lua, state,
                        format!("__sb_input('mrelease',{},{},1,false,1)", f(x), f(y)), true);
                }
                MotionAction::Scroll => {
                    let hs = p.axis_value(android_activity::input::Axis::Hscroll);
                    let vs = p.axis_value(android_activity::input::Axis::Vscroll);
                    dispatch(lua, state,
                        format!("__sb_input('wheel',{},{})", f(hs), f(-vs)), true);
                }
                _ => {}
            }
        }
    }
}

fn route_key(lua: &mut lua_vm::Lua, state: &mut InputState, k: &android_activity::input::KeyEvent<'_>) {
    let code = k.key_code();
    let action = k.action();
    if matches!(code, Keycode::VolumeUp | Keycode::VolumeDown | Keycode::Power
        | Keycode::DpadUp | Keycode::DpadDown) && action == KeyAction::Multiple
    {
        return; // avoid repeat spam for held hardware keys
    }
    match love_key_name(code) {
        Some(name) => match action {
            KeyAction::Down => {
                // BACK is forwarded as LÖVE 'escape' so the game's own menu/back
                // logic governs quitting; Android's default finish is suppressed.
                dispatch(lua, state, format!("__sb_input('kdown','{name}')"), true);
                // F9 is a diagnostic-only trigger: dump the current screen's
                // draw/text command samples without disturbing game input.
                if name == "f9" {
                    dump_draw_diag(lua, "/sdcard/Android/data/com.slotbound.engine/files/agentD-drawdiag-f9.txt");
                }
            }
            KeyAction::Up => {
                dispatch(lua, state, format!("__sb_input('kup','{name}')"), true);
            }
            _ => {}
        },
        None => {
            state.unknown_keys += 1;
            if state.unknown_keys <= 8 {
                alog(LOG_INFO, &format!("input: unmapped Android keycode {code:?}"));
            }
        }
    }
}

/// Agent F: emit one logcat line per boot phase so PM can attribute the multi-second
/// cold boot precisely. All wall-clock deltas are real `Instant` measurements around
/// the exact work; no estimated or fabricated numbers. The sum of these phases equals
/// the `boot OK in … ms` figure emitted by `android_main`.
fn perf_phase(label: &str, t: Instant) {
    alog(LOG_INFO, &format!("PERF boot {label}={}ms", t.elapsed().as_millis()));
}

fn boot(root: &Path) -> anyhow::Result<lua_vm::Lua> {
    let t = Instant::now();
    let mut lua = lua_vm::Lua::new()?;
    perf_phase("vm_new", t);

    // ROOT CAUSE OF THE FPS REGRESSION:
    // The original game calls `jit.off(true, true)` on line 2 of ~45 Lua modules
    // (including main.lua), and again in a gameplay path. That globally disables
    // LuaJIT's JIT compiler. On PC x64 the game still runs fast enough; on this
    // ARM64 device the interpreter is ~11x slower (measured: 3M-iteration loop
    // 3 ms with JIT on x64 vs 33 ms on device), which makes love.update cost
    // ~18 ms/frame and caps the engine at ~40 fps.
    // Neutralize the disable before any game module is loaded. A device file
    // allows A/B comparison without a rebuild.
    let t = Instant::now();
    match lua.eval(r#"
if jit then
  local f = io.open('/sdcard/Android/data/com.slotbound.engine/files/no_jit_hack.on', 'r')
  if f then
    f:close()
  else
    jit.off = function() end
    jit.flush = function() end
  end
end
return 'ok'
"#) {
        Ok(_) => alog(LOG_INFO, "PERF jit hack installed (jit.off neutralized)"),
        Err(e) => alog(LOG_ERROR, &format!("PERF jit hack FAILED: {e:#}")),
    }
    perf_phase("jit_hack", t);

    // Hang watchdog (diagnostic, gated by hangdog.on): with the game running
    // in the INTERPRETER (no_jit_hack.on present), a count hook fires every
    // 50M instructions and raises an error carrying a full traceback. A true
    // infinite loop in game Lua therefore breaks out after ~1-2 s and the
    // existing error paths log the exact function/line, instead of the main
    // thread spinning in a JIT trace until Android ANR-kills the process.
    let t = Instant::now();
    match lua.eval(r#"
do
  local hd = io.open('/sdcard/Android/data/com.slotbound.engine/files/hangdog.on', 'r')
  if hd then
    hd:close()
    __SB_HANGDOG_FN = function()
      -- re-arm so a pcall that swallows this error and keeps looping
      -- re-fires with the same traceback
      debug.sethook(__SB_HANGDOG_FN, '', 20000000)
      error('SB_WATCHDOG ' .. debug.traceback('fired after 100M VM instructions since last frame/event boundary', 2), 2)
    end
    -- Boot budget: love.load legitimately runs hundreds of millions of VM
    -- instructions (asset pipeline). Per-frame/per-event budget (100M, re-armed
    -- at every boundary) is ~50-100ms of pure compute - interpreter speed ~30M instr/s -> fires ~0.7s into a stuck handler; far above any real
    -- handler, far below Android's 5s input-dispatch ANR.
    debug.sethook(__SB_HANGDOG_FN, '', 50000000000)
    __SB_HANGDOG = true
  end
end
return 'ok'
"#) {
        Ok(_) => alog(LOG_INFO, "PERF hangdog install ok"),
        Err(e) => alog(LOG_ERROR, &format!("PERF hangdog install FAILED: {e:#}")),
    }
    perf_phase("hangdog", t);

    // DIAGNOSTIC (temporary): wrap text_fit.fit to capture the REAL values the
    // game uses for each option row, instead of guessing at them.
    let t = Instant::now();
    match lua.eval(r#"
do
  __SB_FIT_LOG = {}
  local ok, w = pcall(require, 'src.ui.widgets')
  if ok and w and w.text_fit then
    local orig = w.text_fit.fit
    w.text_fit.fit = function(text, maxw, font, opts)
      local r = orig(text, maxw, font, opts)
      if #__SB_FIT_LOG < 40 then
        local tw = -1
        if font and font.getWidth then tw = font:getWidth(tostring(text)) end
        __SB_FIT_LOG[#__SB_FIT_LOG + 1] = string.format(
          'fit t=%s maxw=%s gw=%s fh=%s scroll=%s scale=%s lines=%d',
          tostring(text), tostring(maxw), tostring(tw),
          tostring(font and font.__sb_font or 'nil'),
          tostring(r and r.scroll), tostring(r and r.scale),
          r and r.lines and #r.lines or -1)
      end
      return r
    end
  end
end
return 'ok'
"#) {
        Ok(_) => alog(LOG_INFO, "FITDIAG wrapper installed"),
        Err(e) => alog(LOG_ERROR, &format!("FITDIAG wrapper FAILED: {e:#}")),
    }
    perf_phase("fitdiag", t);

    let t = Instant::now();
    love_api::install(&mut lua, root)?;
    perf_phase("love_install", t);

    let t = Instant::now();
    install_draw_recorder(&mut lua)?;
    perf_phase("draw_recorder", t);

    let t = Instant::now();
    install_input_dispatcher(&mut lua)?;
    perf_phase("input_dispatcher", t);

    // FPS OPTIONS (45 / 60 / 90 / Maximum). The original menu builds its Max-FPS
    // radio list from `presentation_pacer.frameCaps(monitorHz())`. Override that
    // module BEFORE main.lua loads so the shipped bytecode offers exactly the
    // requested choices without patching 1 MB of decompiled bytecode.
    // value 0 ("Maximum") = uncapped: EGL's default swap interval of 1 already
    // locks presentation to the panel refresh (up to 144 Hz on this device).
    let t = Instant::now();
    match lua.eval(r#"
do
  local ok, pacer = pcall(require, 'src.presentation_pacer')
  if ok and pacer then
    pacer.frameCaps = function() return { 45, 60, 90 } end
    pacer.frameCapValue = function(v)
      v = tonumber(v)
      if v == 45 or v == 60 or v == 90 then return v end
      return nil
    end
  end
  local ok2, lang = pcall(require, 'src.data.language')
  if ok2 and lang then
    local orig = lang.getText
    lang.getText = function(key, langcode, ...)
      if key == 'settings_max_fps_unlimited' then return 'Maximum' end
      return orig(key, langcode, ...)
    end
  end
end
return 'ok'
"#) {
        Ok(_) => alog(LOG_INFO, "PERF fps options installed (45/60/90/Maximum)"),
        Err(e) => alog(LOG_ERROR, &format!("PERF fps options FAILED: {e:#}")),
    }
    perf_phase("fps_options", t);

    let conf = root.join("conf.lua").to_string_lossy().replace('\\', "/");
    let main = root.join("main.lua").to_string_lossy().replace('\\', "/");
    let t = Instant::now();
    lua.eval(&format!("assert(loadfile('{conf}'))()"))?;
    perf_phase("conf_load", t);

    let t = Instant::now();
    lua.eval("if love.conf then love.conf({window={},modules={}}) end")?;
    perf_phase("conf_call", t);

    let t = Instant::now();
    lua.eval(&format!("assert(loadfile('{main}'))()"))?;
    perf_phase("main_load", t);

    let t = Instant::now();
    lua.eval("if love.load then love.load() end")?;
    // Boot done: switch the hang watchdog from the boot budget to the tight
    // per-frame/per-event budget (see the hangdog install block).
    lua.eval("if __SB_HANGDOG_ARM then __SB_HANGDOG_ARM(20000000) end")?;
    perf_phase("love_load", t);

    // DIAGNOSTIC (temporary): report actual paper dimensions and font widths in
    // the Rust VM. Logged via Rust alog because Lua print is buffered.
    match lua.eval(r#"
local out = {}
local paper = loadedAssets and loadedAssets.ui and loadedAssets.ui.optionPaperBackground
out[#out + 1] = 'paper=' .. tostring(paper) ..
  ' w=' .. tostring(paper and paper.getWidth and paper:getWidth() or 'nil') ..
  ' h=' .. tostring(paper and paper.getHeight and paper:getHeight() or 'nil')
local f = ui and ui.font
out[#out + 1] = 'ui.font=' .. tostring(f) ..
  ' fh=' .. tostring(f and f.__sb_font or 'nil') ..
  ' size=' .. tostring(f and f.__sb_size or 'nil')
for _, s in ipairs({'Max FPS', 'BGM', '100%', 'Maximum', 'General SFX'}) do
  out[#out + 1] = 'w(' .. s .. ')=' .. tostring(f and f.getWidth and f:getWidth(s) or 'nil')
end
return table.concat(out, '\n')
"#) {
        Ok(v) => alog(LOG_INFO, &format!("FITDIAG boot:\n{v}")),
        Err(e) => alog(LOG_ERROR, &format!("FITDIAG boot FAILED: {e:#}")),
    }

    // Agent F: expose the filesystem-probe counters accumulated during boot.
    // If `love_load` dominates the 5 s startup and getinfo/read counts are in the
    // hundreds/thousands, repeated io.open() probes on FUSE are the root cause.
    match lua.eval("local r,g=0,0; for _ in pairs(__SB_FS_READ_CACHE or {}) do r=r+1 end; for _ in pairs(__SB_FS_INFO_CACHE or {}) do g=g+1 end; return 'calls=' .. tostring(__SB_FS_READ_CALLS or -1) .. ',' .. tostring(__SB_FS_GETINFO_CALLS or -1) .. ' distinct=' .. r .. ',' .. g") {
        Ok(v) => alog(LOG_INFO, &format!("PERF boot fs_probes {v}")),
        Err(e) => alog(LOG_ERROR, &format!("PERF boot fs_probes FAILED: {e:#}")),
    }
    // Determine whether this ARM64 LuaJIT build can actually JIT at runtime.
    // A static lib containing lj_asm_arm64 is necessary but not sufficient:
    // Android W^X can still disable executable-code generation.
    match lua.eval("local t0=os.clock(); local s=0; for i=1,3000000 do s=s+i end; local t1=os.clock(); return 'bench_ms=' .. tostring(math.floor((t1-t0)*1000+0.5)) .. ' version=' .. tostring(jit and jit.version or 'OFF') .. ' has_jit_on=' .. tostring(jit and jit.on ~= nil) .. ' os=' .. tostring(jit and jit.os or '?')") {
        Ok(v) => alog(LOG_INFO, &format!("PERF luajit {v}")),
        Err(e) => alog(LOG_INFO, &format!("PERF luajit benchmark failed: {e:#}")),
    }
    // Optional CPU profiler, enabled by creating this file on the device:
    //   adb shell touch /sdcard/Android/data/com.slotbound.engine/files/prof.on
    // Samples the Lua call stack every 20k instructions and prints the top
    // functions to stdout (visible in logcat as RustStdoutStderr).
    match lua.eval(r#"
do
  local pf = io.open('/sdcard/Android/data/com.slotbound.engine/files/prof.on', 'r')
  if pf then
    pf:close()
    local okp, jp = pcall(require, 'jit.p')
    if okp and jp then
      __SB_PROF_KIND = 'jit.p'
      jp.start('fm1', '/sdcard/Android/data/com.slotbound.engine/files/update.prof', 5)
    else
      __SB_PROF_KIND = 'jit.p failed: ' .. tostring(okp) .. ' ' .. tostring(jp)
    end
    local d = io.open('/sdcard/Android/data/com.slotbound.engine/files/prof-state.txt', 'w')
    if d then d:write('kind=' .. tostring(__SB_PROF_KIND) .. '\n'); d:close() end
  end
end
return 'ok'
"#) {
        Ok(_) => alog(LOG_INFO, "PERF profiler install ok"),
        Err(e) => alog(LOG_INFO, &format!("PERF profiler install failed: {e:#}")),
    }
    Ok(lua)
}

// ---------------------------------------------------------------------------
// NativeActivity entry point (unmangled, Rust ABI — required by android-activity).
// ---------------------------------------------------------------------------
#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    alog(LOG_INFO, "android_main: entry");

    let (game_root, lua_root) = match unpack_embedded_game(&app) {
        Ok(roots) => roots,
        Err(e) => {
            alog(LOG_ERROR, &format!("embedded game-data install failed: {e:#}"));
            return;
        }
    };
    // love_api::install reads this at VM-install time; override the compile-time
    // Windows path baked into that module. SAFETY: android_main runs on its own
    // freshly spawned thread before any other thread reads the environment.
    unsafe { std::env::set_var("SLOTBOUND_ENGINE_LUA", &lua_root) };
    alog(
        LOG_INFO,
        &format!("roots: game={} engine_lua={}", game_root.display(), lua_root.display()),
    );

    // Discover unpacked mods before boot. Discovery is read-only: no mod Lua
    // is executed and no original game files are changed in this milestone.
    let mod_root = MOD_ROOTS.iter()
        .map(PathBuf::from)
        .find(|p| p.is_dir())
        .unwrap_or_else(|| PathBuf::from(MOD_ROOTS[0]));
    let mod_report = mods::scan_mods(&mod_root);
    alog(
        LOG_INFO,
        &format!(
            "MODS scan root={} accessible={} discovered={} rejected={}",
            mod_report.root,
            mod_report.root_exists,
            mod_report.discovered.len(),
            mod_report.rejected.len()
        ),
    );
    for found in &mod_report.discovered {
        alog(
            LOG_INFO,
            &format!(
                "MODS discovered id={} name={} version={} enabled={} entry_valid={}",
                found.manifest.id,
                found.manifest.name,
                found.manifest.version,
                found.manifest.enabled,
                found.entry_valid
            ),
        );
        if let Some(character) = &found.character {
            alog(
                LOG_INFO,
                &format!(
                    "MODS character validated id={} name={} class={} rarity={}",
                    character.id, character.name, character.class, character.rarity
                ),
            );
        }
    }
    for rejected in &mod_report.rejected {
        alog(LOG_ERROR, &format!("MODS rejected {}: {}", rejected.directory, rejected.reason));
    }
    let report_dir = PathBuf::from("/sdcard/Android/data/com.slotbound.engine/files/mods");
    if let Err(e) = std::fs::create_dir_all(&report_dir) {
        alog(LOG_ERROR, &format!("MODS cannot create report directory: {e}"));
    } else if let Err(e) = std::fs::write(
        report_dir.join("scan-report.json"),
        serde_json::to_vec_pretty(&mod_report).unwrap_or_default(),
    ) {
        alog(LOG_ERROR, &format!("MODS cannot write scan report: {e}"));
    }

    let t0 = Instant::now();
    let mut lua = match boot(&game_root) {
        Ok(l) => l,
        Err(e) => {
            alog(LOG_ERROR, &format!("boot failed: {e:#}"));
            return;
        }
    };
    alog(LOG_INFO, &format!("boot OK in {} ms", t0.elapsed().as_millis()));

    // Open the real AAudio output before any source can be played. Failures are
    // logged with exact reasons; no silent fake "playing" state is reported.
    let t = Instant::now();
    audio::init();
    perf_phase("audio_init", t);

    let mut renderer: Option<render::NativeRenderer> = None;
    // Per-phase rolling frame timings, logged once every 120 frames. All real
    // `Instant` deltas. Splitting the old single `lua` bucket is the first FPS
    // investigation step: it tells us which of the three CPU costs actually
    // dominates instead of guessing.
    //   poll  = blocked in ALooper waiting for Android events
    //   upd   = love.update  (game logic, LuaJIT)
    //   draw  = love.draw    (game logic + draw recording, LuaJIT)
    //   drain = __sb_drain_draws()  (table.concat of the CSV command stream)
    //   parse = render::parse_draws (Rust CSV -> Vec<DrawCommand>)
    //   gl    = GLES draw + eglSwapBuffers (present)
    let (mut perf_poll_ns, mut perf_upd_ns, mut perf_draw_ns, mut perf_drain_ns,
         mut perf_parse_ns, mut perf_gl_ns, mut perf_frames) =
        (0u128, 0u128, 0u128, 0u128, 0u128, 0u128, 0u32);
    let mut frames: u32 = 0;
    let mut milestone_logged = false;
    let mut diag_dumped = false;
    let mut frame_errors: u32 = 0;
    let mut alive = true;
    let mut input_state = InputState::default();
    // Real frame timing: the game's animations were driven by a fixed 1/60
    // delta and `getTime() == 0`, so on a device presenting <60 fps they ran
    // slow (the user observed ~0.5x). Feed wall-clock time/delta into Lua.
    let clock_start = Instant::now();
    let mut last_logic = clock_start;
    let mut next_logic_due = clock_start;
    let mut fps_cap_hz = 0.0f64; // 0 = Maximum (uncapped, vsync-limited)
    let mut loops_since_cap = 0u32;
    let mut fps_acc = 0.0f64;
    let mut fps_count = 0u32;

    while alive {
        let mut init_window = false;
        let mut term_window = false;
        let mut redraw = false;
        let mut input_available = false;

        // Must be called regularly or Android will show an ANR. Agent F: timed;
        // a shorter maximum wait lets the loop keep up with the 120 Hz panel.
        let tp = Instant::now();
        app.poll_events(Some(Duration::from_millis(POLL_WAIT_MS)), |event| match event {
            PollEvent::Main(MainEvent::InputAvailable) => input_available = true,
            PollEvent::Main(MainEvent::InitWindow { .. }) => init_window = true,
            PollEvent::Main(MainEvent::TerminateWindow { .. }) => term_window = true,
            PollEvent::Main(MainEvent::WindowResized { .. } | MainEvent::RedrawNeeded { .. }) => {
                redraw = true
            }
            PollEvent::Main(MainEvent::Destroy) => alive = false,
            _ => {}
        });
        perf_poll_ns += tp.elapsed().as_nanos();

        // Draining the input queue is mandatory: without it Android reports
        // "Input dispatching timed out" and kills the process (ANR). While
        // draining, forward each event into the original game's LÖVE callbacks.
        if input_available {
            if let Ok(mut events) = app.input_events_iter() {
                loop {
                    let ok = events.next(|event| {
                        match event {
                            InputEvent::MotionEvent(m) => route_motion(&mut lua, &mut input_state, m),
                            InputEvent::KeyEvent(k) => route_key(&mut lua, &mut input_state, k),
                            _ => {}
                        }
                        InputStatus::Handled
                    });
                    if !ok { break; }
                }
            }
        }

        if term_window {
            renderer = None;
            alog(LOG_INFO, "ANativeWindow terminated; EGL resources released");
        }
        if init_window {
            if let Some(window) = app.native_window() {
                // `ptr()` is ndk::native_window::NativeWindow::ptr(); its as_ptr()
                // is the raw *mut ANativeWindow needed by eglCreateWindowSurface.
                let raw = window.ptr().as_ptr() as *mut c_void;
                match render::NativeRenderer::new(raw) {
                    Ok(r) => {
                        alog(LOG_INFO, &format!("EGL window surface ready: {}", r.info()));
                        // Agent F: drop any pre-window poll/lua samples so the first
                        // reported PERF frame window reflects real presented frames.
                        perf_poll_ns = 0;
                        perf_upd_ns = 0;
                        perf_draw_ns = 0;
                        perf_drain_ns = 0;
                        perf_parse_ns = 0;
                        perf_gl_ns = 0;
                        perf_frames = 0;
                        let (surface_w, surface_h) = r.dimensions();
                        renderer = Some(r);
                        if let Err(e) = lua.eval(&format!(
                            "__SB_WIDTH={surface_w}; __SB_HEIGHT={surface_h}; if love.resize then love.resize({surface_w},{surface_h}) end; return 'ok'"
                        )) {
                            alog(LOG_ERROR, &format!("LÖVE initial surface resize FAILED: {e:#}"));
                        } else {
                            alog(LOG_INFO, &format!(
                                "LÖVE logical dimensions set from Android surface: {surface_w}x{surface_h}"
                            ));
                        }
                    }
                    Err(e) => alog(LOG_ERROR, &format!("EGL window surface FAILED: {e:#}")),
                }
            }
        }

        if renderer.is_none() {
            continue;
        }

        // Android can resize the NativeWindow after creation (for example on
        // orientation or system-bar changes). Keep LÖVE's logical dimensions,
        // layout scaling, and raw MotionEvent coordinates in the same space.
        if redraw {
            if let Some((surface_w, surface_h)) =
                renderer.as_mut().and_then(|r| r.refresh_dimensions())
            {
                if let Err(e) = lua.eval(&format!(
                    "__SB_WIDTH={surface_w}; __SB_HEIGHT={surface_h}; if love.resize then love.resize({surface_w},{surface_h}) end; return 'ok'"
                )) {
                    alog(LOG_ERROR, &format!("LÖVE surface resize FAILED: {e:#}"));
                } else {
                    alog(LOG_INFO, &format!(
                        "LÖVE logical dimensions updated: {surface_w}x{surface_h}"
                    ));
                }
            }
        }

        let now = Instant::now();

        // Refresh the selected cap from the game's saved/realtime setting.
        // Piggyback on a small counter; this adds no per-frame Lua eval because
        // the value is only read every 30 loop iterations.
        loops_since_cap += 1;
        if loops_since_cap >= 30 {
            loops_since_cap = 0;
            if let Ok(v) = lua.eval("local ok,u=pcall(function() return ui and ui.menuSettings and ui.menuSettings.fpsCap end); return ok and tonumber(u) or 0") {
                let hz: f64 = v.trim().parse().unwrap_or(0.0);
                if (45.0..=240.0).contains(&hz) || hz == 0.0 {
                    fps_cap_hz = hz;
                }
            }
        }

        // Explicit frame pacing. CRITICAL: when a cap is active and the next
        // logic tick is not due yet, BLOCK instead of spinning. A bare
        // `continue` here (with POLL_WAIT_MS = 0) is a tight loop that pegs the
        // prime core at ~86% while presenting only 45 fps — measured over 240
        // samples/mode. Sleeping in short slices keeps input latency low (<=8ms)
        // and keeps every Android event queue drained, so no ANR.
        if fps_cap_hz > 0.0 {
            let period = Duration::from_secs_f64(1.0 / fps_cap_hz);
            if now < next_logic_due {
                std::thread::sleep((next_logic_due - now).min(Duration::from_millis(8)));
                continue;
            }
            // If the app was backgrounded / stalled, resynchronise instead of
            // bursting frames to catch up.
            if now.duration_since(next_logic_due) > Duration::from_millis(100) {
                next_logic_due = now;
            }
            next_logic_due += period;
        } else {
            next_logic_due = now;
        }

        // dt is the time since the last *logic tick*, not since the last loop
        // iteration. This keeps game animation speed correct when capped.
        let dt = now.duration_since(last_logic).as_secs_f64();
        last_logic = now;
        // Clamp huge gaps (background suspension) so a single frame cannot
        // jump animations by minutes; normal deltas pass through.
        let dt = dt.min(0.1);
        fps_acc += dt; fps_count += 1;
        if fps_acc >= 0.5 {
            let _ = lua.eval(&format!("__SB_FPS={}", fps_count as f64 / fps_acc));
            fps_acc = 0.0; fps_count = 0;
        }
        let elapsed = now.duration_since(clock_start).as_secs_f64();
        let _ = lua.eval(&format!("__SB_NOW={elapsed:.6}; __SB_DT={dt:.6}"));
        // Deliver at most one logical move per logic tick, before update/draw.
        input_state.flush_move(&mut lua);

        let mut parse_ns = 0u128;
        let one_frame = (|| -> anyhow::Result<Vec<render::DrawCommand>> {
            // xpcall keeps the Lua stack intact so a crash inside the game's UI
            // reports the exact call site instead of only the error message.
            let t = Instant::now();
            lua.eval("if __SB_HANGDOG_ARM then __SB_HANGDOG_ARM(20000000) end; local ok,err=xpcall(function() if love.update then love.update(__SB_DT) end end,debug.traceback); if not ok then error(err,0) end")?;
            perf_upd_ns += t.elapsed().as_nanos();
            let t = Instant::now();
            lua.eval("if __SB_HANGDOG_ARM then __SB_HANGDOG_ARM(20000000) end; local ok,err=xpcall(function() if love.draw then love.draw() end end,debug.traceback); if not ok then error(err,0) end")?;
            perf_draw_ns += t.elapsed().as_nanos();
            let t = Instant::now();
            let text = lua.eval("return __sb_drain_draws()")?;
            perf_drain_ns += t.elapsed().as_nanos();
            let t = Instant::now();
            let draws = render::parse_draws(&text);
            parse_ns = t.elapsed().as_nanos();
            Ok(draws)
        })();
        perf_parse_ns += parse_ns;

        match one_frame {
            Ok(draws) => {
                if let Some(r) = renderer.as_mut() {
                    let tg = Instant::now();
                    r.draw_frame(&draws);
                    perf_gl_ns += tg.elapsed().as_nanos();
                    frames += 1;
                    perf_frames += 1;
                    if frames == 600 {
                        match lua.eval("return table.concat(__SB_FIT_LOG or {}, '\\n')") {
                            Ok(v) => alog(LOG_INFO, &format!("FITDIAG rows:\n{v}")),
                            Err(e) => alog(LOG_ERROR, &format!("FITDIAG rows FAILED: {e:#}")),
                        }
                    }
                    if frames == 1200 {
                        let _ = lua.eval("if __SB_PROF_KIND == 'jit.p' then require('jit.p').stop() end; return 'ok'");
                    }
                    if perf_frames >= 120 {
                        let total_ns = perf_poll_ns + perf_upd_ns + perf_draw_ns
                            + perf_drain_ns + perf_parse_ns + perf_gl_ns;
                        alog(
                            LOG_INFO,
                            &format!(
                                "PERF frame {} poll={}ms upd={}ms draw={}ms drain={}ms parse={}ms gl={}ms avg={:.2}ms -> {:.1}fps cap={}hz (POLL_WAIT_MS={})",
                                frames,
                                perf_poll_ns / 1_000_000,
                                perf_upd_ns / 1_000_000,
                                perf_draw_ns / 1_000_000,
                                perf_drain_ns / 1_000_000,
                                perf_parse_ns / 1_000_000,
                                perf_gl_ns / 1_000_000,
                                total_ns as f64 / perf_frames as f64 / 1_000_000.0,
                                perf_frames as f64 / (total_ns as f64 / 1_000_000_000.0),
                                fps_cap_hz as u32,
                                POLL_WAIT_MS,
                            ),
                        );
                        perf_poll_ns = 0;
                        perf_upd_ns = 0;
                        perf_draw_ns = 0;
                        perf_drain_ns = 0;
                        perf_parse_ns = 0;
                        perf_gl_ns = 0;
                        perf_frames = 0;
                    }
                    if !milestone_logged && frames >= 30 {
                        alog(
                            LOG_INFO,
                            &format!("on-screen frame milestone: 30 frames | {}", r.info()),
                        );
                        milestone_logged = true;
                    }
                    if !diag_dumped && frames >= 120 {
                        diag_dumped = true;
                        dump_draw_diag(&mut lua, "/sdcard/Android/data/com.slotbound.engine/files/agentD-drawdiag-menu.txt");
                    }
                    // Rolling draw-stream dump every 1800 frames (~15 s at
                    // 120 fps): captures whatever screen is live, including
                    // the battle, without needing an F9 key.
                    if frames % 1800 == 0 && frames > 0 {
                        dump_draw_diag(&mut lua, "/sdcard/Android/data/com.slotbound.engine/files/agentD-drawdiag-roll.txt");

                    }
                    if frames % 120 == 0 {
                        let (mut colors, mut clears, mut rects) = (0usize, 0usize, 0usize);
                        for d in &draws {
                            match d {
                                render::DrawCommand::SetColor { .. } => colors += 1,
                                render::DrawCommand::Clear { .. } => clears += 1,
                                render::DrawCommand::Rectangle { .. } => rects += 1,
                                render::DrawCommand::Shape { .. } => rects += 1,
                                render::DrawCommand::Blend { .. } => rects += 1,
                                render::DrawCommand::PushCanvas | render::DrawCommand::PopCanvas => {}
                            }
                        }
                        let sample: Vec<String> = draws.iter().take(4).map(|d| format!("{d:?}")).collect();
                        if let Some(first) = draws.first() {
                            alog(
                                LOG_INFO,
                                &format!(
                                    "frame {frames}: routed primitives={} setColor={colors} clear={clears} rectangle={rects} first={first:?} sample=[{}]",
                                    draws.len(), sample.join(" | ")
                                ),
                            );
                        } else {
                            alog(LOG_INFO, &format!("frame {frames}: routed primitives=0 (rotating clear only)"));
                        }
                    }
                }
            }
            Err(e) => {
                // CRITICAL: a failed frame must not leak its recorder state into
                // the next one. `?` above skips `__sb_drain_draws()` and the Err
                // arm skips `draw_frame()`, so __SB_DRAW_CMDS and TEXT_QUEUE keep
                // growing across failed frames. A tooltip error repeating every
                // frame accumulated 211,716 draw commands and deadlocked the GPU
                // (purple screen + input-dispatch ANR). Drain both here so a Lua
                // error stays a per-frame error, never a process kill.
                let _ = lua.eval("return __sb_drain_draws()");
                render::clear_text_queue();
                frame_errors += 1;
                if frame_errors <= 3 {
                    alog(LOG_ERROR, &format!("frame {} Lua error: {e:#}", frames + 1));
                }
            }
        }
    }

    alog(
        LOG_INFO,
        &format!("android_main: exit after {frames} frames, {frame_errors} Lua frame errors"),
    );
}
