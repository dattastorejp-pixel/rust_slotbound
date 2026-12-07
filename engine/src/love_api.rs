//! Native LÖVE API surface exposed to the game's Lua VM by the Rust engine.
//! Each binding is a no-op or safe deterministic substitute during headless capture;
//! the real renderer/audio implementations replace these in the full engine stage.

use std::path::Path;
use std::os::raw::c_char;

use crate::lua_vm::Lua;

// Declared here (rather than in main.rs) so the new file src/i18n.rs is part of
// this crate without touching the engine entry point.
#[path = "i18n.rs"]
mod i18n;

// NOTE: `assets.rs` is intentionally NOT re-declared here. It is a crate-level
// module in `main.rs`; compiling it twice (as `love_api::asset_pipeline`)
// duplicated `manifest_is_deterministic`, whose two copies raced on the same
// temp dir `sb-assets-test-<pid>` and made `cargo test --release` flaky.
// This file has no call sites into the asset pipeline.

// ---------------------------------------------------------------------------
// FFI texture handles. These are called by the Lua wrappers installed below.
// Declaration only touches CPU-side metadata: no GL calls (no context yet).
// ---------------------------------------------------------------------------

/// Declaring an image must NOT read the whole PNG during boot (that was the
/// 4,930 ms regression). Delegate to Agent B's IHDR-only `sb_tex_declare`; the
/// renderer decodes/uploads lazily on the first frame that actually draws it.
#[unsafe(no_mangle)]
pub extern "C" fn sb_tex_new_image(path: *const c_char, len: usize) -> u64 {
    crate::render::sb_tex_declare(path as *const u8, len)
}

#[unsafe(no_mangle)]
pub extern "C" fn sb_tex_new_canvas(w: u32, h: u32, dpi: f32) -> u64 {
    crate::render::declare_canvas(w.max(1), h.max(1), dpi)
}

#[unsafe(no_mangle)]
pub extern "C" fn sb_tex_dpi(handle: u64) -> f32 {
    match crate::render::texture_store().lock().unwrap().textures.get(&handle) {
        Some(t) if t.is_canvas && t.dpi_scale > 0.0 => t.dpi_scale,
        _ => 1.0,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sb_tex_w(handle: u64) -> u32 {
    crate::render::texture_size(handle).map(|p| p.0).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn sb_tex_h(handle: u64) -> u32 {
    crate::render::texture_size(handle).map(|p| p.1).unwrap_or(0)
}

/// Install the minimal `love` table and deterministic engine facts into the VM.
/// Called before `conf.lua`/`main.lua`, exactly like the LÖVE boot sequence.
pub fn install(lua: &mut Lua, root: &Path) -> anyhow::Result<()> {
    // Parse/prime the shipped i18n JSON in Rust before any Lua runs.
    i18n::init(root);

    let root = root.to_string_lossy().replace('\\', "/");
    let engine_lua = std::env::var("SLOTBOUND_ENGINE_LUA")
        .unwrap_or_else(|_| format!("{}/lua", env!("CARGO_MANIFEST_DIR").replace('\\', "/")))
        .replace('\\', "/");
    lua.eval(&format!(
        "love = love or {{}}\n\
         love.filesystem = love.filesystem or {{}}\n\
         package.path = '{engine_lua}/?.lua;{root}/?.lua;{root}/?/init.lua;' .. package.path\n\
         SLOTBOUND_ROOT = '{root}'\n\
         -- Writable save area, parallel to the immutable game tree. The game's\n\
         -- save.lua verifies writes by reading them back (save.lua:762), so both\n\
         -- read and write must consult this directory first.\n\
         SLOTBOUND_SAVE_DIR = SLOTBOUND_ROOT:gsub('/game$', '/save')\n\
         -- Agent F: cheap call counters (one integer increment per probe). lib.rs\n\
         -- reads these at the end of boot so PM can tell whether repeated io.open\n\
         -- probes on the FUSE-backed /sdcard tree dominate love.load(). No behaviour\n\
         -- change; the increment costs a few nanoseconds per call.\n\
         __SB_FS_READ_CALLS = 0\n\
         __SB_FS_GETINFO_CALLS = 0\n\
         -- The shipped game queries the same asset paths thousands of times in\n\
         -- love.load(); every io.open on the FUSE-backed /sdcard tree is slow.\n\
         -- The game tree is immutable at runtime, so memoise both existence and\n\
         -- contents. `false` is the cached \"missing\" marker (nil = not cached).\n\
         __SB_FS_INFO_CACHE = {{}}\n\
         __SB_FS_READ_CACHE = {{}}\n\
         love.filesystem.read = function(p, count)\n\
           __SB_FS_READ_CALLS = __SB_FS_READ_CALLS + 1\n\
           local k = tostring(p)\n\
           -- Save-dir files take priority over the cached immutable asset tree.\n\
           -- Save files are top-level names; every asset path contains a slash,\n\
           -- so skip the extra open for the thousands of asset reads at boot.\n\
           if not k:match('/') then\n\
             local sf = io.open(SLOTBOUND_SAVE_DIR .. '/' .. k, 'rb')\n\
             if sf then\n\
               local d = sf:read(count or '*a'); sf:close(); return d\n\
             end\n\
           end\n\
           local c = __SB_FS_READ_CACHE[k]\n\
           if c ~= nil then return c or nil end\n\
           local f = io.open(SLOTBOUND_ROOT .. '/' .. k, 'rb')\n\
           if not f then __SB_FS_READ_CACHE[k] = false; return nil end\n\
           local d = f:read('*a'); f:close()\n\
           __SB_FS_READ_CACHE[k] = d\n\
           return d\n\
         end\n\
         love.filesystem.getInfo = function(p)\n\
           __SB_FS_GETINFO_CALLS = __SB_FS_GETINFO_CALLS + 1\n\
           local k = tostring(p)\n\
           -- Saves live in the writable dir, not the immutable game tree.\n\
           if not k:match('/') then\n\
             local sf = io.open(SLOTBOUND_SAVE_DIR .. '/' .. k, 'rb')\n\
             if sf then\n\
               local n = sf:seek('end'); sf:close()\n\
               return {{ size = tonumber(n) or 0, type = 'file', modtime = 0 }}\n\
             end\n\
           end\n\
           local c = __SB_FS_INFO_CACHE[k]\n\
           if c ~= nil then if c then return c else return nil end end\n\
           local f = io.open(SLOTBOUND_ROOT .. '/' .. k, 'rb')\n\
           if not f then __SB_FS_INFO_CACHE[k] = false; return nil end\n\
           local n = f:seek('end'); f:close()\n\
           local info = {{ size = tonumber(n) or 0, type = 'file', modtime = 0 }}\n\
           __SB_FS_INFO_CACHE[k] = info\n\
           return info\n\
         end"
    ))?;
    lua.eval(
        r#"
-- LuaJIT 2.1 has no `utf8` library; render.lua requires it as soon as a real
-- battle starts (render.lua:19693/19705 use utf8.len / utf8.offset). Provide the
-- Lua 5.3 subset the game actually calls so combat can boot.
if not package.preload['utf8'] then
  package.preload['utf8'] = function()
    local M = {}
    local function width(b)
      if b < 0x80 then return 1 end
      if b < 0xE0 then return 2 end
      if b < 0xF0 then return 3 end
      return 4
    end
    function M.len(s, i, j)
      i, j = i or 1, j or #s
      local n, p = 0, i
      while p <= j do
        local b = s:byte(p)
        if not b then return nil, p end
        local w = width(b)
        if p + w - 1 > j then return nil, p end
        n, p = n + 1, p + w
      end
      return n
    end
    function M.offset(s, n, i)
      n, i = n or 1, i or 1
      if n == 0 then return i end
      if n < 0 then
        local starts, p = {}, 1
        while p <= #s do starts[#starts + 1] = p; p = p + width(s:byte(p)) end
        local k = #starts + n + 1
        return starts[k] or nil
      end
      local p, k = i, 1
      while p <= #s do
        if k == n then return p end
        p, k = p + width(s:byte(p)), k + 1
      end
      return nil
    end
    function M.charpattern() return '.[\128-\191]*' end
    function M.char(...)
      local out = {}
      for k = 1, select('#', ...) do
        local c = select(k, ...)
        if c then
          if c < 0x80 then out[#out+1] = string.char(c)
          elseif c < 0x800 then
            out[#out+1] = string.char(0xC0 + math.floor(c / 0x40), 0x80 + c % 0x40)
          elseif c < 0x10000 then
            out[#out+1] = string.char(0xE0 + math.floor(c / 0x1000),
              0x80 + math.floor(c / 0x40) % 0x40, 0x80 + c % 0x40)
          else
            out[#out+1] = string.char(0xF0 + math.floor(c / 0x40000),
              0x80 + math.floor(c / 0x1000) % 0x40,
              0x80 + math.floor(c / 0x40) % 0x40, 0x80 + c % 0x40)
          end
        end
      end
      return table.concat(out)
    end
    function M.codepoint(s, i, j)
      i, j = i or 1, j or i or 1
      local out = {}
      local p = i
      while p <= j and p <= #s do
        local b, w = s:byte(p), width(s:byte(p))
        local cp = b
        if w == 2 then cp = (b - 0xC0) * 0x40 + s:byte(p+1) - 0x80
        elseif w == 3 then cp = (b - 0xE0) * 0x1000 + (s:byte(p+1) - 0x80) * 0x40 + s:byte(p+2) - 0x80
        elseif w == 4 then cp = (b - 0xF0) * 0x40000 + (s:byte(p+1) - 0x80) * 0x1000 + (s:byte(p+2) - 0x80) * 0x40 + s:byte(p+3) - 0x80 end
        out[#out+1] = cp; p = p + w
      end
      return unpack(out)
    end
    function M.codes(s)
      local p = 1
      return function()
        if p > #s then return nil end
        local cp = M.codepoint(s, p)
        p = p + width(s:byte(p))
        return p, cp
      end
    end
    return M
  end
end

love = love or {}
love.graphics = love.graphics or {}
love.window = love.window or {}
love.audio = love.audio or {}
love.filesystem = love.filesystem or {}
love.timer = love.timer or {}
love.math = love.math or {}
love.system = love.system or {}
love.mouse = love.mouse or {}
love.keyboard = love.keyboard or {}
love.touch = love.touch or {}
love.data = love.data or {}

local function n0() return 0 end
local function n1() return 1 end
local function no() return false end
local function empty() return {} end
local function noop() end

-- Logical window dimensions start with a safe boot fallback, then the
-- Android renderer replaces them with the actual ANativeWindow surface size.
-- Keeping these values shared avoids layout/hit-test coordinates disagreeing
-- with the surface that receives raw Android MotionEvent pixels.
__SB_WIDTH = tonumber(__SB_WIDTH) or 2880
__SB_HEIGHT = tonumber(__SB_HEIGHT) or 1800
love.graphics.getWidth = function() return __SB_WIDTH end
love.graphics.getHeight = function() return __SB_HEIGHT end
love.graphics.getDimensions = function() return __SB_WIDTH, __SB_HEIGHT end
love.graphics.getDPIScale = function() return 1 end
-- LÖVE getColor() returns the four components of the current colour. The game
-- alpha-modulates it for fades - flow.lua:8139 fadePlate does
-- setColor(getColor()) with a scaled alpha during the menu wall transition.
-- The metatable fallback returned only 1, so the game called
-- setColor(1, nil, nil, nil*fade): the nils coerced to 1 (opaque white) and
-- the CSV recorder dropped the line - the wall rendered as a solid block.
love.graphics.getColor = function()
  local c = __SB_CUR_COLOR
  if type(c) ~= 'table' then return 1, 1, 1, 1 end
  return tonumber(c[1]) or 1, tonumber(c[2]) or 1,
         tonumber(c[3]) or 1, tonumber(c[4]) or 1
end
love.graphics.getCanvasFormats = function()
  return { rgba8 = true, rgba16f = true, rgba32f = true,
           depth24stencil8 = true, stencil8 = true }
end
love.graphics.getStats = function()
  return { drawcalls = 0, canvases = 0, images = 0, fonts = 0, texturememory = 0 }
end
local function engine_obj()
  local t = {
    getDimensions = function() return 1, 1 end,
    getSize = function() return 1, 1 end,
    getWidth = n1, getHeight = n1,
    getPixel = function() return 0, 0, 0, 255 end,
    getString = function() return '' end
  }
  return setmetatable(t, { __index = function(_, k)
    if tostring(k):match('^get') or tostring(k):match('^is') then return n1 end
    return noop
  end})
end
love.graphics.newImage = engine_obj
love.graphics.newCanvas = engine_obj
love.graphics.newFont = engine_obj
love.graphics.newText = engine_obj
love.graphics.newShader = engine_obj
love.graphics.newQuad = engine_obj

love.window.getMode = function()
  return __SB_WIDTH, __SB_HEIGHT, { fullscreen = true, vsync = 1, borderless = true,
    resizable = false, highdpi = true, usedpiscale = false, msaa = 0,
    stencil = false, refreshrate = 120, x = 0, y = 0 }
end
love.window.getDesktopDimensions = function() return __SB_WIDTH, __SB_HEIGHT end
love.window.getDimensions = function() return __SB_WIDTH, __SB_HEIGHT end
love.window.getVSync = function() return 1 end
love.window.getFullscreen = function() return true end
love.window.hasFocus = function() return true end

-- Real wall-clock timing, fed by android_main each frame. Fixed values here
-- made every game animation advance by frame count, i.e. ~0.5x at low fps.
love.timer.getTime = function() return __SB_NOW or 0 end
love.timer.getDelta = function() return __SB_DT or 1/60 end
love.timer.getFPS = function() return __SB_FPS or 60 end

love.system.getOS = function() return 'Android' end
-- Real PRNG, mixing done in Rust (src/rng.rs): the device LuaJIT is a Lua 5.1
-- parser, so a pure-Lua splitmix64 with 5.2 bitwise operators cannot compile
-- there. The previous stub returned 0.5/1/a, degenerating every menu particle
-- and random effect into fixed values. State round-trips through an exact
-- hi/lo pair so no 64-bit value passes through a rounding Lua double.
__SB_RNG_STASH = nil
love.math.random = function(a, b)
  if a == nil then return __SB_RNG_U01() end
  if b == nil then
    a = math.floor(tonumber(a) or 1)
    if a <= 1 then return 1 end
    return 1 + math.floor(__SB_RNG_U01() * a) % a
  end
  a, b = math.floor(tonumber(a) or 1), math.floor(tonumber(b) or a)
  if b < a then a, b = b, a end
  local span = b - a + 1
  if span <= 0 then return a end
  return a + math.floor(__SB_RNG_U01() * span) % span
end
love.math.setRandomState = function(state)
  if __SB_RNG_STASH and __SB_RNG_STASH[3] == state then
    __SB_RNG_SET_STATE(__SB_RNG_STASH[1], __SB_RNG_STASH[2])
  else
    local v = math.floor(tonumber(state) or 0)
    local hi = math.floor(v / 4294967296.0)
    local lo = v - hi * 4294967296.0
    __SB_RNG_SET_STATE(hi, lo)
  end
  return true
end
love.math.getRandomState = function()
  local hi, lo = __SB_RNG_STATE_HI(), __SB_RNG_STATE_LO()
  __SB_RNG_STASH = { hi, lo, hi * 4294967296.0 + lo }
  return __SB_RNG_STASH[3]
end
love.math.noise = function(x, y)
  -- Compact value noise with smoothstep interpolation: smooth, deterministic,
  -- lattice-aligned - close enough for the game's three decorative call sites.
  local h1 = function(n)
    local z = math.floor(n) % 40503 + 1
    return (math.sin(z * 12.9898 + x * 78.233) * 43758.5453) % 1
  end
  local ix = math.floor(x)
  local fx = x - ix
  local sx = fx * fx * (3 - 2 * fx)
  local a, b = h1(ix), h1(ix + 1)
  local v = a + (b - a) * sx
  if y ~= nil then
    local iy = math.floor(y)
    local fy = y - iy
    local sy = fy * fy * (3 - 2 * fy)
    local c = h1(ix + iy * 57 + 1)
    local d = h1(ix + 1 + iy * 57 + 1)
    local v2 = c + (d - c) * sx
    v = v + (v2 - v) * sy
  end
  return v - 0.5
end
love.math.newRandomGenerator = function(seed)
  local h = __SB_RNG_GEN_NEW(seed and tonumber(seed) or (0 / 0))
  local gen = {}
  gen.random = function(_, a, b)
    if a == nil then return __SB_RNG_GEN_U01(h) end
    a = math.floor(tonumber(a) or 1)
    if b == nil then
      if a <= 1 then return 1 end
      return 1 + math.floor(__SB_RNG_GEN_U01(h) * a) % a
    end
    b = math.floor(tonumber(b) or a)
    if b < a then a, b = b, a end
    local span = b - a + 1
    if span <= 0 then return a end
    return a + math.floor(__SB_RNG_GEN_U01(h) * span) % span
  end
  gen.randomNoSeed = gen.random
  gen.setSeed = function(_, v) __SB_RNG_GEN_SEED(h, tonumber(v) or 1) end
  gen.getSeed = function() return __SB_RNG_GEN_STATE(h) end
  gen.getRandomSeed = gen.getSeed
  return setmetatable(gen, {__index = function() return noop end})
end

love.filesystem.getIdentity = function() return 'slotbound_full' end
love.filesystem.getSaveDirectory = function() return '.' end
love.filesystem.isFused = function() return false end
-- The game loads every UI font as FileData: love.filesystem.read(fnt) ->
-- newFileData(text, path) -> love.graphics.newFont(fileData)
-- (src/ui/config.lua:1526-1547), and font_resolver.lua:182 calls
-- fileData:getFilename(). Without this shim those fonts came back as
-- handle-0 tables and every width-dependent layout (text_fit scroll flag,
-- right-aligned "100%", bottom-icon gaps) used the fake #str*9 width.
love.filesystem.newFileData = function(content, filename)
  if type(content) ~= 'string' or type(filename) ~= 'string' or filename == '' then
    return nil
  end
  -- NOTE: this Lua chunk is embedded as a plain raw Rust string (no Rust
  -- format!), so single braces are literal here.
  local fd = { __sb_fd = content, __sb_fd_path = filename }
  return setmetatable(fd, { __index = function(t, k)
    if k == 'getFilename' then
      return function() return rawget(t, '__sb_fd_path') end
    elseif k == 'getSize' then
      return function() return #rawget(t, '__sb_fd') end
    elseif k == 'getString' or k == 'getData' or k == 'getStringData' then
      return function() return rawget(t, '__sb_fd') end
    elseif k == 'getExtension' then
      return function() return (rawget(t, '__sb_fd_path'):match('%.(%w+)$') or '') end
    elseif k == 'typeOf' then
      return function(_, s) return s == 'Data' or s == 'FileData' end
    end
    return noop
  end})
end
-- Real save persistence. The corpus verifies each write by reading the file
-- back (save.lua:762); a no-op `return true` made every save silently fail and
-- settings reset on relaunch. Files go under the app-writable save directory.
-- The corpus finalises saves with os.rename("save_fallback.tmp",
-- "save_fallback.dat") using relative names (save.lua:688). On Android those
-- resolve against the process CWD, not the save dir, so the rename silently
-- failed and every session started from defaults. Resolve relative paths here.
local __SB_OS_RENAME, __SB_OS_REMOVE = os.rename, os.remove
local function __sb_save_path(p)
  if type(p) ~= 'string' or p:match('^/') then return p end
  return SLOTBOUND_SAVE_DIR .. '/' .. p
end
os.rename = function(from, to)
  return __SB_OS_RENAME(__sb_save_path(from), __sb_save_path(to))
end
os.remove = function(p) return __SB_OS_REMOVE(__sb_save_path(p)) end

love.filesystem.write = function(path, data)
  local name = tostring(path)
  local full = SLOTBOUND_SAVE_DIR .. '/' .. name
  local parent = full:match('^(.*)/[^/]+$')
  if parent then __SB_MKDIR(parent, #parent) end
  local f = io.open(full, 'wb')
  if not f then return false end
  local ok = pcall(function() assert(f:write(data)); assert(f:flush()) end)
  f:close()
  return ok
end

love.audio.newSource = engine_obj
love.image = love.image or {}
love.image.newImageData = engine_obj
love.video = love.video or {}
love.joystick = love.joystick or {}
love.gamepad = love.gamepad or {}
for _, name in ipairs({'graphics','window','audio','filesystem','timer','math',
                       'system','mouse','keyboard','touch','data','image','video',
                       'joystick','gamepad'}) do
  setmetatable(love[name], { __index = function(_, k)
    if tostring(k):match('^get') or tostring(k):match('^is') then return n1 end
    return noop
  end})
end
love.mouse.getPosition = function() return 0, 0 end
love.mouse.isDown = no
love.keyboard.isDown = no
love.touch.getTouches = empty
love.data.encode = function() return '' end
love.data.decode = function() return '' end
love.data.hash = function() return '' end
return 'ok'
"#,
    )?;

    // Rust-backed i18n binding. The engine shim (lua/src/data/language.lua)
    // calls these three Lua wrappers; each casts directly to the no_mangle
    // C-ABI entry points in src/i18n.rs, so no lua_State* plumbing is needed.
    lua.eval(&format!(
        r#"
local ffi = require('ffi')
local cast = ffi.cast
__SB_GET   = cast('const char* (*)(const char*, const char*, const char*)', {})
__SB_LOOKUP = cast('const char* (*)(const char*, const char*)', {})
__SB_CHUNK = cast('const char* (*)(const char*)', {})
local function str(p)
  if p == nil then return nil end
  return ffi.string(p)
end
__sb_i18n_get = function(key, lang, dflt)
  local d = nil
  if dflt ~= nil then d = tostring(dflt) end
  return str(__SB_GET(key, lang, d))
end
__sb_i18n_lookup = function(key, lang)
  return str(__SB_LOOKUP(key, lang))
end
__sb_i18n_lua_chunk = function(lang)
  return str(__SB_CHUNK(lang))
end
return 'ok'
"#,
        i18n::sb_i18n_get as *const () as usize,
        i18n::sb_i18n_lookup as *const () as usize,
        i18n::sb_i18n_lua_chunk as *const () as usize,
    ))?;

    // C3/RNG: love.math shims call these; the mixing lives in Rust because
    // the device LuaJIT is a 5.1 parser (5.2 bitwise operators fail to load).
    lua.eval(&format!(
        r#"
local ffi_rng = require('ffi')
local cast = ffi_rng.cast
__SB_RNG_U01        = cast('double (*)()', {})
__SB_RNG_SET_SEED   = cast('void (*)(double)', {})
__SB_RNG_STATE_HI   = cast('uint32_t (*)()', {})
__SB_RNG_STATE_LO   = cast('uint32_t (*)()', {})
__SB_RNG_SET_STATE  = cast('void (*)(uint32_t, uint32_t)', {})
__SB_RNG_GEN_NEW    = cast('uint64_t (*)(double)', {})
__SB_RNG_GEN_U01    = cast('double (*)(uint64_t)', {})
__SB_RNG_GEN_SEED   = cast('void (*)(uint64_t, double)', {})
__SB_RNG_GEN_STATE  = cast('double (*)(uint64_t)', {})
return 'ok'
"#,
        crate::rng::sb_rng_u01 as *const () as usize,
        crate::rng::sb_rng_set_seed as *const () as usize,
        crate::rng::sb_rng_state_hi as *const () as usize,
        crate::rng::sb_rng_state_lo as *const () as usize,
        crate::rng::sb_rng_set_state as *const () as usize,
        crate::rng::sb_rng_gen_new as *const () as usize,
        crate::rng::sb_rng_gen_u01 as *const () as usize,
        crate::rng::sb_rng_gen_seed as *const () as usize,
        crate::rng::sb_rng_gen_state as *const () as usize,
    ))?;

    install_render_bindings(lua)?;
    install_audio_bindings(lua)?;
    Ok(())
}

/// Replace the no-op `love.audio.newSource` with real decoded sources backed by
/// the AAudio mixer in `src/audio.rs`. Every method maps to a C-ABI entry point;
/// when a decode fails, `newSource` returns nil (LÖVE's own failure branch).
fn install_audio_bindings(lua: &mut Lua) -> anyhow::Result<()> {
    lua.eval(&format!(
        r#"
local ffi = require('ffi')
local cast = ffi.cast
__SB_AUDIO_NEW      = cast('uint64_t (*)(const char*, size_t)', {})
__SB_AUDIO_PLAY     = cast('void (*)(uint64_t)', {})
__SB_AUDIO_STOP     = cast('void (*)(uint64_t)', {})
__SB_AUDIO_PAUSE    = cast('void (*)(uint64_t)', {})
__SB_AUDIO_VOL      = cast('void (*)(uint64_t, float)', {})
__SB_AUDIO_LOOP     = cast('void (*)(uint64_t, int32_t)', {})
__SB_AUDIO_ISPLAY   = cast('int32_t (*)(uint64_t)', {})
__SB_AUDIO_MASTER   = cast('void (*)(float)', {})
__SB_AUDIO_STOPALL  = cast('void (*)()', {})
__SB_AUDIO_NEW_PCM  = cast('uint64_t (*)(uint64_t, float, uint32_t)', {})
__SB_AUDIO_PCM_SET  = cast('void (*)(uint64_t, size_t, float)', {})
__SB_AUDIO_PCM_GET  = cast('float (*)(uint64_t, size_t)', {})
__SB_AUDIO_PITCH    = cast('void (*)(uint64_t, float)', {})
__SB_AUDIO_TELL     = cast('double (*)(uint64_t)', {})
__SB_AUDIO_SEEK     = cast('void (*)(uint64_t, double)', {})
__SB_AUDIO_DUR      = cast('double (*)(uint64_t)', {})
__SB_AUDIO_CLONE    = cast('uint64_t (*)(uint64_t)', {})

local function audio_source(h)
  -- Cache the method closures ONCE per source. The previous __index allocated a
  -- fresh closure on every src:setVolume()/src:isPlaying() call; the game calls
  -- these every frame and the JIT profile showed ~53% of samples inside them.
  -- Additionally skip FFI volume/loop calls when the value did not change —
  -- the game re-applies the same BGM/SFX mix every frame.
  local last_vol, last_loop = nil, nil
  local methods = {{
    play       = function() __SB_AUDIO_PLAY(h) end,
    stop       = function() __SB_AUDIO_STOP(h) end,
    pause      = function() __SB_AUDIO_PAUSE(h) end,
    -- Method-call convention: the game calls src:setVolume(v) (62 colon
    -- sites). function(v) bound SELF to v, tonumber(self)=nil -> volume
    -- locked at 1 -> the BGM/SFX sliders changed nothing audibly.
    setVolume  = function(a, b)
      local v = tonumber(b ~= nil and b or a) or 1
      if last_vol ~= v then last_vol = v; __SB_AUDIO_VOL(h, v) end
    end,
    setLooping = function(a, b)
      local l = (b ~= nil and b or a) and 1 or 0
      if last_loop ~= l then last_loop = l; __SB_AUDIO_LOOP(h, l) end
    end,
    isPlaying  = function() return __SB_AUDIO_ISPLAY(h) ~= 0 end,
    getVolume  = function() return last_vol or 1 end,
    setPitch   = function(a, b) __SB_AUDIO_PITCH(h, tonumber(b ~= nil and b or a) or 1) end,
    getPitch   = function() return 1 end,
    -- play() keeps pos when the voice is mid-stream, so it doubles as resume.
    resume     = function() __SB_AUDIO_PLAY(h) end,
    seek       = function(a, b) __SB_AUDIO_SEEK(h, tonumber(b ~= nil and b or a) or 0) end,
    tell       = function() return __SB_AUDIO_TELL(h) end,
    getDuration= function() return __SB_AUDIO_DUR(h) end,
    clone      = function()
      local nh = tonumber(__SB_AUDIO_CLONE(h)) or 0
      if nh == 0 then return nil end
      return audio_source(nh)
    end,
    getType    = function() return 'static' end,
  }}
  return setmetatable({{ __sb_audio = h }}, {{ __index = methods }})
end

love.audio = love.audio or {{}}
love.audio.newSource = function(p, kind)
  if type(p) == 'table' and p.__sb_audio then return p end
  -- Procedural sources: love.sound.newSoundData(...) fills a real mixer voice
  -- (sb_audio_new_pcm); the game then plays it with the normal method set.
  if type(p) == 'table' and p.__sb_pcm_id then return audio_source(p.__sb_pcm_id) end
  if type(p) ~= 'string' or p == '' then return nil end
  local full = p
  if not full:match('^/') then full = SLOTBOUND_ROOT .. '/' .. full end
  local h = tonumber(__SB_AUDIO_NEW(full, #full)) or 0
  if h == 0 then return nil end
  return audio_source(h)
end
love.audio.setVolume = function(v) __SB_AUDIO_MASTER(tonumber(v) or 1) end
love.audio.stop = function() __SB_AUDIO_STOPALL() end

-- love.sound.newSoundData(frames, rate, bits, channels) -> SoundData backed by
-- a real mixer voice buffer; procedural_audio.lua synthesises UI/battle SFX
-- with setSample() and then plays them through newSource(sd, 'static').
love.sound = love.sound or {{}}
love.sound.newSoundData = function(frames, rate, bits, channels)
  local h = tonumber(__SB_AUDIO_NEW_PCM(
    tonumber(frames) or 0, tonumber(rate) or 44100, tonumber(channels) or 1)) or 0
  if h == 0 then return nil end
  local sd = {{ __sb_pcm_id = h }}
  return setmetatable(sd, {{
    __index = function(t, k)
      if k == 'setSample' then
        return function(_, i, v) __SB_AUDIO_PCM_SET(h, tonumber(i) or 0, tonumber(v) or 0) end
      elseif k == 'getSample' then
        return function(_, i) return __SB_AUDIO_PCM_GET(h, tonumber(i) or 0) end
      elseif k == 'getSampleCount' then
        return function() return math.floor(tonumber(frames) or 0) end
      elseif k == 'getSampleRate' then
        return function() return tonumber(rate) or 44100 end
      elseif k == 'getChannels' then
        return function() return tonumber(channels) or 1 end
      elseif k == 'getBitDepth' then
        return function() return tonumber(bits) or 16 end
      elseif k == 'typeOf' then
        return function(_, s) return s == 'SoundData' or s == 'Data' end
      end
      -- Unknown keys MUST be nil: newSource() probes `p.__sb_audio` first and
      -- a truthy fallback would make it treat the SoundData itself as a source.
      return nil
    end,
  }})
end
return 'ok'
"#,
        crate::audio::sb_audio_new as *const () as usize,
        crate::audio::sb_audio_play as *const () as usize,
        crate::audio::sb_audio_stop as *const () as usize,
        crate::audio::sb_audio_pause as *const () as usize,
        crate::audio::sb_audio_set_volume as *const () as usize,
        crate::audio::sb_audio_set_looping as *const () as usize,
        crate::audio::sb_audio_is_playing as *const () as usize,
        crate::audio::sb_audio_set_master as *const () as usize,
        crate::audio::sb_audio_stop_all as *const () as usize,
        crate::audio::sb_audio_new_pcm as *const () as usize,
        crate::audio::sb_audio_pcm_set as *const () as usize,
        crate::audio::sb_audio_pcm_get as *const () as usize,
        crate::audio::sb_audio_set_pitch as *const () as usize,
        crate::audio::sb_audio_tell as *const () as usize,
        crate::audio::sb_audio_seek as *const () as usize,
        crate::audio::sb_audio_duration as *const () as usize,
        crate::audio::sb_audio_clone as *const () as usize,
    ))?;
    Ok(())
}

/// Replace the no-op `newImage` / `newCanvas` / `newFont` stubs with FFI-backed
/// handles into the Rust texture store, record the draw primitives the renderer
/// needs (images, canvases, transforms), and capture real text via Agent B's
/// `sb_text_capture` queue.
fn install_render_bindings(lua: &mut Lua) -> anyhow::Result<()> {
    lua.eval(&format!(
        r#"
local ffi = require('ffi')
local cast = ffi.cast
__SB_DRAW_CMDS = __SB_DRAW_CMDS or {{}}
-- Agent D diagnostics: stable handle->source-path map plus bounded samples of
-- every recorded draw and every captured text draw. Dumped to a file so the
-- on-device command stream can be audited without a debugger.
__SB_TEX_PATHS = {{}}
__SB_DRAW_DIAG = {{}}
__SB_TEXT_DIAG = {{}}
local function diag(line, t)
  if #t < 3000 then t[#t + 1] = line end
end
__SB_NEW_IMAGE = cast('uint64_t (*)(const char*, size_t)', {})
__SB_NEW_CANVAS = cast('uint64_t (*)(uint32_t, uint32_t, float)', {})
__SB_TEX_W = cast('uint32_t (*)(uint64_t)', {})
__SB_TEX_H = cast('uint32_t (*)(uint64_t)', {})
__SB_TEX_DPI = cast('float (*)(uint64_t)', {})
-- Real alpha sampling for pixel-accurate hover/hit tests (monster head,
-- stage cards). -1 means the source pixels are unavailable; callers then
-- fall back to the old opaque answer so legacy hit tests keep working.
__SB_IMG_PIXEL = cast('int64_t (*)(uint64_t, int32_t, int32_t)', {})
-- Writable save directory creation (love.filesystem.write).
__SB_MKDIR = cast('int (*)(const char*, size_t)', {})
-- Agent B FFI: BMFont parsing + per-frame dynamic text capture.
__SB_FONT_NEW = cast('uint64_t (*)(const char*, size_t)', {})
-- rot/sx/sy/ox/oy carry the LÖVE print block transform (menu-button labels
-- print with a centred origin + labelScale; text_fit prints with fit scales).
__SB_TEXT_CAPTURE = cast('void (*)(const char*, size_t, uint64_t, float, float, float, float, float, float, float, float, float, float, float)', {})
-- Exact BMFont advance width so the game's right/centre-aligned labels land
-- where it computes them (the #chars*size approximation overlapped "100%").
__SB_FONT_TEXT_WIDTH = cast('float (*)(uint64_t, const char*, size_t)', {})
-- BMFont `common lineHeight` in atlas pixels; LÖVE Font:getHeight() returns it
-- and the game centres option rows on that value (main.lua:17192).
__SB_FONT_LINE_HEIGHT = cast('float (*)(uint64_t)', {})
-- Current font/colour tracked so print() can supply font handle and tint.
__SB_CUR_FONT = nil
__SB_CUR_COLOR = __SB_CUR_COLOR or {{ 1, 1, 1, 1 }}
function __sb_set_color(a, b, c, d)
  if type(a) == 'table' then a, b, c, d = a[1], a[2], a[3], a[4] end
  -- Coerce nils here too: a partial setColor (e.g. from a broken upstream
  -- call) must never reach the CSV stream as 'nil' fields, which the parser
  -- drops, leaving stale colours on later draws.
  a = tonumber(a) or 1
  b = tonumber(b) or 1
  c = tonumber(c) or 1
  d = tonumber(d) or 1
  __SB_CUR_COLOR = {{ a, b, c, d }}
end

local function drawable_object(handle)
  -- LÖVE images are userdata. The game checks `type(x)=="userdata"` and
  -- `x:typeOf("Texture")` before drawing symbol icons (render.lua:5690) and
  -- slot-cell effects (effects.lua:21112/89769). A Lua table failed both guards,
  -- so every symbol fell back to a salmon rectangle and every effect returned.
  -- newproxy(true) gives us real userdata with a private metatable.
  local o = newproxy(true)
  local mt = getmetatable(o)
  mt.__sb_handle = handle
  mt.__sb_path = nil
  mt.__index = function(t, k)
    if k == 'typeOf' then
      return function(_, s) return s == 'Texture' or s == 'Image' or s == 'Drawable' end
    end
    if k == 'getPixel' then
      return function(_, x, y)
        local packed = tonumber(__SB_IMG_PIXEL(handle, math.floor(tonumber(x) or 0), math.floor(tonumber(y) or 0))) or -1
        if packed < 0 then return 0, 0, 0, 255 end
        return bit.band(packed, 255), bit.band(bit.rshift(packed, 8), 255),
               bit.band(bit.rshift(packed, 16), 255), bit.band(bit.rshift(packed, 24), 255)
      end
    end
    if k == 'getWidth' or k == 'getSize' then
      return function() return tonumber(__SB_TEX_W(handle)) end
    elseif k == 'getHeight' then
      return function() return tonumber(__SB_TEX_H(handle)) end
    elseif k == 'getDimensions' then
      return function() return tonumber(__SB_TEX_W(handle)), tonumber(__SB_TEX_H(handle)) end
    elseif k == 'getDPIScale' then
      -- GameplayCanvas.getDensity (screen.lua:131-143) pcall-calls this; the
      -- generic get* fallback returned 1 for a dpiscale=4.5 canvas, so
      -- canvasMatches (screen.lua:160-181) failed and `ensure` recreated the
      -- gameplay canvas on every updateScreenScale, and
      -- __slotGameplayCanvasDensity collapsed to 1 instead of the PC 4.5.
      return function() return tonumber(__SB_TEX_DPI(handle)) or 1 end
    elseif k == 'getPixelDimensions' then
      -- screen.lua:172-178 requires these to equal floor(W*d+0.5), floor(H*d+0.5).
      return function()
        local d = tonumber(__SB_TEX_DPI(handle)) or 1
        return math.floor(tonumber(__SB_TEX_W(handle)) * d + 0.5),
               math.floor(tonumber(__SB_TEX_H(handle)) * d + 0.5)
      end
    elseif k == 'getPixelWidth' then
      return function()
        local d = tonumber(__SB_TEX_DPI(handle)) or 1
        return math.floor(tonumber(__SB_TEX_W(handle)) * d + 0.5)
      end
    elseif k == 'getPixelHeight' then
      return function()
        local d = tonumber(__SB_TEX_DPI(handle)) or 1
        return math.floor(tonumber(__SB_TEX_H(handle)) * d + 0.5)
      end
    elseif k == 'release' or k == 'setFilter' or k == 'setWrap' or k == 'setMipmapRange' then
      return function() end
    elseif k == 'getType' then
      return function() return 'Image' end
    end
    local ks = tostring(k)
    if ks:match('^get') or ks:match('^is') then return function() return 1 end end
    return function() end
  end
  return o
end

love.graphics.newImage = function(p)
  if p == nil or p == '' then return nil end
  if type(p) == 'userdata' then return p end
  if type(p) == 'table' and p.__sb_handle then return p end
  if type(p) == 'table' and (p.__sb_width or p.__sb_path) then
    local w = tonumber(p.__sb_width) or 1
    local h = tonumber(p.__sb_height) or 1
    if p.__sb_path then
      local full = p.__sb_path
      if not full:match('^/') then full = SLOTBOUND_ROOT .. '/' .. full end
      local hh = tonumber(__SB_NEW_IMAGE(full, #full))
      if hh and hh ~= 0 then
        __SB_TEX_PATHS[hh] = full
        return drawable_object(hh)
      end
    end
    -- Procedurally generated ImageData: allocate a same-sized GPU texture.
    local hh = tonumber(__SB_NEW_CANVAS(w, h, 1.0))
    if hh and hh ~= 0 then
      __SB_TEX_PATHS[hh] = string.format('procedural:%dx%d', w, h)
      return drawable_object(hh)
    end
    return nil
  end
  if type(p) ~= 'string' then return nil end
  local full = p
  if not full:match('^/') then full = SLOTBOUND_ROOT .. '/' .. full end
  local h = tonumber(__SB_NEW_IMAGE(full, #full))
  if not h or h == 0 then return nil end
  __SB_TEX_PATHS[h] = full
  return drawable_object(h)
end

love.image = love.image or {{}}
love.image.newImageData = function(p, h)
  if type(p) == 'string' then
    local full = p:match('^/') and p or (SLOTBOUND_ROOT .. '/' .. p)
    local handle = tonumber(__SB_NEW_IMAGE(full, #full))
    if handle and handle ~= 0 then
      __SB_TEX_PATHS[handle] = full
      return drawable_object(handle)
    end
  end
  local w = math.max(1, math.floor(tonumber(p) or 1))
  local hh = math.max(1, math.floor(tonumber(h) or 1))
  local data = {{ __sb_width = w, __sb_height = hh }}
  return setmetatable(data, {{ __index = function(t, k)
    if k == 'getWidth' then return function() return t.__sb_width end end
    if k == 'getHeight' then return function() return t.__sb_height end end
    if k == 'getDimensions' then return function() return t.__sb_width, t.__sb_height end end
    if k == 'getPixel' then return function() return 0, 0, 0, 255 end end
    return function() end
  end}})
end

love.graphics.newCanvas = function(w, h, opts)
  w = math.max(1, math.floor(tonumber(w) or 1))
  h = math.max(1, math.floor(tonumber(h) or 1))
  -- LÖVE dpiscale option (screen.lua:186-200 passes it; canvasMatches compares
  -- getPixelDimensions() to W*d/H*d). The Rust side allocates the FBO at the
  -- physical size and keeps the logical dims in drawable_object.
  local d = tonumber(opts and opts.dpiscale) or 1
  if not (d > 0) then d = 1 end
  local handle = tonumber(__SB_NEW_CANVAS(w, h, d))
  if not handle or handle == 0 then return nil end
  __SB_TEX_PATHS[handle] = string.format('canvas:%dx%d@%s', w, h, tostring(d))
  return drawable_object(handle)
end

-- Quads must report a real 4-value viewport: the game concatenates the result
-- into asset-cache keys, and the old stub returned a single value (nil rest).
love.graphics.newQuad = function(qx, qy, qw, qh, sw, sh)
  local q = {{ __sb_qx = tonumber(qx) or 0, __sb_qy = tonumber(qy) or 0,
             __sb_qw = tonumber(qw) or 1, __sb_qh = tonumber(qh) or 1 }}
  return setmetatable(q, {{ __index = function(t, k)
    if k == 'getViewport' then
      return function() return t.__sb_qx, t.__sb_qy, t.__sb_qw, t.__sb_qh end
    elseif k == 'setViewport' then
      return function(a, b, c, d)
        t.__sb_qx, t.__sb_qy, t.__sb_qw, t.__sb_qh = a or 0, b or 0, c or 1, d or 1
      end
    end
    return function() end
  end}})
end

-- Fonts are backed by Agent B's BMFont parser. Every print() is captured into
-- the renderer's per-frame text queue with font handle + tint. A size-only
-- newFont(number) used to keep handle 0, which made every dynamic label
-- invisible; map it to a real shipped .fnt atlas instead.
local font_meta = {{ __index = function(t, k)
  if k == 'getHeight' then
    return function()
      -- LÖVE Font:getHeight() returns the font's line height in pixels. For
      -- resolved BMFont atlases that is the fnt `common lineHeight` (8 for
      -- every shipped Galmuri atlas); the game centres option rows on it
      -- (main.lua:17192). Size-only fallback fonts approximate the default
      -- TTF height with the requested size.
      local fh = tonumber(t.__sb_font) or 0
      if fh ~= 0 and __SB_FONT_LINE_HEIGHT then
        local lh = tonumber(__SB_FONT_LINE_HEIGHT(fh)) or 0
        if lh > 0 then return lh end
      end
      return tonumber(t.__sb_size) or 12
    end
  end
  if k == 'getLineHeight' then
    -- LÖVE getLineHeight() is the multiplier (default 1.0), not pixels.
    return function() return 1 end
  end
  if k == 'getWidth' then
    -- Method-call convention: the game invokes font:getWidth(text) (760
    -- colon-call sites). The previous closure was function(s), so a colon
    -- call bound the FONT TABLE to s and measured tostring(font_table)
    -- (~107px, constant per object) for every string - that constant is what
    -- kept text_fit in scroll mode and misplaced pctRight - getWidth('100%').
    -- Accept both conventions: (self, text) or (text).
    return function(a, b)
      local str = tostring((b ~= nil and b) or a or '')
      local fh = tonumber(t.__sb_font) or 0
      if fh ~= 0 and __SB_FONT_TEXT_WIDTH then
        local w = tonumber(__SB_FONT_TEXT_WIDTH(fh, str, #str)) or 0
        if w > 0 then return w end
      end
      -- Fonts that never resolved to a BMFont handle still need a width close
      -- to the rendered glyph advance (~9 px in the shipped Galmuri atlases).
      -- The old `#chars * size * 0.6` overestimated badly for size-only fonts
      -- (e.g. 88 -> 211 px for "100%"), pushing right-aligned volume readouts
      -- on top of the row captions (main.lua:17403).
      return #str * 9
    end
  end
  if k == 'getWrap' then
    -- LÖVE Font:getWrap(text, limit) -> wrapped lines, maxWidth. Used by the
    -- stove/notice blocks (src/ui/flow.lua:9640) which draw the lines
    -- manually. Greedy word wrap on the resolved atlas widths.
    return function(a, b, c)
      -- (self, text, limit) or (text, limit)
      local text = (b ~= nil and b) or a
      local limit = (b ~= nil and c) or b
      local str = tostring(text or '')
      limit = tonumber(limit) or 0
      if limit <= 0 then return {{ str }}, #str * 9 end
      local words = {{}}
      for word in str:gmatch('%S+') do words[#words + 1] = word end
      if #words == 0 then return {{ str }}, 0 end
      local lines, width = {{}}, 0
      local cur = nil
      for _, word in ipairs(words) do
        local cand = cur and (cur .. ' ' .. word) or word
        local w = t:getWidth(cand)
        if cur and w > limit then
          lines[#lines + 1] = cur
          if w > width then width = t:getWidth(cur) end
          cur = word
        else
          cur = cand
        end
      end
      if cur then
        lines[#lines + 1] = cur
        local lw = t:getWidth(cur)
        if lw > width then width = lw end
      end
      return lines, width
    end
  end
  if k == 'getPadding' then return function() return 0, 0, 0, 0 end end
  if k == 'getType' then return function() return 'Font' end end
  return function() end
end }}

-- Pick a BMFont atlas that exists in this game tree for the active language.
-- Renderer only understands text-format .fnt (TrueType paths are not supported),
-- so every candidate is probed with io.open before being handed to sb_font_new.
local function size_font_path()
  local lang = tostring(_G.currentGameLang or 'ko')
  local base = 'Galmuri9W'
  if lang == 'ja' then base = 'Galmuri9W_J'
  elseif lang == 'ru' then base = 'Galmuri9W_Ru'
  elseif lang == 'fr' or lang == 'de' or lang == 'es' or lang == 'it'
      or lang == 'pt' or lang == 'pl' or lang == 'tr' then base = 'Galmuri9W_La'
  end
  local rels = {{
    'src/data/font/' .. base .. '.fnt',
    'src/data/font/' .. base .. 'S.fnt',
    'src/data/font/Galmuri9W.fnt',
  }}
  for _, rel in ipairs(rels) do
    local full = SLOTBOUND_ROOT .. '/' .. rel
    local f = io.open(full, 'rb')
    if f then f:close(); return full end
  end
  return nil
end

local function font_from_path(full, size)
  local h = tonumber(__SB_FONT_NEW(full, #full)) or 0
  if h ~= 0 then __SB_TEX_PATHS[h] = 'font:' .. full end
  return setmetatable({{ __sb_size = size, __sb_font = h, __sb_path = full }}, font_meta)
end

love.graphics.newFont = function(a, b)
  local size = tonumber(b) or tonumber(a) or 12
  -- FileData fonts (config.lua:1545 newFont(fileData)): resolve the recorded
  -- game path under the root and parse the same on-disk .fnt. Keep the
  -- requested size on the object for the size-only fallback height.
  if type(a) == 'table' and rawget(a, '__sb_fd_path') then
    local rel = tostring(rawget(a, '__sb_fd_path'))
    local full = rel
    if not full:match('^/') then full = SLOTBOUND_ROOT .. '/' .. full end
    local probe = io.open(full, 'rb')
    if probe then
      probe:close()
      local f = font_from_path(full, size)
      if f.__sb_font ~= 0 then return f end
    end
    -- Path missing/unparseable: fall back to the universal shipped atlas so
    -- the font still resolves to a real handle and real glyph widths.
    local p = size_font_path()
    if p then return font_from_path(p, size) end
    return setmetatable({{ __sb_size = size, __sb_font = 0 }}, font_meta)
  end
  if type(a) == 'number' then
    local p = size_font_path()
    if p then return font_from_path(p, a) end
    return setmetatable({{ __sb_size = a, __sb_font = 0 }}, font_meta)
  end
  if type(a) == 'string' and a ~= '' then
    local full = a
    if not full:match('^/') then full = SLOTBOUND_ROOT .. '/' .. full end
    local f = font_from_path(full, size)
    -- Chinese/other locales request .ttf/.otf; the BMFont parser cannot read
    -- those, so degrade to the universal shipped atlas instead of handle 0.
    if f.__sb_font == 0 and (full:lower():match('%.ttf$') or full:lower():match('%.otf$')) then
      local p = size_font_path()
      if p then return font_from_path(p, size) end
    end
    return f
  end
  if type(a) == 'table' and a.__sb_font then return a end
  return setmetatable({{ __sb_size = size, __sb_font = 0 }}, font_meta)
end

-- Transform + scissor queries are used by the game's marquee widgets when the
-- settings overlay opens. Without real transform tracking, identity is the
-- honest fallback; a no-op returning nil crashed math.ceil() in drawHorizontal.
love.graphics.transformPoint = function(x, y) return tonumber(x) or 0, tonumber(y) or 0 end
love.graphics.inverseTransformPoint = function(x, y) return tonumber(x) or 0, tonumber(y) or 0 end
love.graphics.getCanvas = function() return nil end
love.graphics.getScissor = function() return nil end
love.graphics.intersectScissor = function() end

love.graphics.getFont = function() return __SB_CUR_FONT end
love.graphics.setFont = function(f)
  if type(f) == 'number' then
    local p = size_font_path()
    __SB_CUR_FONT = p and font_from_path(p, f)
      or setmetatable({{ __sb_size = f, __sb_font = 0 }}, font_meta)
  elseif f then
    __SB_CUR_FONT = f
  end
end
do
  local p = size_font_path()
  __SB_CUR_FONT = p and font_from_path(p, 12)
    or setmetatable({{ __sb_size = 12, __sb_font = 0 }}, font_meta)
end

-- Store the CSV line directly. The old form built a two-level Lua table per
-- primitive and re-stringified everything in the drain; on a 300+ primitive
-- menu frame that was measurable CPU work for zero behavioural gain.
local function rec(name, ...)
  local n = select('#', ...)
  if n == 0 then
    __SB_DRAW_CMDS[#__SB_DRAW_CMDS + 1] = name
    return
  end
  local parts = {{ name }}
  for i = 1, n do parts[i + 1] = tostring((select(i, ...))) end
  __SB_DRAW_CMDS[#__SB_DRAW_CMDS + 1] = table.concat(parts, ',')
end

-- Real scissor state. The corpus confines battlefield/cloud layers to the
-- right panel (render2.lua:7923); with a no-op scissor the white cloud sprites
-- painted over the slot machine. Coordinates are logical pixels and are scaled
-- by the active canvas DPI scale in the renderer.
love.graphics.setScissor = function(x, y, w, h)
  if x == nil then
    diag('S|-|-|-|-', __SB_DRAW_DIAG)
    rec('scissor', -1, -1, 0, 0)
  else
    diag(string.format('S|%.1f|%.1f|%.1f|%.1f', x or 0, y or 0, w or 0, h or 0), __SB_DRAW_DIAG)
    rec('scissor', x or 0, y or 0, w or 0, h or 0)
  end
end

local function handle_of(o)
  -- Image/canvas objects are real userdata (newproxy); their handle lives in
  -- the private metatable. Tables still carry it as a raw field.
  if type(o) == 'userdata' then
    local mt = getmetatable(o)
    return mt and tonumber(rawget(mt, '__sb_handle')) or 0
  end
  if type(o) ~= 'table' then return 0 end
  local h = tonumber(rawget(o, '__sb_handle')) or 0
  if h ~= 0 then return h end
  -- ImageData-like object that carries a source path but no GPU handle yet:
  -- declare it now instead of silently dropping the draw (handle 0).
  local p = rawget(o, '__sb_path')
  if type(p) == 'string' and p ~= '' then
    local full = p:match('^/') and p or (SLOTBOUND_ROOT .. '/' .. p)
    h = tonumber(__SB_NEW_IMAGE(full, #full)) or 0
    if h ~= 0 then
      rawset(o, '__sb_handle', h)
      __SB_TEX_PATHS[h] = full
      return h
    end
  end
  -- Canvas/ImageData-like object carrying only explicit dimensions.
  local w, hh = tonumber(rawget(o, '__sb_width')), tonumber(rawget(o, '__sb_height'))
  if w and hh and w > 0 and hh > 0 then
    h = tonumber(__SB_NEW_CANVAS(math.max(1, math.floor(w)), math.max(1, math.floor(hh)), 1.0)) or 0
    if h ~= 0 then
      rawset(o, '__sb_handle', h)
      __SB_TEX_PATHS[h] = string.format('procedural:%dx%d', w, hh)
      return h
    end
  end
  return 0
end

-- LÖVE supports both draw(img, x, y, ...) and draw(img, quad, x, y, ...).
-- The game uses the quad form ~55 times (sprite sheets). Binding quad to `x`
-- previously produced a zero-geometry sprite at (0,0). Detect the quad table,
-- shift the positional args, and carry its source rect in trailing args 8..11
-- as (u, v, uw, uh) in 0..1 texture space. The current renderer ignores those
-- extras (full-texture UV); a UV-aware sprite path can consume them directly.
love.graphics.draw = function(img, a, b, c, d, e, f, g, h8)
  local handle = handle_of(img)
  if handle == 0 then
    diag('Z|' .. tostring(type(img) == 'table'
      and (rawget(img, '__sb_path') or rawget(img, '__sb_width') or 'no_handle')
      or tostring(img)), __SB_DRAW_DIAG)
    return
  end
  local x, y, r, sx, sy, ox, oy
  local u, v, uw, uh = 0, 0, 1, 1
  if type(a) == 'table' and (a.__sb_qx ~= nil or type(a.getViewport) == 'function') then
    -- Prefer the fields installed by our newQuad(); fall back to getViewport()
    -- for third-party quad objects. Coerce defensively: the game also passes
    -- drawable tables here, and an uncoerced table used to abort love.draw().
    local qx, qy, qw, qh = tonumber(a.__sb_qx), tonumber(a.__sb_qy),
                           tonumber(a.__sb_qw), tonumber(a.__sb_qh)
    if not (qx and qy and qw and qh) and type(a.getViewport) == 'function' then
      local ok, vx, vy, vw, vh = pcall(a.getViewport)
      if ok then
        qx, qy, qw, qh = tonumber(vx), tonumber(vy), tonumber(vw), tonumber(vh)
      end
    end
    local iw = tonumber(__SB_TEX_W(handle)) or 1
    local ih = tonumber(__SB_TEX_H(handle)) or 1
    if qx and qy and qw and qh and iw > 0 and ih > 0 then
      u, v = qx / iw, qy / ih
      uw, uh = qw / iw, qh / ih
    end
    x, y, r, sx, sy, ox, oy = b, c, d, e, f, g, h8
  else
    x, y, r, sx, sy, ox, oy = a, b, c, d, e, f, g
  end
  rec('draw', handle, x or 0, y or 0, r or 0,
      sx == nil and 1 or sx, sy == nil and 1 or sy, ox or 0, oy or 0,
      u, v, uw, uh)
  diag(string.format('D|%d|%s|%.1f|%.1f|%.3f|%.3f|%.4f|%.4f|%.4f|%.4f|%d|%d',
    handle, tostring(__SB_TEX_PATHS[handle] or 'unknown'), x or 0, y or 0,
    sx == nil and 1 or sx, sy == nil and 1 or sy, u, v, uw, uh,
    tonumber(__SB_TEX_W(handle)) or 0, tonumber(__SB_TEX_H(handle)) or 0), __SB_DRAW_DIAG)
end

-- LÖVE push("all") saves the whole graphics state; the game relies on pop()
-- restoring colour/font after state changes inside push blocks (e.g. the
-- settings marquee sets the font inside push("all"), src/ui/widgets.lua:2169).
-- Transform state is replayed by the renderer from the recorded stream; the
-- Lua-visible colour/font are restored here.
local __SB_GSTATE = {{}}
-- LÖVE push("all") saves the active canvas and pop() restores it. The old shim
-- saved only colour/font; when the game built a text atlas mid-frame
-- (src/ui/flow.lua:1130-1150) the tiny atlas canvas stayed bound, so every
-- later HUD/battlefield draw landed in it and the screen went black until the
-- next phase explicitly rebound the master canvas. Track the current canvas
-- here and replay a setcanvas command on pop so the renderer follows suit.
__SB_CUR_CANVAS = 0

-- LÖVE vector shapes (278 game call sites: option rings, arrows, glow discs).
-- Captured as CSV; render.rs fans/strokes them with the active transform.
love.graphics.circle = function(mode, x, y, r, seg)
  rec('circle', tostring(mode or 'fill'), x or 0, y or 0, r or 0, seg or 0)
end
love.graphics.ellipse = function(mode, x, y, rx, ry, seg)
  rec('ellipse', tostring(mode or 'fill'), x or 0, y or 0, rx or 0, ry or 0, seg or 0)
end
love.graphics.arc = function(mode, x, y, r, a0, a1, seg)
  rec('arc', tostring(mode or 'fill'), x or 0, y or 0, r or 0, a0 or 0, a1 or 0, seg or 0)
end
love.graphics.line = function(...)
  rec('line', ...)
end
love.graphics.polygon = function(mode, ...)
  rec('polygon', tostring(mode or 'fill'), ...)
end

love.graphics.push = function(...)
  __SB_GSTATE[#__SB_GSTATE + 1] = {{ c = __SB_CUR_COLOR, f = __SB_CUR_FONT, canvas = __SB_CUR_CANVAS }}
  rec('push')
end
love.graphics.pop = function(...)
  local st = table.remove(__SB_GSTATE)
  if st then
    __SB_CUR_COLOR = st.c
    __SB_CUR_FONT = st.f
    if st.canvas ~= __SB_CUR_CANVAS then
      __SB_CUR_CANVAS = st.canvas
      rec('setcanvas', st.canvas)
    end
  end
  rec('pop')
end
love.graphics.translate = function(x, y) rec('translate', x or 0, y or 0) end
love.graphics.scale = function(x, y) rec('scale', x or 1, y == nil and x or y) end
love.graphics.rotate = function(a) rec('rotate', a or 0) end
love.graphics.origin = function() rec('origin') end

-- One captured text line. `rec('print')` and `__SB_TEXT_CAPTURE` are emitted
-- 1:1 per line so the renderer's positional pairing (render_text pairs the
-- capture queue with the print command contexts by index) stays intact.
-- rot/sx/sy/ox/oy carry the LÖVE print block transform; the renderer applies
-- T(x,y)*R(rot)*S(sx,sy)*T(-ox,-oy) to the glyph run (mainmenu.lua:911 centres
-- button labels with ox = rawTextW*0.5 and a label scale).
local function print_line(x, y, str, size, rot, sx, sy, ox, oy)
  rec('print', x, y, #str, size or 12)
  local fh = 0
  if type(__SB_CUR_FONT) == 'table' then fh = tonumber(__SB_CUR_FONT.__sb_font) or 0 end
  -- A font created before the shim was installed (or from a FileData object)
  -- can still have handle 0 at print time. Resolve it to a real shipped atlas
  -- so dynamic labels are never silently dropped by the glyph renderer.
  if fh == 0 then
    local p = size_font_path()
    if p then
      local f = font_from_path(p, tonumber(__SB_CUR_FONT and __SB_CUR_FONT.__sb_size) or 12)
      fh = f.__sb_font
      __SB_CUR_FONT = f
    end
  end
  local col = __SB_CUR_COLOR or {{ 1, 1, 1, 1 }}
  __SB_TEXT_CAPTURE(str, #str, fh, x, y,
    tonumber(col[1]) or 1, tonumber(col[2]) or 1,
    tonumber(col[3]) or 1, tonumber(col[4]) or 1,
    tonumber(rot) or 0, tonumber(sx) or 1, tonumber(sy) or 1,
    tonumber(ox) or 0, tonumber(oy) or 0)
  diag(string.format('T|%s|%d|%.1f|%.1f|%.3f|%.3f|%.3f|%.3f|%s',
    (str:gsub('|', '/')):sub(1, 120), fh, x, y,
    tonumber(col[1]) or 1, tonumber(col[2]) or 1,
    tonumber(col[3]) or 1, tonumber(col[4]) or 1,
    tostring(type(__SB_CUR_FONT) == 'table' and __SB_CUR_FONT.__sb_path or nil)),
    __SB_TEXT_DIAG)
end

-- Current font line height in pixels: the BMFont lineHeight for resolved
-- atlases (8 for the shipped Galmuri fonts), the requested size otherwise.
local function cur_font_line_height()
  if type(__SB_CUR_FONT) == 'table' and type(__SB_CUR_FONT.getHeight) == 'function' then
    local ok, h = pcall(__SB_CUR_FONT.getHeight, __SB_CUR_FONT)
    if ok and tonumber(h) and tonumber(h) > 0 then return tonumber(h) end
  end
  return 12
end

local function print_rec(x, y, s, rot, sx, sy, ox, oy)
  x, y = tonumber(x) or 0, tonumber(y) or 0
  local str = type(s) == 'string' and s or (s == nil and '' or tostring(s))
  local size = (type(__SB_CUR_FONT) == 'table' and tonumber(__SB_CUR_FONT.__sb_size)) or 12
  -- LÖVE draws embedded newlines as separate lines with line-height spacing;
  -- capturing them as one string previously hit the unknown-glyph path and
  -- concatenated the lines.
  if str:find('\n', 1, true) then
    local lh = cur_font_line_height()
    local line_no = 0
    for line in (str .. '\n'):gmatch('([^\n]*)\n') do
      print_line(x, y + line_no * lh, line, size, rot, sx, sy, ox, oy)
      line_no = line_no + 1
    end
    return
  end
  print_line(x, y, str, size, rot, sx, sy, ox, oy)
end

love.graphics.print = function(s, x, y, rot, sx, sy, ox, oy)
  print_rec(x, y, s, rot, sx, sy, ox, oy)
end

-- LÖVE printf(s, x, y, limit, align): draw text aligned inside [x, x+limit].
-- The game uses only "center" and "left" (18 printf sites; GROUND-TRUTH.md §6)
-- and centres most labels through print origin args instead. Right-aligned
-- readouts are computed manually via getWidth (main.lua:17403), so "right"
-- is implemented the same way for completeness. Multi-line text wraps are not
-- produced by the game through printf (it wraps via getWrap + explicit loops).
love.graphics.printf = function(s, x, y, limit, align, rot, sx, sy, ox, oy)
  x, y = tonumber(x) or 0, tonumber(y) or 0
  limit = tonumber(limit) or 0
  local str = type(s) == 'string' and s or (s == nil and '' or tostring(s))
  if limit <= 0 or (align ~= 'center' and align ~= 'right') then
    return print_rec(x, y, str, rot, sx, sy, ox, oy)
  end
  local sxv, syv = tonumber(sx) or 1, tonumber(sy) or 1
  local lh = cur_font_line_height()
  local line_no = 0
  for line in (str .. '\n'):gmatch('([^\n]*)\n') do
    local w = 0
    if type(__SB_CUR_FONT) == 'table' and type(__SB_CUR_FONT.getWidth) == 'function' then
      local ok, lw = pcall(__SB_CUR_FONT.getWidth, __SB_CUR_FONT, line)
      -- Align on the UNSCALED width; the sx/sy block scale applies afterwards
      -- (LÖVE alignment happens in transform-local units).
      if ok and tonumber(lw) then w = tonumber(lw) end
    end
    local px = x
    if align == 'center' then
      px = x + math.floor((limit - w) * 0.5 + 0.5)
    else
      px = x + limit - w
    end
    print_line(px, y + line_no * lh, line,
      (type(__SB_CUR_FONT) == 'table' and tonumber(__SB_CUR_FONT.__sb_size)) or 12,
      rot, sxv, syv, ox, oy)
    line_no = line_no + 1
  end
end

-- lib.rs installs its own `setCanvas` recorder AFTER this function runs. Wrap it
-- via __newindex so the recorded command carries the real canvas handle.
local gmt = getmetatable(love.graphics) or {{}}
local old_ni = gmt.__newindex
gmt.__newindex = function(t, k, v)
  if k == 'setCanvas' then
    rawset(t, k, function(c)
      local h = 0
      if type(c) == 'table' then
        local first = rawget(c, 1)
        if first ~= nil then h = handle_of(first) end
        if h == 0 then h = handle_of(c) end
      elseif c then
        h = handle_of(c)
      end
      rec('setcanvas', h)
      __SB_CUR_CANVAS = h
    end)
  elseif old_ni then
    old_ni(t, k, v)
  else
    rawset(t, k, v)
  end
end
setmetatable(love.graphics, gmt)

-- Agent D: write the bounded diagnostic samples to a file. Used by the Android
-- host once at frame 120 (menu) and on F9 (any screen), and by the Windows host
-- via SLOTBOUND_DUMP_DRAWS. The buffers are cleared after each dump.
function __sb_draw_diag_dump(path)
  local f = io.open(path, 'wb')
  if not f then return 'io.open failed: ' .. tostring(path) end
  f:write(string.format('DRAWS=%d ZERO=%d TEXTS=%d PATHS=%d\n',
    #__SB_DRAW_DIAG, (function() local n=0
      for _,v in ipairs(__SB_DRAW_DIAG) do if v:sub(1,2) == 'Z|' then n=n+1 end end
      return n
    end)(), #__SB_TEXT_DIAG, (function() local n=0
      for _ in pairs(__SB_TEX_PATHS) do n=n+1 end return n
    end)()))
  for _, v in ipairs(__SB_DRAW_DIAG) do f:write(v, '\n') end
  for _, v in ipairs(__SB_TEXT_DIAG) do f:write(v, '\n') end
  f:close()
  local nd, nt = #__SB_DRAW_DIAG, #__SB_TEXT_DIAG
  __SB_DRAW_DIAG, __SB_TEXT_DIAG = {{}}, {{}}
  return string.format('ok draws=%d texts=%d', nd, nt)
end
return 'ok'
"#,
        sb_tex_new_image as *const () as usize,
        sb_tex_new_canvas as *const () as usize,
        sb_tex_w as *const () as usize,
        sb_tex_h as *const () as usize,
        sb_tex_dpi as *const () as usize,
        crate::render::sb_img_pixel as *const () as usize,
        crate::render::sb_mkdir as *const () as usize,
        crate::render::sb_font_new as *const () as usize,
        crate::render::sb_text_capture as *const () as usize,
        crate::render::sb_font_text_width as *const () as usize,
        crate::render::sb_font_line_height as *const () as usize,
    ))?;
    Ok(())
}
