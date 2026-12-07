//! SlotBound Rust engine — hybrid host entry point.

mod assets;
mod audio;
mod headless;
mod lua_vm;
mod love_api;
#[path = "rng.rs"]
mod rng;
mod render;
#[path = "mods.rs"]
mod mods;

use std::path::PathBuf;

fn conf_lua(root: &PathBuf) -> String {
    root.join("conf.lua").to_string_lossy().replace('\\', "/")
}
fn main_lua(root: &PathBuf) -> String {
    root.join("main.lua").to_string_lossy().replace('\\', "/")
}

/// Wrap a minimal set of LÖVE draw primitives so each call from the game's
/// `love.draw()` is appended to a global command buffer. Injected from the host here
/// because `src/love_api.rs` is owned by another agent in this milestone; no change to
/// that file is required. `render.rs` parses the drained string into real draw commands.
fn install_draw_recorder(lua: &mut lua_vm::Lua) -> anyhow::Result<()> {
    lua.eval(
        r#"
__SB_DRAW_CMDS = {}
-- CSV strings recorded at call time (same format as love_api.rs / lib.rs).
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
love.graphics.setColor = function(...)
  if __sb_set_color then __sb_set_color(...) end
  local a, b, c, d = ...
  if type(a) == 'table' then a, b, c, d = a[1], a[2], a[3], a[4] end
  rec('setColor', a, b, c, d)
end
love.graphics.clear = function(...) rec('clear', ...) end
love.graphics.rectangle = function(...) rec('rectangle', ...) end
-- LÖVE line width (default 1): drives rectangle("line") outline stroke width.
__SB_LINE_WIDTH = 1
love.graphics.setLineWidth = function(w)
  __SB_LINE_WIDTH = tonumber(w) or 1
  rec('linewidth', __SB_LINE_WIDTH)
end
love.graphics.getLineWidth = function() return __SB_LINE_WIDTH end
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

#[derive(Debug)]
enum Command {
    /// Fingerprint the game tree in parallel and report boot-stage timings.
    Assets { root: PathBuf },
    /// Generate the deterministic headless input trace for a session.
    Trace { frames: u32 },
    /// Smoke-test the embedded LuaJIT VM.
    Lua,
    /// Boot the original game under the native headless API.
    Boot { root: PathBuf },
    /// Record or replay a deterministic frame session from the real game.
    Headless {
        root: PathBuf,
        frames: u32,
        out: PathBuf,
        replay: bool,
    },
    /// Open a native GLES3 surface, clear it each frame, and report measured FPS (Android).
    Render {
        frames: u32,
        root: Option<PathBuf>,
        width: u32,
        height: u32,
    },
    /// Boot the real game then run a Lua diagnostic script (Agent D): replay
    /// menu taps, drain frames and dump the draw/text command stream to files.
    DiagScript { root: PathBuf, script: PathBuf },

}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let command = match args.get(1).map(String::as_str) {
        Some("assets") => Command::Assets {
            root: args
                .get(2)
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(".")),
        },
        Some("trace") => Command::Trace {
            frames: args.get(2).and_then(|s| s.parse().ok()).unwrap_or(600),
        },
        Some("lua") => Command::Lua,
        Some("boot") => Command::Boot {
            root: args
                .get(2)
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(".")),
        },
        Some("headless") => Command::Headless {
            root: args.get(2).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(".")),
            frames: args.get(3).and_then(|s| s.parse().ok()).unwrap_or(600),
            out: args.get(4).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("trace.jsonl")),
            replay: args.iter().any(|a| a == "--replay"),
        },
        Some("render") => Command::Render {
            frames: args.get(2).and_then(|s| s.parse().ok()).unwrap_or(600),
            root: args.get(3).map(PathBuf::from),
            width: args.get(4).and_then(|s| s.parse().ok()).unwrap_or(2880),
            height: args.get(5).and_then(|s| s.parse().ok()).unwrap_or(1800),
        },
        Some("diag") => Command::DiagScript {
            root: args.get(2).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(".")),
            script: args.get(3).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("diag.lua")),
        },
        _ => {
            eprintln!("usage: slotbound-engine <assets <root>|trace [frames]|lua|boot <root>|headless <root> [frames] [out] [--replay]|render [frames] [root] [width] [height]>");
            std::process::exit(2);
        }
    };

    match command {
        Command::Assets { root } => {
            let manifest = assets::build_manifest(&root)?;
            println!(
                "assets={} bytes={} workers={} scan_and_digest={}ms",
                manifest.total_files,
                manifest.total_bytes,
                manifest.workers,
                manifest.decode_millis
            );
            let out = root.join("engine-asset-manifest.json");
            std::fs::write(&out, serde_json::to_string_pretty(&manifest)?)?;
            println!("wrote {}", out.display());
        }
        Command::Headless { root, frames, out, replay } => {
            let mut lua = lua_vm::Lua::new()?;
            love_api::install(&mut lua, &root)?;
            lua.eval(&format!("assert(loadfile('{}'))()", conf_lua(&root)))?;
            lua.eval("if love.conf then love.conf({window={},modules={}}) end")?;
            lua.eval(&format!("assert(loadfile('{}'))()", main_lua(&root)))?;
            lua.eval("if love.load then love.load() end")?;

            let expected: Vec<headless::Frame> = if replay {
                serde_json::from_str(
                    &std::fs::read_to_string(&out)?
                        .lines()
                        .collect::<Vec<_>>()
                        .join(","),
                )
                .map_err(|e| anyhow::anyhow!("trace must be a JSON array: {e}"))?
            } else {
                Vec::new()
            };

            let mut recorded = Vec::new();
            for index in 1..=frames {
                let events = headless::trace_inputs(frames)[index as usize - 1].clone();
                lua.eval("if love.update then love.update(1/60) end")?;
                lua.eval("if love.draw then love.draw() end")?;
                let state = lua.eval(headless::HASH_CHUNK)?;
                let hash = headless::state_hash_from_state(&state);
                recorded.push(headless::Frame { index, events, hash });
            }

            if replay {
                if expected.len() != recorded.len() {
                    println!(
                        "{}LENGTH MISMATCH: trace has {} frames, replay produced {}",
                        "", expected.len(), recorded.len()
                    );
                    std::process::exit(1);
                }
                let mut matched = 0;
                for (got, want) in recorded.iter().zip(expected.iter()) {
                    if got.hash == want.hash {
                        matched += 1;
                    } else {
                        println!("frame {}: recorded {}, got {}", got.index, want.hash, got.hash);
                    }
                }
                println!("{matched}/{} frames match: {}", recorded.len(),
                    if matched == recorded.len() && !expected.is_empty() { "HASH EQUALITY OK" } else { "MISMATCH" });
                if matched != recorded.len() || expected.is_empty() { std::process::exit(1); }
            } else {
                let text = format!("[{}]", recorded.iter()
                    .map(|f| serde_json::to_string(f).unwrap())
                    .collect::<Vec<_>>().join(","));
                std::fs::write(&out, text)?;
                println!("Recorded {} frames to {}", recorded.len(), out.display());
            }
        }
        Command::Boot { root } => {
            let t = std::time::Instant::now();
            let mut lua = lua_vm::Lua::new()?;
            let t_vm = t.elapsed().as_millis();
            love_api::install(&mut lua, &root)?;
            let t_api = t.elapsed().as_millis();
            if std::env::var_os("SLOTBOUND_PROFILE_BOOT").is_some() {
                lua.eval(
                    "_REQUIRE_TIMES = {}\n\
                     local base_require = require\n\
                     require = function(name)\n\
                       local a = os.clock()\n\
                       local r = base_require(name)\n\
                       _REQUIRE_TIMES[name] = (_REQUIRE_TIMES[name] or 0) + (os.clock() - a)\n\
                       return r\n\
                     end",
                )?;
            }
            lua.eval(&format!("assert(loadfile('{}'))()", conf_lua(&root)))?;
            let t_conf = t.elapsed().as_millis();
            lua.eval("if love.conf then love.conf({window={},modules={}}) end")?;
            lua.eval(&format!("assert(loadfile('{}'))()", main_lua(&root)))?;
            let t_main = t.elapsed().as_millis();
            lua.eval("if love.load then love.load() end")?;
            if std::env::var_os("SLOTBOUND_PROFILE_BOOT").is_some() {
                let report = lua.eval(
                    "local a = {}\n\
                     for k,v in pairs(_REQUIRE_TIMES or {}) do a[#a+1] = { t = v, k = k } end\n\
                     table.sort(a, function(x,y) return x.t > y.t end)\n\
                     local out = {}\n\
                     for i=1,math.min(12,#a) do out[i] = string.format('%.1fms %s', a[i].t*1000, a[i].k) end\n\
                     return table.concat(out, '|')",
                )?;
                for line in report.split('|').take(12) {
                    println!("PROFILE {line}");
                }
            }
            println!(
                "boot OK: {} | vm={}ms api={}ms conf={}ms main={}ms total={}ms",
                root.display(), t_vm, t_api, t_conf, t_main, t.elapsed().as_millis()
            );
        }
        Command::Lua => {
            let mut lua = lua_vm::Lua::new()?;
            println!("{}", lua.eval("return _VERSION .. ' | JIT=' .. tostring(jit and jit.version or 'no')")?);
        }
        Command::Trace { frames } => {
            let trace = headless::trace_inputs(frames);
            println!("frames={} events_per_frame=3", trace.len());
            println!("{}", serde_json::to_string(&trace)?);
        }
        Command::Render { frames, root, width, height } => {
            let mut recorded: Vec<render::DrawCommand> = Vec::new();
            if let Some(root) = root.as_ref() {
                let mut lua = lua_vm::Lua::new()?;
                love_api::install(&mut lua, root)?;
                install_draw_recorder(&mut lua)?;
                lua.eval(&format!("assert(loadfile('{}'))()", conf_lua(root)))?;
                lua.eval("if love.conf then love.conf({window={},modules={}}) end")?;
                lua.eval(&format!("assert(loadfile('{}'))()", main_lua(root)))?;
                lua.eval("if love.load then love.load() end")?;
                // Exercise one representative frame of the real game so the recorded
                // primitives come from the original Lua bytecode, not a synthetic test.
                lua.eval("if love.update then love.update(1/60) end")?;
                lua.eval("if love.draw then love.draw() end")?;
                let text = lua.eval("return __sb_drain_draws()")?;
                recorded = render::parse_draws(&text);
                // Agent D: SLOTBOUND_DUMP_DRAWS=<path> writes the raw
                // handle/path/UV/text samples so the command stream can be
                // audited on the Windows host without a device rebuild.
                if let Ok(p) = std::env::var("SLOTBOUND_DUMP_DRAWS") {
                    let p = p.replace('\\', "/");
                    match lua.eval(&format!("return __sb_draw_diag_dump('{p}')")) {
                        Ok(r) => println!("diag dump {p}: {r}"),
                        Err(e) => println!("diag dump FAILED: {e:#}"),
                    }
                }
                if recorded.len() > 256 {
                    recorded.truncate(256);
                    println!("draw_routing: capped recorded primitives to 256 for the bounded loop");
                }
                println!(
                    "draw_routing: recorded {} LÖVE primitives from one love.draw()",
                    recorded.len()
                );
                for cmd in recorded.iter().take(5) {
                    println!("  draw: {cmd:?}");
                }
            } else {
                println!("draw_routing: no game root supplied; clearing with a rotating colour only");
            }

            let stats = render::run(frames, width, height, &recorded)?;
            println!(
                "render: surface={} renderer='{}' | gl_version='{}' | vendor='{}'",
                stats.surface, stats.renderer, stats.version, stats.vendor
            );
            println!(
                "render: frames={} elapsed={}ms fps={:.2} draws_per_frame={}",
                stats.frames, stats.elapsed_ms, stats.fps, stats.draws_per_frame
            );
        }
        Command::DiagScript { root, script } => {
            let mut lua = lua_vm::Lua::new()?;
            love_api::install(&mut lua, &root)?;
            // The draw/text recorder (rec + __sb_drain_draws) is part of the
            // diagnosable surface: probe scripts assert on the captured
            // command stream exactly like the renderer consumes it.
            install_draw_recorder(&mut lua)?;
            lua.eval(&format!("assert(loadfile('{}'))()", conf_lua(&root)))?;
            lua.eval("if love.conf then love.conf({window={},modules={}}) end")?;
            lua.eval(&format!("assert(loadfile('{}'))()", main_lua(&root)))?;
            lua.eval("if love.load then love.load() end")?;
            let src = std::fs::read_to_string(&script)?;
            let result = lua.eval(&src)?;
            println!("diag result: {result}");
        }
    }
    Ok(())
}
