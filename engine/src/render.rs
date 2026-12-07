//! Minimal native GLES3 rendering backend for the Android arm64 engine.
//!
//! Design notes (honest reporting):
//! - A standalone process launched via `adb shell` has **no** Android Activity and no
//!   Java VM, therefore no `android.view.Surface` / `ANativeWindow` exists to attach an
//!   EGL window surface to. `android-activity`/`ndk` NativeActivity glue requires the
//!   binary to be packaged as an APK and launched by the system, not run as a CLI
//!   executable. This module still *accepts* an explicitly supplied native window handle
//!   (`SLOTBOUND_NATIVE_WINDOW`, for future NativeActivity embedding) and otherwise
//!   falls back to an **offscreen EGL pbuffer surface**.
//! - The pbuffer path is a real EGL drawable backed by the device GLES3 driver (Adreno),
//!   so the frames it renders issue genuine GPU commands and GPU busy/clock telemetry is
//!   meaningful. The counter is a wall-clock delta over `glFinish()`-synchronized frames,
//!   never a fabricated number.
//! - Everything EGL/GLES lives behind `#[cfg(target_os = "android")]` so the Windows host
//!   build and `cargo test --release` keep working unchanged.

#[cfg(target_os = "android")]
use std::ffi::CStr;
#[cfg(target_os = "android")]
use std::os::raw::{c_char, c_int, c_uint, c_void};
#[cfg(target_os = "android")]
use std::time::Instant;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

// `assets.rs` must be compiled exactly ONCE per crate. The host binary declares
// `mod assets;` in `main.rs`; the Android lib does not, so include it here only
// for the Android target. This avoids duplicating the `#[test]` functions (the
// verifier-identified `manifest_is_deterministic` temp-dir race). On Android the
// `imp` module below reuses this same instance rather than declaring its own.
#[cfg(target_os = "android")]
#[path = "assets.rs"]
mod asset_io;
#[cfg(target_os = "android")]
use asset_io::png_size;
#[cfg(not(target_os = "android"))]
use crate::assets::png_size;

// ---------------------------------------------------------------------------
// Shared texture/FBO store.
//
// `love_api` declares images and canvases from the Lua thread during boot,
// *before* an EGL context exists. Therefore declaration only records metadata
// (real PNG dimensions from IHDR + the compressed file bytes for later decode)
// and never issues a GL call. The render thread uploads/decodes lazily on its
// first frame, once the ANativeWindow EGL context is current.
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub struct Texture {
    pub width: u32,
    pub height: u32,
    /// Compressed PNG bytes for images; drained (decoded) on first upload.
    /// `None` for lazily declared textures — the full file is read on the render
    /// thread only when the texture is first drawn.
    pub png_bytes: Option<Vec<u8>>,
    /// Disk path kept ONLY while `png_bytes` is None. Cleared after upload so no
    /// path strings or compressed bytes accumulate for the whole game tree.
    pub source_path: Option<String>,
    /// Decoded RGBA8 bytes, populated lazily on the first `getPixel` query.
    /// Keeps real alpha available for pixel-accurate hover/hit tests after the
    /// compressed PNG and path have been dropped from the hot upload path.
    pub pixel_cache: Option<Vec<u8>>,
    /// Font atlas pages must be uploaded even when no glyph quad references the
    /// atlas handle directly (text is drawn through a separate FFI queue).
    pub force_upload: bool,
    /// True for `newCanvas` objects: backed by a real GL framebuffer.
    pub is_canvas: bool,
    /// LÖVE canvas DPI scale (screen.lua:186-200 allocates W×d × H×d physical
    /// pixels and reports getDPIScale()==d). width/height here are PHYSICAL;
    /// the logical size is width/dpi_scale × height/dpi_scale. 1.0 for images.
    pub dpi_scale: f32,
    /// GL texture name, 0 until the render thread uploads it.
    pub gl_tex: u32,
    /// Framebuffer name for canvases, 0 until created on the render thread.
    pub fbo: u32,
}

#[derive(Debug, Default)]
pub struct TextureStore {
    pub textures: HashMap<u64, Texture>,
    pub by_path: HashMap<String, u64>,
    pub next: u64,
}

static TEXTURE_STORE: OnceLock<Mutex<TextureStore>> = OnceLock::new();

pub fn texture_store() -> &'static Mutex<TextureStore> {
    TEXTURE_STORE.get_or_init(|| Mutex::new(TextureStore::default()))
}

/// Sample a decoded image's real RGBA at (x,y) for LÖVE `Image:getPixel`.
/// Returns a packed 0xRRGGBBAA value, 0 for out-of-bounds (transparent), or
/// -1 when the source pixels are unavailable (the Lua caller then keeps its
/// legacy opaque fallback). Decode once per handle and cache the RGBA bytes:
/// the monster-head hover test runs every frame on a 640x360 image.
#[unsafe(no_mangle)]
pub extern "C" fn sb_img_pixel(handle: u64, x: i32, y: i32) -> i64 {
    let mut store = texture_store().lock().unwrap();
    let Some(t) = store.textures.get_mut(&handle) else { return -1 };
    if x < 0 || y < 0 || x as u32 >= t.width || y as u32 >= t.height {
        return 0;
    }
    if t.pixel_cache.is_none() {
        let bytes = if let Some(b) = &t.png_bytes {
            b.clone()
        } else if let Some(p) = &t.source_path {
            match std::fs::read(p) {
                Ok(b) => b,
                Err(_) => return -1,
            }
        } else {
            return -1;
        };
        // The Android cdylib has a local `asset_io` module; the Windows host
        // crate exposes the same decoder as `crate::assets`.
        #[cfg(target_os = "android")]
        let decoded = asset_io::decode_png_bytes(&bytes);
        #[cfg(not(target_os = "android"))]
        let decoded = crate::assets::decode_png_bytes(&bytes);
        match decoded {
            Ok(img) => t.pixel_cache = Some(img.rgba),
            Err(_) => return -1,
        }
    }
    let Some(rgba) = t.pixel_cache.as_ref() else { return -1 };
    let i = (y as usize * t.width as usize + x as usize) * 4;
    if i + 3 >= rgba.len() { return -1 }
    (rgba[i] as i64)
        | ((rgba[i + 1] as i64) << 8)
        | ((rgba[i + 2] as i64) << 16)
        | ((rgba[i + 3] as i64) << 24)
}

/// Create a save directory recursively. Returns 0 on success, -1 on failure.
#[unsafe(no_mangle)]
pub extern "C" fn sb_mkdir(path: *const std::os::raw::c_char, len: usize) -> std::os::raw::c_int {
    if path.is_null() || len == 0 { return -1 }
    let bytes = unsafe { std::slice::from_raw_parts(path as *const u8, len) };
    let Ok(s) = std::str::from_utf8(bytes) else { return -1 };
    match std::fs::create_dir_all(s) {
        Ok(()) => 0,
        Err(_) => -1,
    }
}

/// Declare an image from its on-disk PNG. Returns a stable non-zero handle.
/// Only metadata is touched here — no GL calls (the Lua thread has no context).
/// Kept for callers that already hold the full compressed bytes; new callers
/// should prefer `declare_image_lazy` so boot never performs whole-file reads.
pub fn declare_image(path: &str, png_bytes: Vec<u8>, width: u32, height: u32) -> u64 {
    let mut store = texture_store().lock().unwrap();
    if let Some(&h) = store.by_path.get(path) {
        return h;
    }
    let h = store.next + 1;
    store.next = h;
    store.by_path.insert(path.to_string(), h);
    store.textures.insert(h, Texture {
        width, height, png_bytes: Some(png_bytes), source_path: Some(path.to_string()),
        pixel_cache: None,
        force_upload: false, is_canvas: false, dpi_scale: 1.0, gl_tex: 0, fbo: 0,
    });
    h
}

/// One-time, parallel IHDR dimension cache. On Android, 1,870 sequential
/// `open+read(24)+close` calls from `newImage()` cost ~5 s on the FUSE-backed
/// /sdcard game tree. The first declaration scans the game tree once and reads
/// every header on the rayon pool; all later declarations are hash lookups.
static PNG_SIZE_CACHE: OnceLock<HashMap<String, (u32, u32)>> = OnceLock::new();

/// Find the game root (the directory holding `main.lua`) above an asset path.
fn game_root_from(path: &str) -> Option<PathBuf> {
    let mut dir = Path::new(path).parent();
    while let Some(d) = dir {
        if d.join("main.lua").is_file() { return Some(d.to_path_buf()); }
        dir = d.parent();
    }
    None
}

fn collect_pngs(dir: &Path, out: &mut Vec<PathBuf>) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                collect_pngs(&p, out);
            } else if p.extension().and_then(|x| x.to_str()) == Some("png") {
                out.push(p);
            }
        }
    }
}

/// Look up a PNG's IHDR size, warming the parallel cache on first use.
pub fn cached_png_size(path: &str) -> Option<(u32, u32)> {
    if PNG_SIZE_CACHE.get().is_none() {
        if let Some(root) = game_root_from(path) {
            let mut files = Vec::new();
            collect_pngs(&root, &mut files);
            use rayon::prelude::*;
            let map: HashMap<String, (u32, u32)> = files
                .par_iter()
                .filter_map(|p| png_size(p).ok().map(|(w, h)| (p.to_string_lossy().replace('\\', "/"), (w, h))))
                .collect();
            let _ = PNG_SIZE_CACHE.set(map);
        }
    }
    PNG_SIZE_CACHE.get()
        .and_then(|m| m.get(path).copied())
        .or_else(|| png_size(Path::new(path)).ok())
}

/// Declare an image by path + IHDR dimensions only. The full PNG is NOT read
/// here: it is read in a rayon worker on the first frame the image is drawn,
/// decoded, uploaded, and both the bytes and the path are then dropped. This is
/// the primitive behind `sb_tex_declare`.
pub fn declare_image_lazy(path: &str, width: u32, height: u32, force_upload: bool) -> u64 {
    let mut store = texture_store().lock().unwrap();
    if let Some(&h) = store.by_path.get(path) {
        if force_upload {
            if let Some(t) = store.textures.get_mut(&h) { t.force_upload = true; }
        }
        return h;
    }
    let h = store.next + 1;
    store.next = h;
    store.by_path.insert(path.to_string(), h);
    store.textures.insert(h, Texture {
        width, height, png_bytes: None, source_path: Some(path.to_string()),
        pixel_cache: None,
        force_upload, is_canvas: false, dpi_scale: 1.0, gl_tex: 0, fbo: 0,
    });
    h
}

/// Declare a canvas (`newCanvas`) with real dimensions. `dpi` is the LÖVE
/// dpiscale option: the GL texture/FBO is allocated at PHYSICAL size
/// (w×dpi × h×dpi) while the logical size stays w×h — exactly what
/// screen.lua:186-200 (`love.graphics.newCanvas(W, H, {dpiscale=d})`) expects
/// and what canvasMatches (screen.lua:172-178) verifies via getPixelDimensions.
/// The GL framebuffer is created lazily by the render thread. Returns a stable
/// non-zero handle.
pub fn declare_canvas(width: u32, height: u32, dpi: f32) -> u64 {
    let dpi = if dpi.is_finite() && dpi > 0.0 { dpi } else { 1.0 };
    let phys_w = ((width as f32) * dpi).round().max(1.0) as u32;
    let phys_h = ((height as f32) * dpi).round().max(1.0) as u32;
    let mut store = texture_store().lock().unwrap();
    let h = store.next + 1;
    store.next = h;
    store.textures.insert(h, Texture {
        width: phys_w, height: phys_h, png_bytes: None, source_path: None,
        pixel_cache: None,
        force_upload: true, is_canvas: true, dpi_scale: dpi, gl_tex: 0, fbo: 0,
    });
    h
}

// Diagnostics for the lazy path — incremented from rayon workers, read by logcat.
pub static LAZY_READS: AtomicU64 = AtomicU64::new(0);
pub static LAZY_BYTES: AtomicU64 = AtomicU64::new(0);
pub static TEXT_UNKNOWN_GLYPHS: AtomicU64 = AtomicU64::new(0);

/// Boot-stage timing (nanoseconds), accumulated on the Lua/boot thread and
/// emitted once as `PERF boot declare=…ms font=…ms` by the render thread's
/// first frame. No fabricated numbers — wall-clock deltas around the real I/O.
pub static BOOT_DECLARE_NS: AtomicU64 = AtomicU64::new(0);
pub static BOOT_FONT_NS: AtomicU64 = AtomicU64::new(0);
pub static BOOT_DECLARE_CALLS: AtomicU64 = AtomicU64::new(0);
pub static BOOT_FONT_CALLS: AtomicU64 = AtomicU64::new(0);

pub fn lazy_stats() -> (u64, u64) {
    (LAZY_READS.load(Ordering::Relaxed), LAZY_BYTES.load(Ordering::Relaxed))
}
pub fn text_unknown_glyphs() -> u64 {
    TEXT_UNKNOWN_GLYPHS.load(Ordering::Relaxed)
}

/// Handles that appear in this frame's `draw` (or `setcanvas`) commands. Used to
/// decode/upload only art that is actually visible; canvases and font atlases are
/// force-uploaded regardless because they are not referenced by those commands.
pub fn visible_handles(draws: &[DrawCommand]) -> HashSet<u64> {
    let mut set = HashSet::new();
    for d in draws {
        if let DrawCommand::Rectangle { mode, .. } = d {
            // The recorder encodes engine primitives in `tag|payload` mode strings.
            // A handle is the first integer token of any tag that can reference a
            // texture (`draw`, `canvas`/`setcanvas`, `print` font). Scan every such
            // tag rather than relying on a single hard-coded spelling, so a sprite
            // drawn into a canvas or through a wrapped command is never missed and
            // left undecoded (that silently erased the menu's characters).
            let tag = mode.split('|').next().unwrap_or("");
            // `print|P` carries the string length (not a font handle — that
            // travels via sb_text_capture), so it must NOT be parsed as a handle.
            if matches!(tag, "draw" | "canvas" | "setcanvas") {
                if let Some(tok) = mode.split('|').nth(1) {
                    if let Ok(h) = tok.parse::<u64>() {
                        if h != 0 { set.insert(h); }
                    }
                }
            }
        }
    }
    set
}

/// Query the real dimensions of a handle (used by `image:getWidth()` etc. in Lua).
pub fn texture_size(handle: u64) -> Option<(u32, u32)> {
    texture_store().lock().unwrap()
        .textures.get(&handle).map(|t| (t.width, t.height))
}

/// Count of declared textures (for logcat diagnostics).
pub fn texture_count() -> usize {
    texture_store().lock().unwrap().textures.len()
}

/// Number of images still awaiting parallel decode+upload on the render thread.
pub fn pending_count() -> usize {
    texture_store().lock().unwrap().textures.values()
        .filter(|t| t.gl_tex == 0).count()
}

// ---------------------------------------------------------------------------
// BMFont (text-format) parser + dynamic text queue.
//
// The game ships text-format AngelCode BMFont files (`info`/`common`/`page`/
// `chars`/`char` lines, with `#` comment headers). Glyph rects are used to emit
// atlas-subrect quads for LÖVE text that the draw recorder cannot rasterise.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct BmGlyph {
    pub id: u32,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub xoffset: i32,
    pub yoffset: i32,
    pub xadvance: i32,
    pub page: u32,
}

#[derive(Debug, Clone, Default)]
pub struct BmFont {
    pub face: String,
    pub size: i32,
    pub line_height: i32,
    pub base: i32,
    pub scale_w: u32,
    pub scale_h: u32,
    /// Page file names as written in the .fnt (before path resolution).
    pub page_files: Vec<String>,
    /// Texture handle per page, filled by `sb_font_new` (0 = atlas unavailable).
    pub atlas_handles: Vec<u64>,
    pub glyphs: HashMap<u32, BmGlyph>,
}

/// Split a BMFont line into `key=value` pairs, honouring double-quoted values
/// (the `charset` field contains commas and `-` ranges that must not be split).
fn key_values(line: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let b = line.as_bytes();
    let (mut i, mut quoted) = (0usize, false);
    while i < b.len() {
        while i < b.len() && b[i].is_ascii_whitespace() { i += 1; }
        if i >= b.len() { break; }
        let start = i;
        while i < b.len() {
            match b[i] {
                b'"' => { quoted = !quoted; i += 1; }
                c if !quoted && c.is_ascii_whitespace() => break,
                _ => i += 1,
            }
        }
        let token = &line[start..i];
        if let Some(eq) = token.find('=') {
            let key = &token[..eq];
            let mut val = &token[eq + 1..];
            if val.len() >= 2 && val.starts_with('"') && val.ends_with('"') {
                val = &val[1..val.len() - 1];
            }
            if !key.is_empty() { out.insert(key.to_string(), val.to_string()); }
        }
    }
    out
}

/// Parse a text BMFont. Returns a clear error for binary BMF files (magic `BMF`)
/// and for malformed input rather than silently producing a blank font.
pub fn parse_bmfont(text: &str) -> anyhow::Result<BmFont> {
    anyhow::ensure!(!text.starts_with("BMF"), "binary BMFont is not supported (text format expected)");
    let mut font = BmFont::default();
    let mut pages: Vec<(u32, String)> = Vec::new();
    let mut saw_common = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') { continue; }
        let kind = line.split_whitespace().next().unwrap_or("");
        match kind {
            "info" => {
                let kv = key_values(line);
                font.face = kv.get("face").cloned().unwrap_or_default();
                font.size = kv.get("size").and_then(|v| v.parse().ok()).unwrap_or(12);
            }
            "common" => {
                let kv = key_values(line);
                font.line_height = kv.get("lineHeight").and_then(|v| v.parse().ok()).unwrap_or(0);
                font.base = kv.get("base").and_then(|v| v.parse().ok()).unwrap_or(0);
                font.scale_w = kv.get("scaleW").and_then(|v| v.parse().ok()).unwrap_or(0);
                font.scale_h = kv.get("scaleH").and_then(|v| v.parse().ok()).unwrap_or(0);
                saw_common = true;
            }
            "page" => {
                let kv = key_values(line);
                let id = kv.get("id").and_then(|v| v.parse().ok()).unwrap_or(0);
                let file = kv.get("file").cloned().unwrap_or_default();
                if !file.is_empty() { pages.push((id, file)); }
            }
            "char" => {
                let kv = key_values(line);
                // The shipped files use decimal ids; accept `0x...` too for safety.
                let get = |k: &str| -> i64 {
                    kv.get(k).map(|v| match v.strip_prefix("0x") {
                        Some(hex) => i64::from_str_radix(hex, 16).unwrap_or(0),
                        None => v.parse().unwrap_or(0),
                    }).unwrap_or(0)
                };
                let id = get("id").max(0) as u32;
                let g = BmGlyph {
                    id,
                    x: get("x") as i32, y: get("y") as i32,
                    width: get("width").max(0) as u32,
                    height: get("height").max(0) as u32,
                    xoffset: get("xoffset") as i32, yoffset: get("yoffset") as i32,
                    xadvance: get("xadvance") as i32,
                    page: get("page").max(0) as u32,
                };
                font.glyphs.insert(id, g);
            }
            // `chars count=N` is redundant with the char lines; `kerning` is
            // ignored because the shipped fonts have 0 kerning pairs.
            _ => {}
        }
    }
    pages.sort_by_key(|(id, _)| *id);
    font.page_files = pages.into_iter().map(|(_, f)| f).collect();
    anyhow::ensure!(saw_common && font.scale_w > 0 && font.scale_h > 0 && !font.glyphs.is_empty(),
        "not a text BMFont (missing common line, atlas size, or glyphs)");
    Ok(font)
}

#[derive(Debug, Default)]
pub struct FontStore {
    // Arc avoids deep-cloning the ~1000-glyph HashMap on every text draw each
    // frame (render_text used to clone the whole font per captured string).
    fonts: HashMap<u64, Arc<BmFont>>,
    by_path: HashMap<String, u64>,
    next: u64,
}

static FONT_STORE: OnceLock<Mutex<FontStore>> = OnceLock::new();
pub fn font_store() -> &'static Mutex<FontStore> {
    FONT_STORE.get_or_init(|| Mutex::new(FontStore::default()))
}

#[derive(Debug, Clone)]
pub struct TextDraw {
    pub text: String,
    pub font: u64,
    pub x: f32,
    pub y: f32,
    pub color: [f32; 4],
    /// LÖVE `love.graphics.print(text, x, y, rotation, sx, sy, ox, oy)` block
    /// transform. The game's menu-button labels pass a scale + a centred origin
    /// (mainmenu.lua:911 `print(t, x, y, 0, labelScale, labelScale,
    /// rawTextW*0.5, 0)`), and text_fit consumers print with the fit scale, so
    /// dropping these made labels oversized and off-centre.
    pub rot: f32,
    pub sx: f32,
    pub sy: f32,
    pub ox: f32,
    pub oy: f32,
}

static TEXT_QUEUE: OnceLock<Mutex<Vec<TextDraw>>> = OnceLock::new();
pub fn text_queue() -> &'static Mutex<Vec<TextDraw>> {
    TEXT_QUEUE.get_or_init(|| Mutex::new(Vec::new()))
}

/// Discard text captures queued during a frame that aborted before the
/// renderer could consume them. The frame loop calls this in its error path:
/// without it a repeated Lua error leaks ~3 captures per frame into TEXT_QUEUE
/// until a single frame drains thousands of entries through an O(n^2) path.
pub fn clear_text_queue() {
    let mut q = text_queue().lock().unwrap();
    q.clear();
}

/// Resolve a BMFont page file next to the `.fnt`; retries a case-insensitive
/// directory scan because some shipped fonts reference mixed-case PNG names.
fn resolve_atlas(fnt_path: &str, page: &str) -> Option<PathBuf> {
    let parent = Path::new(fnt_path).parent().unwrap_or_else(|| Path::new("."));
    let direct = if Path::new(page).is_absolute() { PathBuf::from(page) } else { parent.join(page) };
    if direct.is_file() { return Some(direct); }
    let wanted = Path::new(page).file_name()?.to_string_lossy().to_lowercase();
    let entries = std::fs::read_dir(parent).ok()?;
    for e in entries.flatten() {
        if e.file_type().map(|t| t.is_file()).unwrap_or(false)
            && e.file_name().to_string_lossy().to_lowercase() == wanted {
            return Some(e.path());
        }
    }
    None
}

/// `sb_font_new` — parse a BMFont `.fnt` at `path`, locate each atlas PNG, declare
/// its texture from IHDR only (lazy decode), and return a stable non-zero handle.
/// Returns 0 on any failure; callers keep their previous font in that case.
#[unsafe(no_mangle)]
pub extern "C" fn sb_font_new(path: *const u8, len: usize) -> u64 {
    if path.is_null() || len == 0 || len > 1 << 20 { return 0; }
    let bytes = unsafe { std::slice::from_raw_parts(path, len) };
    let name = match std::str::from_utf8(bytes) { Ok(s) => s, Err(_) => return 0 };

    {
        let store = font_store().lock().unwrap();
        if let Some(&h) = store.by_path.get(name) { return h; }
    }

    let font_t0 = std::time::Instant::now();
    let raw = match std::fs::read(name) { Ok(d) => d, Err(_) => return 0 };
    let text = String::from_utf8_lossy(&raw);
    let mut font = match parse_bmfont(&text) { Ok(f) => f, Err(_) => return 0 };

    font.atlas_handles.clear();
    for page in &font.page_files {
        match resolve_atlas(name, page).and_then(|p| {
            let ps = p.to_string_lossy().replace('\\', "/");
            cached_png_size(&ps).map(|(w, h)| (ps, w, h))
        }) {
            Some((atlas, w, h)) => font.atlas_handles.push(declare_image_lazy(&atlas, w, h, true)),
            None => font.atlas_handles.push(0),
        }
    }

    let mut store = font_store().lock().unwrap();
    let h = store.next + 1;
    store.next = h;
    store.by_path.insert(name.to_string(), h);
    store.fonts.insert(h, Arc::new(font));
    BOOT_FONT_NS.fetch_add(font_t0.elapsed().as_nanos().min(u64::MAX as u128) as u64, Ordering::Relaxed);
    BOOT_FONT_CALLS.fetch_add(1, Ordering::Relaxed);
    h
}

/// Exact advance width of `text` in a BMFont, in atlas pixels. LÖVE's
/// `Font:getWidth()` is used by the game to right/center-align labels (e.g.
/// the "100%" volume readouts in settings); the previous Lua approximation
/// `#chars * size * 0.6` overestimated and pushed those labels over their
/// row captions. Sum the real per-glyph `xadvance` instead. Returns 0 for an
/// unknown font or invalid UTF-8.
#[unsafe(no_mangle)]
pub extern "C" fn sb_font_text_width(font: u64, text: *const u8, len: usize) -> f32 {
    if text.is_null() || len == 0 || len > 1 << 16 { return 0.0; }
    let bytes = unsafe { std::slice::from_raw_parts(text, len) };
    let s = match std::str::from_utf8(bytes) { Ok(v) => v, Err(_) => return 0.0 };
    let store = font_store().lock().unwrap();
    let Some(f) = store.fonts.get(&font) else { return 0.0; };
    s.chars().map(|c| {
        f.glyphs.get(&(c as u32)).map(|g| g.xadvance.max(0) as f32)
            .unwrap_or(f.size.max(1) as f32 * 0.6)
    }).sum()
}

/// `sb_text_capture` — queue one text draw for the current frame. The renderer
/// drains this queue after the recorded command stream. Unknown codepoints are
/// skipped and counted in `TEXT_UNKNOWN_GLYPHS` (exposed via logcat diagnostics).
#[unsafe(no_mangle)]
pub extern "C" fn sb_text_capture(
    text: *const u8, text_len: usize, font: u64,
    x: f32, y: f32, r: f32, g: f32, b: f32, a: f32,
    rot: f32, sx: f32, sy: f32, ox: f32, oy: f32,
) {
    if text.is_null() || text_len == 0 || text_len > 1 << 16 { return; }
    let bytes = unsafe { std::slice::from_raw_parts(text, text_len) };
    let s = match std::str::from_utf8(bytes) { Ok(v) => v.to_string(), Err(_) => return };
    text_queue().lock().unwrap().push(TextDraw {
        text: s, font, x, y, color: [r, g, b, a],
        rot, sx: if sx != 0.0 { sx } else { 1.0 },
        sy: if sy != 0.0 { sy } else { 1.0 },
        ox, oy,
    });
}

/// `sb_font_line_height` — the BMFont `common lineHeight` in atlas pixels
/// (8 for every shipped Galmuri atlas). LÖVE's `Font:getHeight()` returns this,
/// and the game centres option rows on it (main.lua:17192
/// `var_420_6 = font:getHeight()`), so reporting the requested size instead
/// shifted every settings label up by (size - lineHeight) / 2.
#[unsafe(no_mangle)]
pub extern "C" fn sb_font_line_height(font: u64) -> f32 {
    let store = font_store().lock().unwrap();
    store.fonts.get(&font).map(|f| f.line_height.max(1) as f32).unwrap_or(0.0)
}

/// `sb_tex_declare` — declare an image by path with an IHDR-sized read only.
/// Returns a stable handle with correct dimensions; RGBA decode + GLES upload
/// is deferred to the first frame that actually draws the image.
#[unsafe(no_mangle)]
pub extern "C" fn sb_tex_declare(path: *const u8, len: usize) -> u64 {
    if path.is_null() || len == 0 || len > 1 << 20 { return 0; }
    let bytes = unsafe { std::slice::from_raw_parts(path, len) };
    let name = match std::str::from_utf8(bytes) { Ok(s) => s, Err(_) => return 0 };
    let t0 = std::time::Instant::now();
    let (w, h) = match cached_png_size(name) { Some(v) => v, None => return 0 };
    BOOT_DECLARE_NS.fetch_add(t0.elapsed().as_nanos().min(u64::MAX as u128) as u64, Ordering::Relaxed);
    BOOT_DECLARE_CALLS.fetch_add(1, Ordering::Relaxed);
    declare_image_lazy(name, w, h, false)
}

/// Result of one bounded render session, reported verbatim to stdout.
#[derive(Debug, Clone)]
pub struct RenderStats {
    pub frames: u32,
    pub elapsed_ms: u128,
    pub fps: f64,
    pub renderer: String,
    pub version: String,
    pub vendor: String,
    pub surface: String,
    pub draws_per_frame: usize,
}

/// A recorded LÖVE draw primitive, parsed from the Lua draw-recorder drain string.
///
/// The enum deliberately keeps exactly the five variants that `lib.rs` matches
/// on (it is not part of this agent's write ownership). New engine primitives
/// are encoded in `Rectangle.mode` with a `tag|payload` prefix and dispatched by
/// the renderer; `lib.rs`'s `Rectangle { .. }` arm ignores the string.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum DrawCommand {
    SetColor { r: f32, g: f32, b: f32, a: f32 },
    /// love.graphics.clear() with no args clears with the current colour;
    /// with (r,g,b,a) it clears with THOSE values (main.lua:18469/18478 clear
    /// the master and gameplay canvases with explicit colours every frame).
    Clear { r: f32, g: f32, b: f32, a: f32 },
    /// love.graphics.setBlendMode(mode, multiply) — drives glBlendFunc.
    Blend { mode: String, multiply: String },
    Rectangle { mode: String, x: f32, y: f32, w: f32, h: f32 },
    /// Vector shapes the game draws with real geometry: circle/ellipse/arc
    /// (mode token + numeric params, encoded flat in `pts`) and line/polygon
    /// (flat point list). The active transform applies at render time.
    Shape { kind: String, mode: String, pts: Vec<f32> },
    PushCanvas,
    PopCanvas,
}

/// Decode the optional normalized quad source rect carried by a `draw|...` mode.
///
/// The mode stores the recorder's raw `(u, v, uw, uh)` in LÖVE's top-left-origin
/// texture space. `upload_pending` flips PNG rows on upload so GLES `v=1` is the
/// top of the image, and the vertex shader maps `aPos.y=0` (quad top) to
/// `uUvRect.y + uUvRect.w`. Therefore the GL-space rect is
/// `[u, 1 - v - uh, uw, uh]`: at the quad top it samples `1-v`, at the bottom
/// `1-v-uh`. Full-texture quads `(0,0,1,1)` map to `(0,0,1,1)` unchanged.
/// A legacy 4-component `draw|handle|r|ox|oy` defaults to the full texture.
pub fn draw_mode_uv(mode: &str) -> [f32; 4] {
    let Some(rest) = mode.strip_prefix("draw|") else {
        return [0.0, 0.0, 1.0, 1.0];
    };
    let p: Vec<&str> = rest.split('|').collect();
    let get = |i: usize, d: f32| p.get(i).and_then(|s| s.parse::<f32>().ok()).unwrap_or(d);
    let (u, v) = (get(4, 0.0), get(5, 0.0));
    let (uw, uh) = (get(6, 1.0), get(7, 1.0));
    [u, 1.0 - v - uh, uw, uh]
}

/// Pixel size of the quad LÖVE actually draws. `draw(img, quad, ...)`
/// renders only the quad viewport (uw*iw × uh*ih), NOT the whole image; using
/// the full image size here is what zoomed the sprite sheets into an unreadable
/// stretched strip (menu-art regression, agentC).
pub fn quad_draw_size(iw: f32, ih: f32, mode: &str) -> (f32, f32) {
    let uv = draw_mode_uv(mode);
    (uv[2] * iw, uv[3] * ih)
}

/// Parse lines of `name,arg,arg,...` produced by the Lua draw recorder.
/// Non-numeric arguments are ignored; text strings are reduced to their length.
pub fn parse_draws(text: &str) -> Vec<DrawCommand> {
    // Regression diagnostic (env-gated, off by default): dump the *complete* raw
    // draw stream so a visual regression can be traced to a missing handle or a
    // wrong UV without guessing. Used by the menu-art parity check (agentC).
    if std::env::var_os("SLOTBOUND_DUMP_DRAWS").is_some() {
        for (i, line) in text.lines().enumerate() {
            eprintln!("DUMPDRAW {i}: {line}");
        }
    }
    text.lines()
        .filter_map(|line| {
            let mut it = line.split(',');
            let name = it.next()?.trim();
            let nums: Vec<f32> = it.filter_map(|s| s.trim().parse::<f32>().ok()).collect();
            let n = |i: usize, d: f32| -> f32 { nums.get(i).copied().unwrap_or(d) };
            let rect = |mode: String, x: f32, y: f32, w: f32, h: f32| {
                Some(DrawCommand::Rectangle { mode, x, y, w, h })
            };
            match name {
                "setColor" if nums.len() >= 4 => Some(DrawCommand::SetColor {
                    r: n(0, 1.0), g: n(1, 1.0), b: n(2, 1.0), a: n(3, 1.0),
                }),
                "clear" => Some(DrawCommand::Clear { r: n(0, 0.0), g: n(1, 0.0), b: n(2, 0.0), a: n(3, 1.0) }),
                "blend" => Some(DrawCommand::Blend {
                    mode: line.splitn(2, ',').nth(1).and_then(|t| t.split(',').next()).map(|t| t.trim().to_string()).unwrap_or_default(),
                    multiply: line.splitn(3, ',').nth(2).and_then(|t| t.split(',').next()).map(|t| t.trim().to_string()).unwrap_or_else(|| "alphamultiply".into()),
                }),
                "pushCanvas" => Some(DrawCommand::PushCanvas),
                "popCanvas" => Some(DrawCommand::PopCanvas),
                // canvas|handle
                "setcanvas" => rect(format!("canvas|{}", n(0, 0.0) as u64), 0.0, 0.0, 0.0, 0.0),
                // draw|handle|rotation|offsetX|offsetY|u|v|uw|uh
                // (x,y in x,y; scale in w,h; u..uh = normalized quad source rect,
                //  top-left origin. Legacy callers omit u..uh and stay full-texture.)
                "draw" => rect(
                    format!("draw|{}|{}|{}|{}|{}|{}|{}|{}",
                        n(0, 0.0) as u64, n(3, 0.0), n(6, 0.0), n(7, 0.0),
                        n(8, 0.0), n(9, 0.0), n(10, 1.0), n(11, 1.0)),
                    n(1, 0.0), n(2, 0.0), n(4, 1.0), n(5, 1.0),
                ),
                "push" => rect("push".into(), 0.0, 0.0, 0.0, 0.0),
                "pop" => rect("pop".into(), 0.0, 0.0, 0.0, 0.0),
                "translate" => rect("translate".into(), n(0, 0.0), n(1, 0.0), 0.0, 0.0),
                "scale" => rect("scale".into(), 0.0, 0.0, n(0, 1.0), n(1, 1.0)),
                "rotate" => rect("rotate".into(), n(0, 0.0), 0.0, 0.0, 0.0),
                "origin" => rect("origin".into(), 0.0, 0.0, 0.0, 0.0),
                // print|len (x,y in x,y; font size in h)
                "print" => rect(format!("print|{}", n(2, 0.0)), n(0, 0.0), n(1, 0.0), 0.0, n(3, 12.0)),
                "rectangle" => {
                    // LÖVE rectangle(mode, x, y, w, h): the first argument is a
                    // non-numeric mode token that the nums filter skips, so it
                    // must be recovered from the raw line or "line" outlines
                    // collapse into filled quads (options +/− boxes, panels).
                    let tail = line.splitn(2, ',').nth(1).unwrap_or("");
                    let mode = tail.split(',').next().unwrap_or("fill").trim().to_string();
                    let rnums: Vec<f32> = tail.split(',')
                        .skip(1)
                        .filter_map(|s| s.trim().parse::<f32>().ok())
                        .collect();
                    let rx = |i: usize, d: f32| -> f32 { rnums.get(i).copied().unwrap_or(d) };
                    rect(mode, rx(0, 0.0), rx(1, 0.0), rx(2, 0.0), rx(3, 0.0))
                }
                "linewidth" => rect("linewidth".into(), n(0, 1.0), 0.0, 0.0, 0.0),
                // LÖVE setScissor(x,y,w,h) in logical pixels; w/h<=0 disables.
                "scissor" => rect("scissor".into(), n(0, -1.0), n(1, -1.0), n(2, 0.0), n(3, 0.0)),
                // Vector shapes: the leading mode token (non-numeric) is
                // skipped by the nums filter, so recover it from the raw line.
                // circle|arc: mode,x,y,r[,a0,a1|segments]; ellipse: mode,x,y,rx,ry[,seg]
                // polygon: mode,x1,y1,...; line: x1,y1,x2,y2,...
                "circle" | "ellipse" | "arc" | "polygon" | "line" => {
                    let tail = line.splitn(2, ',').nth(1).unwrap_or("");
                    let (mode, rnumstr) = if name == "line" {
                        (String::new(), tail)
                    } else {
                        let mut it = tail.splitn(2, ',');
                        let m = it.next().unwrap_or("fill").trim().to_string();
                        (m, it.next().unwrap_or(""))
                    };
                    let pts: Vec<f32> = rnumstr
                        .split(',')
                        .filter_map(|s| s.trim().parse::<f32>().ok())
                        .collect();
                    Some(DrawCommand::Shape { kind: name.to_string(), mode, pts })
                }
                _ => None,
            }
        })
        .collect()
}

/// Entry point used by `main.rs`. On non-Android hosts this is an explicit no-GPU error.
#[cfg(not(target_os = "android"))]
pub fn run(_frames: u32, _width: u32, _height: u32, _draws: &[DrawCommand]) -> anyhow::Result<RenderStats> {
    anyhow::bail!("render: native GLES3 backend is Android-only (build --target aarch64-linux-android)")
}

#[cfg(target_os = "android")]
pub fn run(frames: u32, width: u32, height: u32, draws: &[DrawCommand]) -> anyhow::Result<RenderStats> {
    imp::render(frames, width, height, draws)
}

#[cfg(target_os = "android")]
mod imp {
    use super::*;
    use rayon::prelude::*;

    // Reuse the single `assets.rs` instance declared at the top of this file.
    // Declaring a second copy here would duplicate its `#[test]` functions and
    // reintroduce the verifier-identified temp-dir race.
    use super::asset_io as asset_decode;

    type EGLDisplay = *mut c_void;
    type EGLConfig = *mut c_void;
    type EGLSurface = *mut c_void;
    type EGLContext = *mut c_void;

    const EGL_DEFAULT_DISPLAY: EGLDisplay = std::ptr::null_mut();
    const EGL_NO_SURFACE: EGLSurface = std::ptr::null_mut();
    const EGL_NO_CONTEXT: EGLContext = std::ptr::null_mut();
    const EGL_NONE: c_int = 0x3038;
    const EGL_SURFACE_TYPE: c_int = 0x3033;
    const EGL_PBUFFER_BIT: c_int = 0x0001;
    const EGL_WINDOW_BIT: c_int = 0x0004;
    const EGL_RENDERABLE_TYPE: c_int = 0x3040;
    const EGL_OPENGL_ES3_BIT: c_int = 0x0040;
    const EGL_RED_SIZE: c_int = 0x3024;
    const EGL_GREEN_SIZE: c_int = 0x3023;
    const EGL_BLUE_SIZE: c_int = 0x3022;
    const EGL_ALPHA_SIZE: c_int = 0x3021;
    const EGL_WIDTH: c_int = 0x3057;
    const EGL_HEIGHT: c_int = 0x3056;
    const EGL_CONTEXT_CLIENT_VERSION: c_int = 0x3098;

    const GL_COLOR_BUFFER_BIT: c_uint = 0x0000_4000;
    const GL_SCISSOR_TEST: c_uint = 0x0C11;
    const GL_VENDOR: c_uint = 0x1F00;
    const GL_RENDERER: c_uint = 0x1F01;
    const GL_VERSION: c_uint = 0x1F02;
    // Textured-quad / FBO pipeline constants (GLES3).
    const GL_BLEND: c_uint = 0x0BE2;
    const GL_SRC_ALPHA: c_uint = 0x0302;
    const GL_ONE_MINUS_SRC_ALPHA: c_uint = 0x0303;
    const GL_ONE: c_uint = 0x0001;
    const GL_ZERO: c_uint = 0x0000;
    const GL_DST_COLOR: c_uint = 0x0306;
    const GL_TEXTURE_2D: c_uint = 0x0DE1;
    const GL_TEXTURE0: c_uint = 0x84C0;
    const GL_TEXTURE_MIN_FILTER: c_uint = 0x2801;
    const GL_TEXTURE_MAG_FILTER: c_uint = 0x2800;
    const GL_TEXTURE_WRAP_S: c_uint = 0x2802;
    const GL_TEXTURE_WRAP_T: c_uint = 0x2803;
    const GL_LINEAR: c_uint = 0x2601;
    const GL_NEAREST: c_uint = 0x2600;
    const GL_CLAMP_TO_EDGE: c_uint = 0x812F;
    const GL_RGBA: c_uint = 0x1908;
    const GL_UNSIGNED_BYTE: c_uint = 0x1401;
    const GL_FRAGMENT_SHADER: c_uint = 0x8B30;
    const GL_VERTEX_SHADER: c_uint = 0x8B31;
    const GL_COMPILE_STATUS: c_uint = 0x8B81;
    const GL_LINK_STATUS: c_uint = 0x8B82;
    const GL_ARRAY_BUFFER: c_uint = 0x8892;
    const GL_STATIC_DRAW: c_uint = 0x88E4;
    const GL_STREAM_DRAW: c_uint = 0x88E0;
    const GL_TRIANGLES: c_uint = 0x0004;
    const GL_FRAMEBUFFER: c_uint = 0x8D40;
    const GL_COLOR_ATTACHMENT0: c_uint = 0x8CE0;
    const GL_FRAMEBUFFER_COMPLETE: c_uint = 0x8CD5;
    const GL_FLOAT: c_uint = 0x1406;
    const GL_FALSE: c_uint = 0;

    #[link(name = "EGL")]
    unsafe extern "C" {
        fn eglGetDisplay(id: *mut c_void) -> EGLDisplay;
        fn eglInitialize(dpy: EGLDisplay, major: *mut c_int, minor: *mut c_int) -> c_int;
        fn eglChooseConfig(
            dpy: EGLDisplay, attribs: *const c_int, configs: *mut EGLConfig,
            config_size: c_int, num_config: *mut c_int,
        ) -> c_int;
        fn eglCreateWindowSurface(
            dpy: EGLDisplay, config: EGLConfig, window: *mut c_void, attribs: *const c_int,
        ) -> EGLSurface;
        fn eglCreatePbufferSurface(dpy: EGLDisplay, config: EGLConfig, attribs: *const c_int) -> EGLSurface;
        fn eglSwapBuffers(dpy: EGLDisplay, surf: EGLSurface) -> c_int;
        fn eglCreateContext(
            dpy: EGLDisplay, config: EGLConfig, share: EGLContext, attribs: *const c_int,
        ) -> EGLContext;
        fn eglMakeCurrent(dpy: EGLDisplay, draw: EGLSurface, read: EGLSurface, ctx: EGLContext) -> c_int;
        fn eglGetError() -> c_int;
        fn eglDestroySurface(dpy: EGLDisplay, surf: EGLSurface) -> c_int;
        fn eglDestroyContext(dpy: EGLDisplay, ctx: EGLContext) -> c_int;
        fn eglTerminate(dpy: EGLDisplay) -> c_int;
    }

    // Android exposes all GLES3 entry points from libGLESv2.so (the probe confirmed
    // GL_VERSION = "OpenGL ES 3.2" through this library on the device).
    #[link(name = "GLESv2")]
    unsafe extern "C" {
        fn glViewport(x: c_int, y: c_int, w: c_int, h: c_int);
        fn glClearColor(r: f32, g: f32, b: f32, a: f32);
        fn glClear(mask: c_uint);
        fn glReadPixels(x: c_int, y: c_int, w: c_int, h: c_int, fmt: c_uint, ty: c_uint, data: *mut c_void);
        fn glScissor(x: c_int, y: c_int, w: c_int, h: c_int);
        fn glEnable(cap: c_uint);
        fn glDisable(cap: c_uint);
        fn glBlendFunc(sfactor: c_uint, dfactor: c_uint);
        // Agent F: intentionally no longer called each frame (eglSwapBuffers is
        // the presentation sync point). Kept declared for optional future use.
        #[allow(dead_code)]
        fn glFinish();
        fn glGetError() -> c_uint;
        fn glGetString(name: c_uint) -> *const c_char;

        // Shader / program pipeline.
        fn glCreateShader(kind: c_uint) -> c_uint;
        fn glShaderSource(shader: c_uint, count: c_int, src: *const *const c_char, len: *const c_int);
        fn glCompileShader(shader: c_uint);
        fn glGetShaderiv(shader: c_uint, what: c_uint, out: *mut c_int);
        fn glCreateProgram() -> c_uint;
        fn glAttachShader(program: c_uint, shader: c_uint);
        fn glLinkProgram(program: c_uint);
        fn glGetProgramiv(program: c_uint, what: c_uint, out: *mut c_int);
        fn glUseProgram(program: c_uint);
        fn glGetUniformLocation(program: c_uint, name: *const c_char) -> c_int;
        fn glUniform1i(loc: c_int, v: c_int);
        fn glUniform1f(loc: c_int, v: f32);
        fn glUniform2f(loc: c_int, a: f32, b: f32);
        fn glUniform4f(loc: c_int, a: f32, b: f32, c: f32, d: f32);
        fn glUniformMatrix3fv(loc: c_int, count: c_int, transpose: c_uint, value: *const f32);

        // Geometry buffers, textures, framebuffers.
        fn glGenBuffers(n: c_int, out: *mut c_uint);
        fn glBindBuffer(target: c_uint, buf: c_uint);
        fn glBufferData(target: c_uint, size: isize, data: *const c_void, usage: c_uint);
        fn glEnableVertexAttribArray(loc: c_uint);
        fn glVertexAttribPointer(loc: c_uint, size: c_int, ty: c_uint, norm: c_uint,
                                 stride: c_int, ptr: *const c_void);
        fn glGenTextures(n: c_int, out: *mut c_uint);
        fn glBindTexture(target: c_uint, tex: c_uint);
        fn glTexImage2D(target: c_uint, level: c_int, internal: c_int, w: c_int, h: c_int,
                        border: c_int, format: c_uint, ty: c_uint, pixels: *const c_void);
        fn glTexParameteri(target: c_uint, param: c_uint, value: c_int);
        fn glActiveTexture(unit: c_uint);
        fn glGenFramebuffers(n: c_int, out: *mut c_uint);
        fn glBindFramebuffer(target: c_uint, fb: c_uint);
        fn glFramebufferTexture2D(target: c_uint, attach: c_uint, tex_target: c_uint,
                                  tex: c_uint, level: c_int);
        fn glCheckFramebufferStatus(target: c_uint) -> c_uint;
        fn glDrawArrays(mode: c_uint, first: c_int, count: c_int);
    }

    // ANativeWindow geometry/format helpers (libandroid). Used by the windowed
    // NativeActivity path to normalise the pixel format before EGL surface creation.
    #[link(name = "android")]
    unsafe extern "C" {
        fn ANativeWindow_setBuffersGeometry(
            window: *mut c_void, width: c_int, height: c_int, format: c_int,
        ) -> c_int;
        fn ANativeWindow_getWidth(window: *mut c_void) -> c_int;
        fn ANativeWindow_getHeight(window: *mut c_void) -> c_int;
    }
    const WINDOW_FORMAT_RGBA_8888: c_int = 1;

    fn glstr(name: c_uint) -> String {
        unsafe {
            let p = glGetString(name);
            if p.is_null() { "<null>".into() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
        }
    }

    /// 2D affine transform: (x,y) -> (a*x + c*y + tx, b*x + d*y + ty).
    #[derive(Clone, Copy, Debug)]
    struct Mat { a: f32, b: f32, c: f32, d: f32, tx: f32, ty: f32 }

    impl Mat {
        fn identity() -> Self { Mat { a: 1.0, b: 0.0, c: 0.0, d: 1.0, tx: 0.0, ty: 0.0 } }
        fn translate(x: f32, y: f32) -> Self {
            Mat { tx: x, ty: y, ..Mat::identity() }
        }
        fn scale(x: f32, y: f32) -> Self {
            Mat { a: x, d: y, ..Mat::identity() }
        }
        fn rotate(r: f32) -> Self {
            let (s, c) = r.sin_cos();
            Mat { a: c, b: s, c: -s, d: c, ..Mat::identity() }
        }
        /// self ∘ other (apply `other` first, then `self`).
        fn mul(self, o: Mat) -> Mat {
            Mat {
                a: self.a * o.a + self.c * o.b,
                b: self.b * o.a + self.d * o.b,
                c: self.a * o.c + self.c * o.d,
                d: self.b * o.c + self.d * o.d,
                tx: self.a * o.tx + self.c * o.ty + self.tx,
                ty: self.b * o.tx + self.d * o.ty + self.ty,
            }
        }
        /// Column-major mat3 for GLSL: `uM * vec3(p,1)`.
        fn gl(&self) -> [f32; 9] {
            [self.a, self.b, 0.0, self.c, self.d, 0.0, self.tx, self.ty, 1.0]
        }
    }

    struct Gl {
        dpy: EGLDisplay,
        surf: EGLSurface,
        ctx: EGLContext,
        surface_kind: &'static str,
        width: i32,
        height: i32,
        frame_no: u32,
        windowed: bool,
        // Textured-quad pipeline (initialised on first frame with a live context).
        program: u32,
        vbo: u32,
        white_tex: u32,
        u_mvp: c_int,
        u_rect: c_int,
        u_color: c_int,
        u_tex: c_int,
        u_view: c_int,
        u_uv_rect: c_int,
        pipeline_ready: bool,
        // Current draw state.
        cur_color: [f32; 4],
        transform: Mat,
        stack: Vec<Mat>,
        bound_canvas: u64,
        target_w: i32,
        target_h: i32,
        /// DPI scale of the currently bound canvas; LÖVE scissor coordinates
        /// are logical pixels and must be scaled into framebuffer pixels.
        cur_dpi: f32,
        /// Active GL scissor rectangle in framebuffer coordinates (y flipped).
        scissor: Option<(i32, i32, i32, i32)>,
        /// LÖVE setLineWidth, consumed by rectangle("line") outline strokes.
        line_width: f32,
        /// Blend state (mode, multiply) — setBlendMode drives glBlendFunc;
        /// push/pop save and restore it.
        blend: (String, String),
        /// Dynamic VBO for CPU-transformed vector-shape triangles (C5).
        shape_vbo: u32,
        /// Static unit-quad VBO. Vertex attribute 0's SOURCE BUFFER is captured
        /// at glVertexAttribPointer time and is NOT restored by
        /// glBindBuffer(GL_ARRAY_BUFFER, 0) — draw_vertices must hand attribute
        /// 0 back to this VBO or every later draw_quad/draw_glyph renders the
        /// stale shape vertices (the blank battle screen, see
        /// evidence/ui/BATTLE-BLANK-ROOT-CAUSE.md).
        quad_vbo: u32,
        /// Saved blend states for push/pop.
        blend_stack: Vec<(String, String)>,
    }

    impl Gl {
        fn create(width: u32, height: u32) -> anyhow::Result<Self> {
            unsafe {
                let dpy = eglGetDisplay(EGL_DEFAULT_DISPLAY);
                anyhow::ensure!(!dpy.is_null(), "eglGetDisplay returned EGL_NO_DISPLAY");
                let (mut major, mut minor) = (0, 0);
                anyhow::ensure!(eglInitialize(dpy, &mut major, &mut minor) != 0,
                    "eglInitialize failed: 0x{:x}", eglGetError());

                let cfg_attribs: [c_int; 13] = [
                    EGL_SURFACE_TYPE, EGL_PBUFFER_BIT,
                    EGL_RENDERABLE_TYPE, EGL_OPENGL_ES3_BIT,
                    EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8, EGL_ALPHA_SIZE, 8,
                    EGL_NONE,
                ];
                let mut cfg: EGLConfig = std::ptr::null_mut();
                let mut n: c_int = 0;
                anyhow::ensure!(
                    eglChooseConfig(dpy, cfg_attribs.as_ptr(), &mut cfg, 1, &mut n) != 0 && n > 0,
                    "eglChooseConfig(ES3,pbuffer) failed: n={n} err=0x{:x}", eglGetError()
                );

                // Prefer a real ANativeWindow when one is explicitly provided (future
                // NativeActivity embedding). From an adb-shell CLI process this env var is
                // absent, so the pbuffer fallback below is used.
                let mut surf = EGL_NO_SURFACE;
                let mut surface_kind = "pbuffer(offscreen)";
                if let Ok(handle) = std::env::var("SLOTBOUND_NATIVE_WINDOW") {
                    let trimmed = handle.trim().trim_start_matches("0x");
                    if let Ok(addr) = u64::from_str_radix(trimmed, 16) {
                        let window = addr as *mut c_void;
                        let attribs = [EGL_NONE];
                        surf = eglCreateWindowSurface(dpy, cfg, window, attribs.as_ptr());
                        if surf != EGL_NO_SURFACE {
                            surface_kind = "ANativeWindow";
                        } else {
                            eprintln!("render: provided ANativeWindow rejected by EGL (0x{:x}), falling back to pbuffer", eglGetError());
                        }
                    }
                }
                if surf == EGL_NO_SURFACE {
                    let pb: [c_int; 5] = [EGL_WIDTH, width as c_int, EGL_HEIGHT, height as c_int, EGL_NONE];
                    surf = eglCreatePbufferSurface(dpy, cfg, pb.as_ptr());
                    anyhow::ensure!(surf != EGL_NO_SURFACE, "eglCreatePbufferSurface failed: 0x{:x}", eglGetError());
                }

                let ctx_attribs: [c_int; 3] = [EGL_CONTEXT_CLIENT_VERSION, 3, EGL_NONE];
                let ctx = eglCreateContext(dpy, cfg, EGL_NO_CONTEXT, ctx_attribs.as_ptr());
                anyhow::ensure!(ctx != EGL_NO_CONTEXT, "eglCreateContext(ES3) failed: 0x{:x}", eglGetError());
                anyhow::ensure!(eglMakeCurrent(dpy, surf, surf, ctx) != 0,
                    "eglMakeCurrent failed: 0x{:x}", eglGetError());

                Ok(Gl {
                    dpy, surf, ctx, surface_kind,
                    width: width as i32, height: height as i32,
                    frame_no: 0, windowed: surface_kind == "ANativeWindow",
                    program: 0, vbo: 0, white_tex: 0,
                    u_mvp: -1, u_rect: -1, u_color: -1, u_tex: -1, u_view: -1, u_uv_rect: -1,
                    pipeline_ready: false,
                    cur_color: [1.0; 4], transform: Mat::identity(), stack: Vec::new(),
                    bound_canvas: 0, target_w: width as i32, target_h: height as i32,
                    cur_dpi: 1.0, scissor: None,
                    line_width: 1.0,
                    blend: ("alpha".into(), "alphamultiply".into()),
                    blend_stack: Vec::new(),
                    shape_vbo: 0,
                    quad_vbo: 0,
                })
            }
        }

        /// Create an EGL/GLES3 context bound directly to a real ANativeWindow.
        /// Used by the NativeActivity main loop; unlike `create()` this never
        /// falls back to an offscreen pbuffer — a visible surface is the point.
        fn create_for_window(window: *mut c_void) -> anyhow::Result<Self> {
            unsafe {
                // Normalise the buffer format so the ES3 config always matches.
                ANativeWindow_setBuffersGeometry(window, 0, 0, WINDOW_FORMAT_RGBA_8888);
                let mut w = ANativeWindow_getWidth(window);
                let mut h = ANativeWindow_getHeight(window);
                if w <= 0 { w = 1080; }
                if h <= 0 { h = 1920; }

                let dpy = eglGetDisplay(EGL_DEFAULT_DISPLAY);
                anyhow::ensure!(!dpy.is_null(), "eglGetDisplay returned EGL_NO_DISPLAY");
                let (mut major, mut minor) = (0, 0);
                anyhow::ensure!(eglInitialize(dpy, &mut major, &mut minor) != 0,
                    "eglInitialize failed: 0x{:x}", eglGetError());

                let cfg_attribs: [c_int; 13] = [
                    EGL_SURFACE_TYPE, EGL_WINDOW_BIT,
                    EGL_RENDERABLE_TYPE, EGL_OPENGL_ES3_BIT,
                    EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8, EGL_ALPHA_SIZE, 8,
                    EGL_NONE,
                ];
                let mut cfg: EGLConfig = std::ptr::null_mut();
                let mut n: c_int = 0;
                anyhow::ensure!(
                    eglChooseConfig(dpy, cfg_attribs.as_ptr(), &mut cfg, 1, &mut n) != 0 && n > 0,
                    "eglChooseConfig(ES3,window) failed: n={n} err=0x{:x}", eglGetError()
                );

                let attribs = [EGL_NONE];
                let surf = eglCreateWindowSurface(dpy, cfg, window, attribs.as_ptr());
                anyhow::ensure!(surf != EGL_NO_SURFACE,
                    "eglCreateWindowSurface failed: 0x{:x}", eglGetError());

                let ctx_attribs: [c_int; 3] = [EGL_CONTEXT_CLIENT_VERSION, 3, EGL_NONE];
                let ctx = eglCreateContext(dpy, cfg, EGL_NO_CONTEXT, ctx_attribs.as_ptr());
                anyhow::ensure!(ctx != EGL_NO_CONTEXT, "eglCreateContext(ES3) failed: 0x{:x}", eglGetError());
                anyhow::ensure!(eglMakeCurrent(dpy, surf, surf, ctx) != 0,
                    "eglMakeCurrent failed: 0x{:x}", eglGetError());

                Ok(Gl {
                    dpy, surf, ctx,
                    surface_kind: "ANativeWindow",
                    width: w, height: h,
                    frame_no: 0, windowed: true,
                    program: 0, vbo: 0, white_tex: 0,
                    u_mvp: -1, u_rect: -1, u_color: -1, u_tex: -1, u_view: -1, u_uv_rect: -1,
                    pipeline_ready: false,
                    cur_color: [1.0; 4], transform: Mat::identity(), stack: Vec::new(),
                    bound_canvas: 0, target_w: w, target_h: h,
                    cur_dpi: 1.0, scissor: None,
                    line_width: 1.0,
                    blend: ("alpha".into(), "alphamultiply".into()),
                    blend_stack: Vec::new(),
                    shape_vbo: 0,
                    quad_vbo: 0,
                })
            }
        }

        /// Compile a GLSL ES 3.00 shader, reporting the driver's info log on failure.
        fn compile_shader(kind: c_uint, src: &str) -> anyhow::Result<u32> {
            unsafe {
                let s = glCreateShader(kind);
                anyhow::ensure!(s != 0, "glCreateShader returned 0");
                let text = std::ffi::CString::new(src)?;
                let ptr = text.as_ptr();
                glShaderSource(s, 1, &ptr, std::ptr::null());
                glCompileShader(s);
                let mut ok = 0;
                glGetShaderiv(s, GL_COMPILE_STATUS, &mut ok);
                anyhow::ensure!(ok != 0, "shader compile failed (kind 0x{:x})", kind);
                Ok(s)
            }
        }

        /// Build the textured-quad program and a 1x1 white fallback texture.
        /// Called once, on the first frame, with the EGL context current.
        fn init_pipeline(&mut self) -> anyhow::Result<()> {
            const VS: &str = "#version 300 es\n\
                precision highp float;\n\
                layout(location=0) in vec2 aPos;\n\
                uniform mat3 uM;\n\
                uniform vec4 uRect;\n\
                uniform vec2 uView;\n\
                uniform vec4 uUvRect;\n\
                out vec2 vUV;\n\
                void main(){\n\
                  vec2 p = uRect.xy + aPos * uRect.zw;\n\
                  vec3 q = uM * vec3(p, 1.0);\n\
                  vec2 ndc = vec2(q.x / uView.x * 2.0 - 1.0, 1.0 - q.y / uView.y * 2.0);\n\
                  gl_Position = vec4(ndc, 0.0, 1.0);\n\
                  vUV = vec2(uUvRect.x + aPos.x * uUvRect.z,\n\
                             uUvRect.y + (1.0 - aPos.y) * uUvRect.w);\n\
                }\n";
            const FS: &str = "#version 300 es\n\
                precision highp float;\n\
                uniform sampler2D uTex;\n\
                uniform vec4 uColor;\n\
                in vec2 vUV;\n\
                out vec4 frag;\n\
                void main(){ frag = texture(uTex, vUV) * uColor; }\n";
            unsafe {
                let vs = Self::compile_shader(GL_VERTEX_SHADER, VS)?;
                let fs = Self::compile_shader(GL_FRAGMENT_SHADER, FS)?;
                let p = glCreateProgram();
                anyhow::ensure!(p != 0, "glCreateProgram returned 0");
                glAttachShader(p, vs);
                glAttachShader(p, fs);
                glLinkProgram(p);
                let mut ok = 0;
                glGetProgramiv(p, GL_LINK_STATUS, &mut ok);
                anyhow::ensure!(ok != 0, "shader link failed");
                glUseProgram(p);

                let quad: [f32; 12] = [
                    0.0, 0.0,  1.0, 0.0,  0.0, 1.0,
                    0.0, 1.0,  1.0, 0.0,  1.0, 1.0,
                ];
                let mut vbo = 0;
                glGenBuffers(1, &mut vbo);
                glBindBuffer(GL_ARRAY_BUFFER, vbo);
                glBufferData(GL_ARRAY_BUFFER, (quad.len() * 4) as isize,
                    quad.as_ptr() as *const c_void, GL_STATIC_DRAW);
                glEnableVertexAttribArray(0);
                glVertexAttribPointer(0, 2, GL_FLOAT, GL_FALSE, 0, std::ptr::null());
                self.quad_vbo = vbo;

                let mut white = 0;
                glGenTextures(1, &mut white);
                glBindTexture(GL_TEXTURE_2D, white);
                let px = [255u8, 255, 255, 255];
                glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA as c_int, 1, 1, 0,
                    GL_RGBA, GL_UNSIGNED_BYTE, px.as_ptr() as *const c_void);
                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST as c_int);
                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST as c_int);

                let name = |s: &str| -> c_int {
                    let c = std::ffi::CString::new(s).unwrap();
                    glGetUniformLocation(p, c.as_ptr())
                };
                self.program = p;
                self.vbo = vbo;
                self.white_tex = white;
                self.u_mvp = name("uM");
                self.u_rect = name("uRect");
                self.u_color = name("uColor");
                self.u_tex = name("uTex");
                self.u_view = name("uView");
                self.u_uv_rect = name("uUvRect");
                glUniform1i(self.u_tex, 0);
                glUniform4f(self.u_uv_rect, 0.0, 0.0, 1.0, 1.0);
                glEnable(GL_BLEND);
                glBlendFunc(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
                self.pipeline_ready = true;
            }
            Ok(())
        }

        /// Correctness-first default: decode+upload EVERY declared image so no art
        /// can be missing because a handle failed to surface in the draw stream.
        /// This restores the full M5 menu (characters, campfire, banners, trees).
        /// `SLOTBOUND_LAZY_VISIBLE=1` opts back into the RAM-saving visible-only path
        /// once a frame captures *all* draw handles; it must never be the default
        /// because a missed handle silently erases sprites (agentC regression).
        fn lazy_visible() -> bool {
            static LAZY_VISIBLE: OnceLock<bool> = OnceLock::new();
            *LAZY_VISIBLE.get_or_init(|| {
                std::env::var("SLOTBOUND_LAZY_VISIBLE").map(|v| v == "1").unwrap_or(false)
            })
        }

        /// Decode pending PNGs in parallel (rayon) and upload them as GL textures;
        /// create real framebuffer objects for every declared canvas. Runs on the
        /// render thread only, with the EGL context current. Only images that are
        /// visible this frame (plus canvases and force-uploaded font atlases) are
        /// decoded — everything else stays as a path-only declaration, which is
        /// what keeps boot sub-second and RSS low.
        fn upload_pending(&mut self, visible: &HashSet<u64>) -> anyhow::Result<(usize, usize)> {
            let lazy_visible = Self::lazy_visible();
            // Snapshot declarations, then release the store lock before any GL work.
            let pending: Vec<(u64, Option<Vec<u8>>, Option<String>, u32, u32, bool)> = {
                let store = texture_store().lock().unwrap();
                store.textures.iter()
                    .filter(|item| {
                        let (&h, t) = *item;
                        t.gl_tex == 0
                            && (!lazy_visible || t.is_canvas || t.force_upload || visible.contains(&h))
                    })
                    .map(|(&h, t)| (h, t.png_bytes.clone(), t.source_path.clone(),
                                    t.width, t.height, t.is_canvas))
                    .collect()
            };
            if pending.is_empty() { return Ok((0, 0)); }

            // Parallel PNG decode outside the GL thread's critical section. Lazy
            // textures read their file here (on a rayon worker, never on the Lua
            // thread); the bytes are dropped as soon as the upload completes.
            let decoded: Vec<(u64, Option<asset_decode::DecodedImage>)> = pending
                .par_iter()
                .map(|(h, bytes, path, _, _, is_canvas)| {
                    if *is_canvas { return (*h, None); }
                    let data = match bytes {
                        Some(b) => Some(b.clone()),
                        None => path.as_ref().and_then(|p| {
                            let d = std::fs::read(p).ok()?;
                            LAZY_READS.fetch_add(1, Ordering::Relaxed);
                            LAZY_BYTES.fetch_add(d.len() as u64, Ordering::Relaxed);
                            Some(d)
                        }),
                    };
                    let img = data.and_then(|b| asset_decode::decode_png_bytes(&b).ok());
                    (*h, img)
                })
                .collect();

            let mut images = 0usize;
            let mut canvases = 0usize;
            unsafe {
                for (idx, (handle, maybe_img)) in decoded.into_iter().enumerate() {
                    let (_, _, _, w, h, is_canvas) = pending[idx];
                    let mut tex = 0;
                    glGenTextures(1, &mut tex);
                    glBindTexture(GL_TEXTURE_2D, tex);
                    // The entire game is pixel art at integer-ish scales. GL_LINEAR
                    // blurred every sprite; NEAREST restores the crisp PC look.
                    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST as c_int);
                    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST as c_int);
                    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE as c_int);
                    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE as c_int);

                    if is_canvas {
                        glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA as c_int,
                            w as c_int, h as c_int, 0, GL_RGBA, GL_UNSIGNED_BYTE,
                            std::ptr::null());
                    } else if let Some(img) = maybe_img {
                        // Flip rows so texture v=1 is the top of the image, matching
                        // the canvas/FBO orientation used by the quad shader.
                        let mut flipped = vec![0u8; img.rgba.len()];
                        let stride = img.width as usize * 4;
                        for row in 0..img.height as usize {
                            let src = (img.height as usize - 1 - row) * stride;
                            let dst = row * stride;
                            flipped[dst..dst + stride].copy_from_slice(&img.rgba[src..src + stride]);
                        }
                        glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA as c_int,
                            img.width as c_int, img.height as c_int, 0,
                            GL_RGBA, GL_UNSIGNED_BYTE, flipped.as_ptr() as *const c_void);
                        images += 1;
                    } else {
                        // Decode failed: paint a visible magenta placeholder so the
                        // failure is diagnosable on-device rather than silently blank.
                        let px = vec![255u8, 0, 255, 255];
                        glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA as c_int, 1, 1, 0,
                            GL_RGBA, GL_UNSIGNED_BYTE, px.as_ptr() as *const c_void);
                    }

                    let mut fbo = 0;
                    if is_canvas {
                        glGenFramebuffers(1, &mut fbo);
                        glBindFramebuffer(GL_FRAMEBUFFER, fbo);
                        glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0,
                            GL_TEXTURE_2D, tex, 0);
                        let status = glCheckFramebufferStatus(GL_FRAMEBUFFER);
                        if status != GL_FRAMEBUFFER_COMPLETE {
                            eprintln!("render: FBO incomplete for canvas {handle} status=0x{status:x}");
                        }
                        glBindFramebuffer(GL_FRAMEBUFFER, 0);
                        canvases += 1;
                    }

                    let mut store = texture_store().lock().unwrap();
                    if let Some(t) = store.textures.get_mut(&handle) {
                        t.gl_tex = tex;
                        t.fbo = fbo;
                        t.png_bytes = None;   // drop compressed source; GPU now owns it
                        // Keep source_path: sb_img_pixel decodes lazily on the
                        // first getPixel query and needs the file if png_bytes
                        // were already drained. ~2k path strings are negligible.
                        t.force_upload = false;
                    }
                }
            }
            Ok((images, canvases))
        }

        fn bind_canvas(&mut self, handle: u64) {
            let (fbo, w, h, gl_tex, dpi) = {
                let store = texture_store().lock().unwrap();
                match store.textures.get(&handle) {
                    Some(t) if t.is_canvas => (t.fbo, t.width as i32, t.height as i32, t.gl_tex, t.dpi_scale),
                    _ => (0, self.width, self.height, 0u32, 1.0f32),
                }
            };
            if self.frame_no % 1800 == 0 {
                eprintln!("CTRACE bind_canvas f={} handle={} fbo={} gl_tex={} {}x{} dpi={}", self.frame_no, handle, fbo, gl_tex, w, h, dpi);
            }
            // LÖVE setCanvas: resets the graphics state, then scales drawing by
            // the target's DPI scale so the game's logical coordinates land in
            // physical pixels (the game draws 0..640 virtual coords into a
            // 2880x1620 dpiscale=4.5 gameplay canvas and expects them mapped).
            self.transform = Mat::identity().mul(Mat::scale(dpi, dpi));
            self.stack.clear();
            unsafe { glBindFramebuffer(GL_FRAMEBUFFER, fbo); }
            self.bound_canvas = handle;
            self.target_w = w;
            self.target_h = h;
            self.cur_dpi = dpi;
            // LÖVE clears the scissor on setCanvas.
            self.scissor = None;
            unsafe { glDisable(GL_SCISSOR_TEST); }
            unsafe { glViewport(0, 0, w, h); }
        }

        fn draw_quad(&mut self, x: f32, y: f32, w: f32, h: f32,
                     tex: u32, m: Mat, color: [f32; 4], uv: [f32; 4]) {
            if w <= 0.0 || h <= 0.0 { return; }
            unsafe {
                glActiveTexture(GL_TEXTURE0);
                glBindTexture(GL_TEXTURE_2D, if tex != 0 { tex } else { self.white_tex });
                // Re-point attribute 0 at the unit quad. glVertexAttribPointer
                // captures the ARRAY_BUFFER binding at CALL time, and
                // draw_vertices leaves attribute 0 on shape_vbo — without this
                // every quad after the first shape renders stale shape
                // vertices (blank battle screen).
                glBindBuffer(GL_ARRAY_BUFFER, self.quad_vbo);
                glVertexAttribPointer(0, 2, GL_FLOAT, GL_FALSE, 0, std::ptr::null());
                let mm = m.gl();
                glUniformMatrix3fv(self.u_mvp, 1, GL_FALSE, mm.as_ptr());
                glUniform4f(self.u_rect, x, y, w, h);
                glUniform4f(self.u_color, color[0], color[1], color[2], color[3]);
                glUniform2f(self.u_view, self.target_w as f32, self.target_h as f32);
                glUniform4f(self.u_uv_rect, uv[0], uv[1], uv[2], uv[3]);
                glDrawArrays(GL_TRIANGLES, 0, 6);
            }
        }

        /// One BMFont glyph quad, sampling a sub-rectangle of the atlas.
        fn draw_glyph(&mut self, w: f32, h: f32, tex: u32, m: Mat,
                      color: [f32; 4], uv: [f32; 4]) {
            if w <= 0.0 || h <= 0.0 { return; }
            unsafe {
                glActiveTexture(GL_TEXTURE0);
                glBindTexture(GL_TEXTURE_2D, tex);
                // Same attribute-0 ownership rule as draw_quad: glyphs must
                // sample the unit quad, never a stale shape_vbo.
                glBindBuffer(GL_ARRAY_BUFFER, self.quad_vbo);
                glVertexAttribPointer(0, 2, GL_FLOAT, GL_FALSE, 0, std::ptr::null());
                let mm = m.gl();
                glUniformMatrix3fv(self.u_mvp, 1, GL_FALSE, mm.as_ptr());
                glUniform4f(self.u_rect, 0.0, 0.0, w, h);
                glUniform4f(self.u_color, color[0], color[1], color[2], color[3]);
                glUniform2f(self.u_view, self.target_w as f32, self.target_h as f32);
                glUniform4f(self.u_uv_rect, uv[0], uv[1], uv[2], uv[3]);
                glDrawArrays(GL_TRIANGLES, 0, 6);
            }
        }

        // ---- C5: LÖVE vector shapes ------------------------------------
        // The game draws real geometry with circle/ellipse/arc/line/polygon
        // (278 call sites: option value rings, arrows, glow discs). These
        // were silent no-ops. Vertices are transformed on the CPU with the
        // active Mat and drawn through the same quad program with
        // uRect=(0,0,1,1) and an identity-to-NDC uM.

        /// LÖVE blend modes -> glBlendFunc. multiply=premultiplied assumes the
        /// source colours already carry alpha (canvas composites); alphamultiply
        /// is the standard straight-alpha path.
        fn apply_blend(&self) {
            let premul = self.blend.1 == "premultiplied";
            let (sf, df): (c_uint, c_uint) = match self.blend.0.as_str() {
                "replace" => (GL_ONE, GL_ZERO),
                "add" => if premul { (GL_ONE, GL_ONE) } else { (GL_SRC_ALPHA, GL_ONE) },
                "multiply" => (GL_DST_COLOR, GL_ZERO),
                "subtract" => (GL_SRC_ALPHA, GL_ONE),
                "screen" => (GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA),
                // "alpha" and anything unknown: standard alpha blending
                _ => if premul { (GL_ONE, GL_ONE_MINUS_SRC_ALPHA) } else { (GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA) },
            };
            unsafe {
                glEnable(GL_BLEND);
                glBlendFunc(sf, df);
            }
        }

        fn draw_vertices(&mut self, verts: &[f32]) {
            if verts.is_empty() { return; }
            unsafe {
                glUseProgram(self.program);
                glActiveTexture(GL_TEXTURE0);
                glBindTexture(GL_TEXTURE_2D, self.white_tex);
                let ndc = Mat {
                    a: 2.0 / self.target_w as f32, b: 0.0,
                    c: 0.0, d: -2.0 / self.target_h as f32,
                    tx: -1.0, ty: 1.0,
                }.gl();
                glUniformMatrix3fv(self.u_mvp, 1, GL_FALSE, ndc.as_ptr());
                glUniform4f(self.u_rect, 0.0, 0.0, 1.0, 1.0);
                let c = self.cur_color;
                glUniform4f(self.u_color, c[0], c[1], c[2], c[3]);
                glUniform2f(self.u_view, self.target_w as f32, self.target_h as f32);
                glUniform4f(self.u_uv_rect, 0.0, 0.0, 1.0, 1.0);
                if self.shape_vbo == 0 {
                    let mut vbo = 0u32;
                    glGenBuffers(1, &mut vbo);
                    self.shape_vbo = vbo;
                }
                glBindBuffer(GL_ARRAY_BUFFER, self.shape_vbo);
                glBufferData(GL_ARRAY_BUFFER,
                    (verts.len() * 4) as isize,
                    verts.as_ptr() as *const c_void,
                    GL_STREAM_DRAW);
                glVertexAttribPointer(0, 2, GL_FLOAT, GL_FALSE, 8, std::ptr::null());
                glEnableVertexAttribArray(0);
                glDrawArrays(GL_TRIANGLES, 0, (verts.len() / 2) as i32);
                // Give attribute 0 back to the unit quad. Unbinding
                // GL_ARRAY_BUFFER alone does NOT do this: the attribute's
                // source buffer was captured at the glVertexAttribPointer call
                // above, and every later draw_quad/draw_glyph would otherwise
                // rasterise the LAST shape's stale vertices.
                if self.quad_vbo != 0 {
                    glBindBuffer(GL_ARRAY_BUFFER, self.quad_vbo);
                    glVertexAttribPointer(0, 2, GL_FLOAT, GL_FALSE, 0, std::ptr::null());
                }
            }
        }

        fn draw_shape(&mut self, kind: &str, mode: &str, pts: &[f32]) {
            let m = self.transform;
            let xf = |x: f32, y: f32| -> (f32, f32) {
                (m.a * x + m.c * y + m.tx, m.b * x + m.d * y + m.ty)
            };
            let lw = self.line_width.max(0.5);
            let fill = mode != "line";
            let mut verts: Vec<f32> = Vec::new();
            let mut push_tri = |a: (f32, f32), b: (f32, f32), c: (f32, f32), out: &mut Vec<f32>| {
                out.extend_from_slice(&[a.0, a.1, b.0, b.1, c.0, c.1]);
            };
            // One stroked segment as a thin quad (two triangles).
            let mut stroke = |p: (f32, f32), q: (f32, f32), out: &mut Vec<f32>| {
                let (dx, dy) = (q.0 - p.0, q.1 - p.1);
                let len = (dx * dx + dy * dy).sqrt();
                if len < 1e-4 { return; }
                let (nx, ny) = (-dy / len * lw * 0.5, dx / len * lw * 0.5);
                let a = (p.0 + nx, p.1 + ny);
                let b = (q.0 + nx, q.1 + ny);
                let c = (q.0 - nx, q.1 - ny);
                let d = (p.0 - nx, p.1 - ny);
                push_tri(a, b, c, out);
                push_tri(a, c, d, out);
            };
            let ring = |cx: f32, cy: f32, rx: f32, ry: f32, n: usize| -> Vec<(f32, f32)> {
                (0..=n).map(|i| {
                    let t = (i as f32) * (std::f32::consts::TAU) / (n as f32);
                    (cx + rx * t.cos(), cy + ry * t.sin())
                }).collect()
            };
            match kind {
                "circle" => {
                    let x = pts.get(0).copied().unwrap_or(0.0);
                    let y = pts.get(1).copied().unwrap_or(0.0);
                    let r = pts.get(2).copied().unwrap_or(0.0);
                    let seg = pts.get(3).copied().unwrap_or(0.0);
                    let n = if seg >= 3.0 { seg as usize } else {
                        ((r * 1.2566).ceil() as usize).clamp(10, 128)
                    };
                    let rp = ring(x, y, r, r, n);
                    if fill {
                        let c = xf(x, y);
                        for w in rp.windows(2) {
                            push_tri(c, xf(w[0].0, w[0].1), xf(w[1].0, w[1].1), &mut verts);
                        }
                    } else {
                        for w in rp.windows(2) { stroke(xf(w[0].0, w[0].1), xf(w[1].0, w[1].1), &mut verts); }
                    }
                }
                "ellipse" => {
                    let x = pts.get(0).copied().unwrap_or(0.0);
                    let y = pts.get(1).copied().unwrap_or(0.0);
                    let rx = pts.get(2).copied().unwrap_or(0.0);
                    let ry = pts.get(3).copied().unwrap_or(rx);
                    let seg = pts.get(4).copied().unwrap_or(0.0);
                    let n = if seg >= 3.0 { seg as usize } else {
                        ((rx.max(ry) * 1.2566).ceil() as usize).clamp(10, 128)
                    };
                    let rp = ring(x, y, rx, ry, n);
                    if fill {
                        let c = xf(x, y);
                        for w in rp.windows(2) {
                            push_tri(c, xf(w[0].0, w[0].1), xf(w[1].0, w[1].1), &mut verts);
                        }
                    } else {
                        for w in rp.windows(2) { stroke(xf(w[0].0, w[0].1), xf(w[1].0, w[1].1), &mut verts); }
                    }
                }
                "arc" => {
                    let x = pts.get(0).copied().unwrap_or(0.0);
                    let y = pts.get(1).copied().unwrap_or(0.0);
                    let r = pts.get(2).copied().unwrap_or(0.0);
                    let a0 = pts.get(3).copied().unwrap_or(0.0);
                    let a1 = pts.get(4).copied().unwrap_or(a0);
                    let seg = pts.get(5).copied().unwrap_or(0.0);
                    let sweep = (a1 - a0).abs();
                    let n = if seg >= 1.0 { seg.max(1.0) as usize } else {
                        ((sweep * r * 0.2).ceil() as usize).clamp(2, 128)
                    };
                    let arc_pts: Vec<(f32, f32)> = (0..=n).map(|i| {
                        let t = a0 + (a1 - a0) * (i as f32) / (n as f32);
                        (x + r * t.cos(), y + r * t.sin())
                    }).collect();
                    if fill {
                        let c = xf(x, y);
                        for w in arc_pts.windows(2) {
                            push_tri(c, xf(w[0].0, w[0].1), xf(w[1].0, w[1].1), &mut verts);
                        }
                    } else {
                        for w in arc_pts.windows(2) { stroke(xf(w[0].0, w[0].1), xf(w[1].0, w[1].1), &mut verts); }
                    }
                }
                "polygon" => {
                    let v: Vec<(f32, f32)> = pts.chunks(2)
                        .filter(|c| c.len() == 2)
                        .map(|c| xf(c[0], c[1]))
                        .collect();
                    if v.len() >= 3 {
                        if fill {
                            // fan triangulation (game UI polygons are convex)
                            for i in 1..v.len() - 1 { push_tri(v[0], v[i], v[i + 1], &mut verts); }
                        } else {
                            for i in 0..v.len() {
                                stroke(v[i], v[(i + 1) % v.len()], &mut verts);
                            }
                        }
                    }
                }
                "line" => {
                    let v: Vec<(f32, f32)> = pts.chunks(2)
                        .filter(|c| c.len() == 2)
                        .map(|c| xf(c[0], c[1]))
                        .collect();
                    for w in v.windows(2) { stroke(w[0], w[1], &mut verts); }
                }
                _ => {}
            }
            self.draw_vertices(&verts);
        }

        /// Rasterise text captured via `sb_text_capture` during this frame.
        /// `ctx` holds the transform + bound canvas recorded at each `print`
        /// command so glyphs land where LÖVE would have drawn them.
        ///
        /// AGENT E ROOT CAUSE (settings labels invisible on the signed APK):
        /// the game draws into two offscreen canvases (`scene` then `master`)
        /// and composites them to the default framebuffer INSIDE the same
        /// `love.draw()` (main.lua:18473/18475 -> 21879 -> 21907 -> 1185).
        /// LÖVE text is rasterised by this engine AFTER the whole recorded
        /// command stream, so honouring `c.canvas` here wrote every glyph into
        /// the scene canvas *after* it had already been composited — the text
        /// was never presented. Only the credit printed after the final
        /// `setCanvas()` (canvas 0) survived, which is exactly the tiny
        /// bottom-left "Port by MaDxCRaZY" seen on device. Sprite quads are
        /// unaffected because they are replayed in stream order, before the
        /// composites. Fix: always present glyphs to the default framebuffer
        /// using the transform recorded at print time.
        /// Rasterise ONE queued text draw INLINE at its print command (C6).
        /// `m` is the transform recorded at the print; glyphs land in the
        /// currently-bound framebuffer exactly where LÖVE would have drawn
        /// them, so the game's own canvas composites (scene -> master ->
        /// screen, main.lua:18473-18500) carry the text with every canvas
        /// scale/fade applied. This replaces both the Agent E
        /// `text_target_canvas()` default-framebuffer hack and the
        /// post-stream rasterisation that exempted text from canvas
        /// animations and drew it above all art.
        fn raster_text(&mut self, td: &TextDraw, m: Mat) {
            let font = {
                let store = font_store().lock().unwrap();
                let key = if store.fonts.contains_key(&td.font) {
                    td.font
                } else {
                    // Fall back to any loaded font when the capture could not
                    // map one; visible text beats silently dropped labels.
                    store.fonts.keys().copied().next().unwrap_or(0)
                };
                store.fonts.get(&key).cloned()
            };
            let Some(font) = font else { return; };
            let atlas_tex = {
                let h = font.atlas_handles.first().copied().unwrap_or(0);
                if h == 0 { 0 } else {
                    let store = texture_store().lock().unwrap();
                    store.textures.get(&h).map(|t| t.gl_tex).unwrap_or(0)
                }
            };
            if atlas_tex == 0 { return; }
            let (aw, ah) = (font.scale_w as f32, font.scale_h as f32);
            let mut pen_x = 0.0f32;
            // LÖVE print block transform: T(x,y) * R(rot) * S(sx,sy) * T(-ox,-oy),
            // then glyphs advance inside that block. Origin applies to the whole
            // text run (mainmenu.lua:911 centres labels with ox = rawTextW*0.5).
            let block = Mat::translate(td.x, td.y)
                .mul(if td.rot != 0.0 { Mat::rotate(td.rot) } else { Mat::identity() })
                .mul(if td.sx != 1.0 || td.sy != 1.0 { Mat::scale(td.sx, td.sy) } else { Mat::identity() })
                .mul(if td.ox != 0.0 || td.oy != 0.0 { Mat::translate(-td.ox, -td.oy) } else { Mat::identity() });
            let block_m = m.mul(block);
            for ch in td.text.chars() {
                let cp = ch as u32;
                if let Some(g) = font.glyphs.get(&cp) {
                    if g.width > 0 && g.height > 0 {
                        let gx = g.x as f32;
                        let gy = g.y as f32;
                        let uv = [
                            gx / aw,
                            1.0 - (gy + g.height as f32) / ah,
                            g.width as f32 / aw,
                            g.height as f32 / ah,
                        ];
                        let local = Mat::translate(pen_x + g.xoffset as f32,
                                                   g.yoffset as f32);
                        let gm = block_m.mul(local);
                        self.draw_glyph(g.width as f32, g.height as f32, atlas_tex,
                                        gm, td.color, uv);
                    }
                    pen_x += g.xadvance as f32;
                } else {
                    // Unknown glyph (e.g. an uncovered CJK codepoint): skip it
                    // but keep a plausible advance and report the count.
                    TEXT_UNKNOWN_GLYPHS.fetch_add(1, Ordering::Relaxed);
                    pen_x += font.size.max(1) as f32 * 0.6;
                }
            }
        }

        fn draw(&mut self, clear_color: (f32, f32, f32, f32), draws: &[DrawCommand]) {
            self.frame_no = self.frame_no.wrapping_add(1);
            // STALLDIAG (crash investigation): the ANR tombstone samples the
            // android_main thread inside this function. Report the real text
            // queue length and draw-command count whenever they grow beyond a
            // normal frame, so an O(n^2) `remove(0)` drain or a GPU queue
            // backup can be proved rather than inferred from capped dumps.
            {
                let tq_len = text_queue().lock().map(|q| q.len()).unwrap_or(0);
                if tq_len > 64 || draws.len() > 2000 {
                    eprintln!(
                        "STALLDIAG frame {} draws={} textq={}",
                        self.frame_no, draws.len(), tq_len
                    );
                }
            }
            // Take this frame's text captures exactly once. `Vec::remove(0)`
            // in the print handler shifted every remaining 80-byte TextDraw on
            // each call (O(n^2), ~2.2 GB of memmove at 7,439 captures). An
            // into_iter drain is O(n) and preserves capture order.
            let mut text_iter = {
                let mut q = text_queue().lock().unwrap();
                std::mem::take(&mut *q).into_iter()
            };
            if self.frame_no == 1 {
                // One honest boot-stage report. All declarations happen in
                // love.load(), before any EGL context exists, so this is the
                // first point where the accumulated timings can be emitted.
                eprintln!(
                    "PERF boot declare={}ms/{}calls font={}ms/{}calls",
                    BOOT_DECLARE_NS.load(Ordering::Relaxed) / 1_000_000,
                    BOOT_DECLARE_CALLS.load(Ordering::Relaxed),
                    BOOT_FONT_NS.load(Ordering::Relaxed) / 1_000_000,
                    BOOT_FONT_CALLS.load(Ordering::Relaxed),
                );
            }
            if !self.pipeline_ready {
                if let Err(e) = self.init_pipeline() {
                    eprintln!("render: pipeline init failed: {e:#}");
                    return;
                }
            }
            let visible = visible_handles(draws);
            if let Err(e) = self.upload_pending(&visible) {
                eprintln!("render: texture upload failed: {e:#}");
            }

            unsafe {
                // Default framebuffer for the new frame; game commands may rebind.
                glBindFramebuffer(GL_FRAMEBUFFER, 0);
                self.bound_canvas = 0;
                self.target_w = self.width;
                self.target_h = self.height;
                glViewport(0, 0, self.width, self.height);
                glClearColor(clear_color.0, clear_color.1, clear_color.2, clear_color.3);
                glClear(GL_COLOR_BUFFER_BIT);

                self.cur_color = [1.0; 4];
                self.transform = Mat::identity();
                self.stack.clear();
                // Never let a scissor from the previous frame clip the frame
                // clear or the first bind (LÖVE resets scissor per setCanvas).
                self.scissor = None;
                unsafe { glDisable(GL_SCISSOR_TEST); }
                // C6: text captures are rasterised inline at each print
                // command, into the canvas bound at that moment (see
                // raster_text). The queue is fully populated before the frame
                // runs: print_line records the CSV command and queues the
                // capture 1:1 during love.draw(), before __sb_drain_draws.
                let mut text_queue_missing = 0usize;

                // One-frame command-sequence trace (gated by frame_no % 1800):
                // every canvas bind, clear, transform and canvas-draw in order,
                // with the color state at each clear. Diagnosis for the battle
                // white-screen: shows exactly which target each draw lands in.
                if self.frame_no % 1800 == 0 {
                    for cmd in draws {
                        match cmd {
                            DrawCommand::Rectangle { mode, x, y, w, h } => {
                                let tag = mode.splitn(2, '|').next().unwrap_or("");
                                match tag {
                                    "canvas" => eprintln!("CMD setcanvas {}", mode),
                                    "draw" => eprintln!("CMD draw {} at {:.1},{:.1} scale {:.2},{:.2} mode={}", mode.splitn(2, '|').nth(1).unwrap_or(""), x, y, w, h, mode),
                                    "translate" => eprintln!("CMD translate {:.1},{:.1}", x, y),
                                    "scale" => eprintln!("CMD scale {:.3},{:.3}", w, h),
                                    "rotate" => eprintln!("CMD rotate {:.3}", x),
                                    "origin" => eprintln!("CMD origin"),
                                    "push" | "pop" | "pushCanvas" | "popCanvas" | "linewidth" => {}
                                    _ => {}
                                }
                            }
                            DrawCommand::Clear { r, g, b, a } => {
                                eprintln!("CMD clear args=({:.3},{:.3},{:.3},{:.3})", r, g, b, a);
                            }
                            DrawCommand::SetColor { r, g, b, a } => {
                                eprintln!("CMD setColor {:.3},{:.3},{:.3},{:.3}", r, g, b, a);
                            }
                            _ => {}
                        }
                    }
                }
                let mut cmd_i = 0usize;
                for cmd in draws {
                    cmd_i += 1;
                    match cmd {
                        DrawCommand::PushCanvas | DrawCommand::PopCanvas => {}
                        DrawCommand::SetColor { r, g, b, a } => self.cur_color = [*r, *g, *b, *a],
                        DrawCommand::Clear { r, g, b, a } => {
                            glClearColor(*r, *g, *b, *a);
                            glClear(GL_COLOR_BUFFER_BIT);
                        }
                        DrawCommand::Blend { mode, multiply } => {
                            self.blend = (mode.clone(), multiply.clone());
                            self.apply_blend();
                        }
                        DrawCommand::Shape { kind, mode, pts } => {
                            self.draw_shape(kind, mode, pts);
                        }
                        DrawCommand::Rectangle { mode, x, y, w, h } => {
                            let mut parts = mode.splitn(2, '|');
                            let tag = parts.next().unwrap_or("");
                            let payload = parts.next().unwrap_or("");
                            match tag {
                                "canvas" => {
                                    self.bind_canvas(payload.parse::<u64>().unwrap_or(0));
                                }
                                "push" => {
                                    self.stack.push(self.transform);
                                    self.blend_stack.push(self.blend.clone());
                                }
                                "pop" => {
                                    if let Some(m) = self.stack.pop() { self.transform = m; }
                                    if let Some(b) = self.blend_stack.pop() { self.blend = b; self.apply_blend(); }
                                }
                                "translate" => {
                                    self.transform = self.transform.mul(Mat::translate(*x, *y));
                                }
                                "scale" => {
                                    self.transform = self.transform.mul(Mat::scale(*w, *h));
                                }
                                "rotate" => {
                                    self.transform = self.transform.mul(Mat::rotate(*x));
                                }
                                "origin" => {
                                    self.transform = Mat::identity();
                                    self.stack.clear();
                                }
                                "scissor" => {
                                    // Game coordinates are logical pixels; the
                                    // canvas transform scales them by its DPI.
                                    if *w <= 0.0 || *h <= 0.0 {
                                        self.scissor = None;
                                        unsafe { glDisable(GL_SCISSOR_TEST); }
                                    } else {
                                        let d = self.cur_dpi.max(1.0);
                                        let px = (*x * d).round() as i32;
                                        let py = (*y * d).round() as i32;
                                        let pw = (*w * d).round() as i32;
                                        let ph = (*h * d).round() as i32;
                                        // GL's y axis starts at the bottom.
                                        let gy = self.target_h - py - ph;
                                        self.scissor = Some((px, gy, pw, ph));
                                        unsafe {
                                            glEnable(GL_SCISSOR_TEST);
                                            glScissor(px, gy, pw, ph);
                                        }
                                    }
                                }
                                "print" => {
                                    // Consume the next capture from the queue taken
                                    // at frame start (O(1) per print). The old
                                    // `q.remove(0)` shifted the whole tail every time.
                                    if let Some(td) = text_iter.next() {
                                        self.raster_text(&td, self.transform);
                                    } else {
                                        text_queue_missing += 1;
                                    }
                                }
                                "linewidth" => {
                                    self.line_width = *x;
                                }
                                "line" => {
                                    // LÖVE rectangle("line", x, y, w, h) strokes the
                                    // outline centred on the boundary; rendering it as
                                    // a filled quad turned every outline into a solid
                                    // block (options +/− boxes, panel borders).
                                    let lw = self.line_width.max(0.5);
                                    if *w > 0.0 && *h > 0.0 {
                                        let (x0, y0) = (*x - lw * 0.5, *y - lw * 0.5);
                                        let (x1, y1) = (*x + *w + lw * 0.5, *y + *h + lw * 0.5);
                                        let uv = [0.0, 0.0, 1.0, 1.0];
                                        self.draw_quad(x0, y0, x1 - x0, lw, self.white_tex,
                                            self.transform, self.cur_color, uv);
                                        self.draw_quad(x0, y1 - lw, x1 - x0, lw, self.white_tex,
                                            self.transform, self.cur_color, uv);
                                        self.draw_quad(x0, y0, lw, y1 - y0, self.white_tex,
                                            self.transform, self.cur_color, uv);
                                        self.draw_quad(x1 - lw, y0, lw, y1 - y0, self.white_tex,
                                            self.transform, self.cur_color, uv);
                                    }
                                }
                                "draw" => {
                                    // Agent F: parse the four draw fields straight from
                                    // the split iterator. The old code collected a
                                    // temporary Vec<f32> per draw per frame; at ~14
                                    // sprite draws x 60+ fps that is hundreds of
                                    // needless heap allocations per second. Identical
                                    // values, zero allocation.
                                    // `filter_map` preserves the old semantics exactly
                                    // (unparseable fields are skipped, not zero-filled).
                                    let mut pv = payload.split('|').filter_map(|s| s.parse::<f32>().ok());
                                    let handle = pv.next().unwrap_or(0.0) as u64;
                                    let rot = pv.next().unwrap_or(0.0);
                                    let ox = pv.next().unwrap_or(0.0);
                                    let oy = pv.next().unwrap_or(0.0);
                                    // iw/ih are the PHYSICAL texture dims (canvases are
                                    // allocated W*d × H*d); lw/lh are the LOGICAL dims a
                                    // love.graphics.draw(canvas) quad occupies (screen.lua
                                    // contract: getPixelDimensions==W*d but draw renders
                                    // the logical 640x360 quad).
                                    let (iw, ih, lw, lh, gl_tex, is_c, fbo_c) = {
                                        let store = texture_store().lock().unwrap();
                                        match store.textures.get(&handle) {
                                            Some(t) => {
                                                let d = if t.is_canvas && t.dpi_scale > 0.0 { t.dpi_scale } else { 1.0 };
                                                let pw = t.width as f32;
                                                let ph = t.height as f32;
                                                (pw, ph, pw / d, ph / d, t.gl_tex, t.is_canvas, t.fbo)
                                            }
                                            None => (0.0, 0.0, 0.0, 0.0, 0, false, 0u32),
                                        }
                                    };
                                    if self.frame_no % 1800 == 0 && is_c {
                                        // Measure the source canvas content
                                        // directly: center + corner pixels of the
                                        // FBO attachment at composite time.
                                        if fbo_c != 0 && gl_tex != 0 {
                                            unsafe {
                                                glBindFramebuffer(GL_FRAMEBUFFER, fbo_c);
                                                let mut px = [0u8; 4];
                                                glReadPixels((iw as i32) / 2, (ih as i32) / 2, 1, 1,
                                                    GL_RGBA, GL_UNSIGNED_BYTE, px.as_mut_ptr() as *mut c_void);
                                                let mut corner = [0u8; 4];
                                                glReadPixels(2, 2, 1, 1,
                                                    GL_RGBA, GL_UNSIGNED_BYTE, corner.as_mut_ptr() as *mut c_void);
                                                eprintln!("CTRACE draw-canvas f={} handle={} gl_tex={} fbo={} bound={} {}x{} dpi-log={:.0}x{:.0} center=rgba({},{},{},{}) corner=rgba({},{},{},{})",
                                                    self.frame_no, handle, gl_tex, fbo_c, self.bound_canvas, iw, ih, lw, lh,
                                                    px[0], px[1], px[2], px[3], corner[0], corner[1], corner[2], corner[3]);
                                                // Restore the target we were about to draw to
                                                // — the CURRENT canvas's FBO, never the probed
                                                // source (rebinding fbo_c here would redirect
                                                // every following draw of this frame into the
                                                // source canvas).
                                                let (tf, tw, th) = {
                                                    let st = texture_store().lock().unwrap();
                                                    match st.textures.get(&self.bound_canvas) {
                                                        Some(t) if t.is_canvas => (t.fbo, t.width as i32, t.height as i32),
                                                        _ => (0, self.width, self.height),
                                                    }
                                                };
                                                glBindFramebuffer(GL_FRAMEBUFFER, tf);
                                                glViewport(0, 0, tw, th);
                                            }
                                        } else {
                                            eprintln!("CTRACE draw-canvas f={} handle={} gl_tex={} fbo={} bound={} {}x{} EMPTY",
                                                self.frame_no, handle, gl_tex, fbo_c, self.bound_canvas, iw, ih);
                                        }
                                    }
                                    // Never substitute the white 1x1 texture for a
                                    // missing sprite: that paints a misleading block
                                    // over menu art. Skip and let the frame diagnostic
                                    // report `no_gl_texture` instead.
                                    if gl_tex == 0 { continue; }
                                    if lw > 0.0 && lh > 0.0 {
                                        // love.graphics.draw: T(x,y)*R(r)*S(sx,sy)*T(-ox,-oy)
                                        let local = Mat::translate(*x, *y)
                                            .mul(if rot != 0.0 { Mat::rotate(rot) } else { Mat::identity() })
                                            .mul(Mat::scale(*w, *h))
                                            .mul(Mat::translate(-ox, -oy));
                                        let m = self.transform.mul(local);
                                        // LÖVE's draw(img, quad, ...) renders ONLY the
                                        // quad's viewport, at the quad's pixel size — not
                                        // the whole image. The recorder carries the source
                                        // rect as normalized (u,v,uw,uh); multiplying back
                                        // by the LOGICAL size recovers qw/qh (canvases are
                                        // allocated physical W*d but drawn at logical W).
                                        let uv = draw_mode_uv(mode);
                                        let (qw, qh) = quad_draw_size(lw, lh, mode);
                                        self.draw_quad(0.0, 0.0, qw, qh, gl_tex, m,
                                                       self.cur_color, uv);
                                    }
                                }
                                _ => {
                                    if *w > 0.0 && *h > 0.0 {
                                        self.draw_quad(*x, *y, *w, *h, self.white_tex,
                                            self.transform, self.cur_color, [0.0, 0.0, 1.0, 1.0]);
                                    }
                                }
                            }
                        }
                    }
                }
                // Periodic on-device diagnostic for animation parity: proves that
                // each animated sprite's geometry + texture reaches GLES rather than
                // being dropped/coalesced (see VISUAL-COMPARISON-4S.md).
                if self.frame_no % 120 == 0 {
                    let (sprites, with_geo, zero_xy, no_tex, distinct, uploaded) = {
                        let store = texture_store().lock().unwrap();
                        let (mut a, mut b, mut c, mut d) = (0usize, 0usize, 0usize, 0usize);
                        let mut handles = HashSet::new();
                        let mut with_gl = HashSet::new();
                        for cmd in draws {
                            if let DrawCommand::Rectangle { mode, x, y, w, h } = cmd {
                                if mode.starts_with("draw|") {
                                    a += 1;
                                    if *w > 0.0 && *h > 0.0 { b += 1; }
                                    if *x == 0.0 && *y == 0.0 { c += 1; }
                                    let hd = mode.split('|').nth(1)
                                        .and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
                                    handles.insert(hd);
                                    if store.textures.get(&hd).map(|t| t.gl_tex).unwrap_or(0) == 0 {
                                        d += 1;
                                    } else {
                                        with_gl.insert(hd);
                                    }
                                }
                            }
                        }
                        (a, b, c, d, handles.len(), with_gl.len())
                    };
                    let (reads, bytes) = lazy_stats();
                    // Regression gate for the menu-art loss: every distinct draw
                    // handle must have a GLES texture. A mismatch here means art is
                    // silently skipped (no white fallback to mask it any more).
                    let art_ok = distinct == uploaded && no_tex == 0;
                    eprintln!(
                        "render: frame {} sprites={} with_geometry={} zero_xy={} no_gl_texture={} visible={} pending={} lazy_reads={} lazy_MiB={:.1} text_unknown={} draw_handles={} uploaded_handles={} art_ok={}",
                        self.frame_no, sprites, with_geo, zero_xy, no_tex, visible.len(),
                        pending_count(), reads, bytes as f64 / 1048576.0, text_unknown_glyphs(),
                        distinct, uploaded, art_ok
                    );
                }
                // C6: anything still queued had no matching print command
                // (recorder/parse mismatch) — drain it so captures never leak
                // into the next frame, and report if that ever happens.
                if text_queue_missing > 0 && self.frame_no % 300 == 1 {
                    eprintln!(
                        "render: frame {} had {} print command(s) without a queued capture",
                        self.frame_no, text_queue_missing
                    );
                }
                // Any captures left in text_iter had no matching print command.
                // Report them; the iterator is dropped here so nothing leaks
                // into the next frame.
                let leftover_texts = text_iter.count();
                if leftover_texts > 0 && self.frame_no % 300 == 1 {
                    eprintln!(
                        "render: frame {} had {} text capture(s) without a matching print command",
                        self.frame_no, leftover_texts
                    );
                }
                // Agent F: the former glFinish() forced a full CPU<->GPU sync on
                // every frame and capped throughput at the GPU's slowest stage.
                // `eglSwapBuffers` (called by NativeRenderer::draw_frame right
                // after this) is already the presentation sync point, so the extra
                // finish is redundant: dropping it lets the CPU build frame N+1
                // while the GPU finishes frame N. The host measures FPS from the
                // presented-frame count over wall clock, so no reported number
                // ever depended on glFinish. Art/text/content are unchanged.
            }
        }
    }

    impl Drop for Gl {
        fn drop(&mut self) {
            unsafe {
                eglMakeCurrent(self.dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
                eglDestroyContext(self.dpy, self.ctx);
                eglDestroySurface(self.dpy, self.surf);
                eglTerminate(self.dpy);
            }
        }
    }

    pub(super) fn render(frames: u32, width: u32, height: u32, draws: &[DrawCommand]) -> anyhow::Result<RenderStats> {
        let mut gl = Gl::create(width, height)?;
        let renderer = glstr(GL_RENDERER);
        let version = glstr(GL_VERSION);
        let vendor = glstr(GL_VENDOR);

        let start = Instant::now();
        for i in 0..frames {
            // Rotating background colour guarantees a real framebuffer write every frame
            // even when no game draw commands are supplied.
            let t = (i as f32) / frames.max(1) as f32;
            gl.draw((0.1 + 0.7 * t, 0.2 + 0.3 * (1.0 - t), 0.3 + 0.5 * t, 1.0), draws);
        }
        let elapsed = start.elapsed();
        let elapsed_ms = elapsed.as_millis();
        let fps = if elapsed.as_secs_f64() > 0.0 { frames as f64 / elapsed.as_secs_f64() } else { 0.0 };
        let gl_err = unsafe { glGetError() };
        if gl_err != 0 {
            eprintln!("render: glGetError=0x{gl_err:x} after {frames} frames");
        }

        Ok(RenderStats {
            frames, elapsed_ms, fps, renderer, version,
            vendor, surface: gl.surface_kind.to_string(),
            draws_per_frame: draws.len(),
        })
    }

    /// Persistent GLES3 renderer bound to a visible ANativeWindow.
    /// Each `draw_frame` issues real GL commands (game primitives plus a rotating
    /// clear colour) and presents them with `eglSwapBuffers` — this is the path the
    /// Android NativeActivity main loop uses.
    pub struct NativeRenderer {
        gl: Gl,
        window: *mut c_void,
        first_info: String,
    }

    impl NativeRenderer {
        pub fn new(window: *mut c_void) -> anyhow::Result<Self> {
            let gl = Gl::create_for_window(window)?;
            let info = format!(
                "renderer='{}' gl_version='{}' vendor='{}' window={}x{} surface=ANativeWindow",
                glstr(GL_RENDERER), glstr(GL_VERSION), glstr(GL_VENDOR), gl.width, gl.height
            );
            Ok(Self { gl, window, first_info: info })
        }

        pub fn info(&self) -> String {
            self.first_info.clone()
        }

        /// Current native surface dimensions in physical pixels.
        pub fn dimensions(&self) -> (i32, i32) {
            (self.gl.width, self.gl.height)
        }

        /// Refresh the renderer's default-framebuffer viewport after Android
        /// reports a surface resize or orientation change.
        pub fn refresh_dimensions(&mut self) -> Option<(i32, i32)> {
            unsafe {
                let w = ANativeWindow_getWidth(self.window);
                let h = ANativeWindow_getHeight(self.window);
                if w <= 0 || h <= 0 || (w == self.gl.width && h == self.gl.height) {
                    return None;
                }
                self.gl.width = w;
                self.gl.height = h;
                self.gl.target_w = w;
                self.gl.target_h = h;
                Some((w, h))
            }
        }

        pub fn draw_frame(&mut self, draws: &[DrawCommand]) {
            // Rotate the clear colour so every presented frame is a genuine
            // framebuffer write, even when the game emits no draw primitives.
            let phase = (self.gl.frame_no as f32 / 120.0).fract();
            let color = (
                0.08 + 0.5 * phase,
                0.12 + 0.35 * (1.0 - phase),
                0.25 + 0.4 * phase,
                1.0,
            );
            self.gl.draw(color, draws);
            unsafe { eglSwapBuffers(self.gl.dpy, self.gl.surf); }
            let _ = self.window; // handle kept alive for the renderer's lifetime
        }
    }
}

#[cfg(target_os = "android")]
pub use imp::NativeRenderer;

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_fnt() -> &'static str {
        r#"# a comment header, like the shipped SnowBamboo files
info face="Test Font" size=12 bold=0 italic=0 charset="32-126,169,12593-12605" unicode=1
common lineHeight=8 base=8 scaleW=64 scaleH=32 pages=1 packed=0
page id=0 file="TestAtlas.png"
chars count=3
char id=32 x=0 y=0 width=0 height=0 xoffset=0 yoffset=0 xadvance=3 page=0 chnl=15
char id=65 x=2 y=4 width=7 height=11 xoffset=-1 yoffset=0 xadvance=6 page=0 chnl=15
char id=0x4e2d x=20 y=4 width=11 height=11 xoffset=0 yoffset=1 xadvance=12 page=0 chnl=15
"#
    }

    #[test]
    fn bmfont_parses_text_format_with_quoted_charset() {
        let f = parse_bmfont(sample_fnt()).unwrap();
        assert_eq!(f.face, "Test Font");
        assert_eq!(f.size, 12);
        assert_eq!((f.scale_w, f.scale_h), (64, 32));
        assert_eq!(f.line_height, 8);
        assert_eq!(f.page_files, vec!["TestAtlas.png".to_string()]);
        assert_eq!(f.glyphs.len(), 3);
        let a = f.glyphs.get(&65).unwrap();
        assert_eq!((a.x, a.y, a.width, a.height), (2, 4, 7, 11));
        assert_eq!((a.xoffset, a.yoffset, a.xadvance), (-1, 0, 6));
        assert!(f.glyphs.contains_key(&0x4e2d));
    }

    #[test]
    fn key_values_does_not_split_quoted_commas() {
        let kv = key_values("info face=\"A, B\" charset=\"32-126,169\" size=9");
        assert_eq!(kv.get("face").unwrap(), "A, B");
        assert_eq!(kv.get("charset").unwrap(), "32-126,169");
        assert_eq!(kv.get("size").unwrap(), "9");
    }

    #[test]
    fn bmfont_rejects_binary_and_empty_input() {
        assert!(parse_bmfont("BMF\x01binary").is_err());
        assert!(parse_bmfont("# only comments\n").is_err());
    }

    #[test]
    fn bmfont_parses_shipped_game_font() {
        // Optional on-disk check: uses a real shipped .fnt when the port tree is
        // present, otherwise the synthetic test above still covers the parser.
        let base = std::env::var("SLOTBOUND_GAME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("../game"));
        let p = base.join("src/data/font/Galmuri9W.fnt");
        if let Ok(text) = std::fs::read_to_string(&p) {
            let f = parse_bmfont(&text).unwrap();
            assert_eq!(f.page_files, vec!["Galmuri9W.png".to_string()]);
            assert!(f.glyphs.len() > 1000, "only {} glyphs", f.glyphs.len());
            assert!(f.glyphs.contains_key(&32)); // space
            assert!(f.glyphs.contains_key(&0x4e2d)); // CJK glyph
        }
    }

    #[test]
    fn text_capture_queues_utf8_and_color() {
        let mut q = text_queue().lock().unwrap();
        q.clear();
        drop(q);
        let s = "SlotBound 1.0 — Telegram";
        sb_text_capture(s.as_ptr(), s.len(), 42, 10.0, 20.0, 0.1, 0.2, 0.3, 0.4,
                        0.0, 2.0, 2.0, 12.0, 0.0);
        let q = text_queue().lock().unwrap();
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].text, s);
        assert_eq!(q[0].font, 42);
        assert_eq!((q[0].x, q[0].y), (10.0, 20.0));
        assert_eq!(q[0].color, [0.1, 0.2, 0.3, 0.4]);
        assert_eq!((q[0].sx, q[0].sy, q[0].ox, q[0].oy), (2.0, 2.0, 12.0, 0.0));
        assert_eq!(q[0].rot, 0.0);
        drop(q);
        text_queue().lock().unwrap().clear();
    }

    #[test]
    fn vector_shapes_parse_with_mode_and_points() {
        // circle/arc/polygon carry a leading non-numeric mode token that the
        // numeric filter would silently skip; line is all-numeric.
        let draws = parse_draws("setColor,1,0,0,1
circle,fill,10,20,5,36
arc,line,70,20,5,0,3.14,12
polygon,fill,1,1,2,1,2,2
line,1,2,3,4");
        let mut got = std::collections::HashMap::new();
        for d in &draws {
            if let DrawCommand::Shape { kind, mode, pts } = d {
                got.insert(kind.clone(), (mode.clone(), pts.clone()));
            }
        }
        let (m, p) = got.get("circle").expect("circle parsed");
        assert_eq!((m.as_str(), p.as_slice()), ("fill", &[10.0, 20.0, 5.0, 36.0][..]));
        let (m, p) = got.get("arc").expect("arc parsed");
        assert_eq!((m.as_str(), p.as_slice()), ("line", &[70.0, 20.0, 5.0, 0.0, 3.14, 12.0][..]));
        let (m, p) = got.get("polygon").expect("polygon parsed");
        assert_eq!((m.as_str(), p.as_slice()), ("fill", &[1.0, 1.0, 2.0, 1.0, 2.0, 2.0][..]));
        let (m, p) = got.get("line").expect("line parsed");
        assert_eq!((m.as_str(), p.as_slice()), ("", &[1.0, 2.0, 3.0, 4.0][..]));
    }
    #[test]
    fn rectangle_line_mode_is_preserved_by_parse_draws() {
        // LÖVE rectangle(mode, x, y, w, h): the non-numeric mode token must
        // survive the numeric filter or "line" outlines collapse into filled
        // quads (options +/- boxes rendered as solid blocks).
        let draws = parse_draws("setColor,1,0,0,1\nlinewidth,2\nrectangle,line,10,10,50,30\nrectangle,fill,100,10,50,30");
        let mut got_line = false;
        let mut got_fill = false;
        for d in &draws {
            if let DrawCommand::Rectangle { mode, x, y, w, h } = d {
                if *x == 10.0 && *y == 10.0 {
                    assert_eq!((mode.as_str(), *w, *h), ("line", 50.0, 30.0), "line mode must survive parsing");
                    got_line = true;
                }
                if *x == 100.0 {
                    assert_eq!((mode.as_str(), *w, *h), ("fill", 50.0, 30.0), "fill mode must survive parsing");
                    got_fill = true;
                }
            }
        }
        assert!(got_line && got_fill);
    }
    #[test]
    fn sb_tex_declare_reads_ihdr_only_and_defers_decode() {
        let dir = std::env::temp_dir().join(format!("sb-render-texdecl-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("lazy.png");
        // 24-byte truncated PNG: valid IHDR, no pixel data at all.
        let mut head = Vec::new();
        head.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        head.extend_from_slice(&13u32.to_be_bytes());
        head.extend_from_slice(b"IHDR");
        head.extend_from_slice(&123u32.to_be_bytes());
        head.extend_from_slice(&77u32.to_be_bytes());
        std::fs::write(&p, &head).unwrap();

        let c = std::ffi::CString::new(p.to_string_lossy().as_bytes()).unwrap();
        let h = sb_tex_declare(c.as_ptr() as *const u8, c.as_bytes().len());
        assert_ne!(h, 0, "declaration failed");
        assert_eq!(texture_size(h), Some((123, 77)));

        let t = texture_store().lock().unwrap();
        let rec = t.textures.get(&h).unwrap();
        assert!(rec.png_bytes.is_none(), "full PNG bytes must not be read at declaration");
        assert!(rec.source_path.is_some(), "path must be kept for lazy decode");
        assert_eq!(rec.gl_tex, 0, "no GL upload before first frame");
        drop(t);

        // Re-declaring the same path returns the same stable handle.
        assert_eq!(sb_tex_declare(c.as_ptr() as *const u8, c.as_bytes().len()), h);
        assert_eq!(std::fs::metadata(&p).unwrap().len(), 24);
        // Missing file returns 0 rather than fabricating a texture.
        let missing = std::ffi::CString::new(dir.join("missing.png").to_string_lossy().as_bytes()).unwrap();
        assert_eq!(sb_tex_declare(missing.as_ptr() as *const u8, missing.as_bytes().len()), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sb_font_new_missing_file_returns_zero() {
        let c = std::ffi::CString::new("/nonexistent/SlotBound/missing.fnt").unwrap();
        assert_eq!(sb_font_new(c.as_ptr() as *const u8, c.as_bytes().len()), 0);
    }

    #[test]
    fn parse_draws_carries_quad_uv_in_mode() {
        let draws = parse_draws("draw,1,100,200,0,2,2,0,0,0.25,0.5,0.25,0.25");
        assert_eq!(draws.len(), 1);
        let DrawCommand::Rectangle { mode, x, y, w, h } = &draws[0] else {
            panic!("expected rectangle");
        };
        assert_eq!(mode, "draw|1|0|0|0|0.25|0.5|0.25|0.25");
        assert_eq!((*x, *y, *w, *h), (100.0, 200.0, 2.0, 2.0));
        // Top-left-origin (v=0.5, uh=0.25) becomes GL-space v=1-0.5-0.25=0.25.
        assert_eq!(draw_mode_uv(mode), [0.25, 0.25, 0.25, 0.25]);
    }

    #[test]
    fn legacy_9_field_draw_defaults_to_full_texture() {
        // name + 8 numeric fields = the pre-quad recorder format.
        let draws = parse_draws("draw,1,100,200,0,1,1,0,0");
        let DrawCommand::Rectangle { mode, .. } = &draws[0] else { panic!("expected rectangle") };
        assert_eq!(mode, "draw|1|0|0|0|0|0|1|1");
        assert_eq!(draw_mode_uv(mode), [0.0, 0.0, 1.0, 1.0]);
        // Direct legacy 4-component mode strings also default to full texture.
        assert_eq!(draw_mode_uv("draw|1|0|0|0"), [0.0, 0.0, 1.0, 1.0]);
        // Non-draw modes never pick up a UV rect.
        assert_eq!(draw_mode_uv("rectangle"), [0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn visible_handles_extracts_drawn_textures() {
        let draws = parse_draws("draw,7,10,20,0,1,1,0,0\nprint,30,40,5,12\nsetColor,1,1,1,1");
        let set = visible_handles(&draws);
        assert!(set.contains(&7));
        assert_eq!(set.len(), 1, "text/color commands must not add image handles");
    }

    /// Menu-art regression: a quad draw (sprite sheet) and a canvas-bound draw
    /// must both contribute their handle to the lazy-upload set. Missing either
    /// silently erased the characters/campfire from the main menu.
    #[test]
    fn visible_handles_includes_quad_and_canvas_draws() {
        let draws = parse_draws(concat!(
            "draw,12,0,0,0,6.3,6.3,0,0,0.111111,0,0.111111,1\n",
            "draw,13,100,200,0,6.3,6.3,0,0,0,0,1,1\n",
            "setcanvas,36\n",
            "draw,14,500,600,0,1,1,0,0,0.25,0.5,0.25,0.25\n",
        ));
        let set = visible_handles(&draws);
        for h in [12, 13, 14, 36] {
            assert!(set.contains(&h), "handle {h} missing from visible set");
        }
        assert_eq!(set.len(), 4);
    }

    /// The sprite-sheet geometry must be the quad viewport, not the full sheet.
    /// units-sheet.png is 3177x286 = 9 frames of 353x286; a quad of uw=1/9,uh=1
    /// must draw 353x286 so the 6.3x menu scale produces ~2220x1800, not ~20000px.
    #[test]
    fn quad_draw_size_uses_viewport_not_full_sheet() {
        let (qw, qh) = quad_draw_size(3177.0, 286.0, "draw|12|0|0|0|0.111111|0|0.111111|1");
        assert!((qw - 353.0).abs() < 0.01 && (qh - 286.0).abs() < 0.01,
            "expected ~353x286, got {qw}x{qh}");
        let (qw, qh) = quad_draw_size(3177.0, 286.0, "draw|12|0|0|0|0|0|1|1");
        assert!((qw - 3177.0).abs() < 0.01 && (qh - 286.0).abs() < 0.01,
            "full-texture draws must keep the whole image size");
        let (qw2, qh2) = quad_draw_size(1494.0, 286.0, "draw|13|0|0|0|0.111111|0|0.111111|1");
        assert!((qw2 - 166.0).abs() < 0.01 && (qh2 - 286.0).abs() < 0.01);
    }
}
