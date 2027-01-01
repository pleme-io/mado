{
  description = "Mado (窓) — GPU-rendered terminal emulator";

  inputs = {
    # Substrate bundles every dep the rust build kit needs (nixpkgs,
    # crate2nix, fenix, devenv, flake-utils, gen). Consumers stop
    # redeclaring those.
    substrate.url = "github:pleme-io/substrate";

    # ishou is mado-specific variance — the fleet typography source.
    # Mado's HM module reads ishou's committed `rendered/fleet-fonts.nix`
    # to resolve canonical font_family / font_italic defaults and
    # install the underlying nixpkgs font packages. Aligned to
    # substrate's nixpkgs pin to avoid the two-nixpkgs diamond.
    ishou = {
      url = "github:pleme-io/ishou";
      inputs.nixpkgs.follows = "substrate/nixpkgs";
    };
  };

  # `src = ./.` is required (not `self`) because substrate reads
  # Cargo.build-spec.json at eval time and `self` triggers an
  # outputs-attrset cycle.
  outputs = { substrate, ishou, ... }:
  let
    # The canonical substrate Rust-tool surface (binary + HM/NixOS/Darwin
    # module trio + the six operator verbs). Unchanged.
    base = substrate.rust.tool {
    src = ./.;
    repo = "pleme-io/mado";

    # rmcp 0.15 (and its macros crate) read `env!("CARGO_CRATE_NAME")`
    # at compile time. crate2nix's default build step doesn't set
    # that env var, so the crate fails with "environment variable
    # not defined at compile time". Same pattern any fleet crate
    # can use for the same issue.
    crateOverrides = {
      rmcp = attrs: { CARGO_CRATE_NAME = "rmcp"; };
      rmcp-macros = attrs: { CARGO_CRATE_NAME = "rmcp_macros"; };
      kaname = attrs: { CARGO_CRATE_NAME = "kaname"; };
    };

    module = {
      description = "Mado (窓) — GPU-rendered terminal emulator";
      hmNamespace = "blackmatter.components";
      withShikumiConfig = true;

      # Color-emoji on every host. mado renders the shell prompt's
      # emoji (seki's 🦀 Rust segment, session-name presets, etc.)
      # through garasu's cosmic-text stack. On macOS the system Apple
      # Color Emoji is found by garasu's font scan; on a Linux/Nix host
      # there is no system emoji font, so the prompt's emoji would
      # resolve to .notdef (a red tofu box — the 2026-06-23 report).
      # Declaring the font as a runtime dep installs it onto the user's
      # font path (`~/.nix-profile/share/fonts`), which garasu scans —
      # so color emoji render fleet-wide. (garasu also self-heals via
      # build-time embed + runtime discovery; this is the clean,
      # zero-bloat deployment lever.)
      extraPackages = [ "noto-fonts-color-emoji" ];

      # Desktop GUI-app install (substrate mkModuleTrio appBundle).
      # A consumer who sets `blackmatter.components.mado.installApp = true`
      # gets a real Mado.app in ~/Applications (macOS — Spotlight /
      # Launchpad / Dock) or a Mado .desktop entry + icon under
      # ~/.local/share (Linux — application menu). The .app is built by
      # substrate's mkDarwinAppBundle (SVG → .icns); we do NOT duplicate
      # any bundle/icon logic here.
      appBundle = {
        appName  = "Mado";
        bundleId = "io.pleme.mado";
        iconSvg  = ./assets/mado-icon.svg;
        desktopCategories = "System;TerminalEmulator;";
      };

      shikumiTypedGroups = {
        window = {
          width   = { type = "int"; default = 1280; description = "Window width in pixels."; };
          height  = { type = "int"; default = 800;  description = "Window height in pixels."; };
          padding = { type = "int"; default = 8;    description = "Window padding in pixels."; };
        };

        shell = {
          command = {
            type        = "nullOrStr";
            # Fleet directive (mado → frostmourne stack, 2026-05-21):
            # frostmourne is the official mado default shell. Ships
            # skim + atuin + Ctrl-R history picker + 100M scrollback.
            # Operators who want $SHELL fallback set this to null.
            default     = "frostmourne";
            description = "Shell command to run (default: frostmourne; set null for $SHELL fallback).";
          };
        };

        cursor = {
          style = {
            type        = "enum";
            values      = [ "block" "bar" "underline" ];
            default     = "block";
            description = "Cursor style.";
          };
          blink         = { type = "bool"; default = true; description = "Whether the cursor blinks."; };
          blink_rate_ms = { type = "int";  default = 500;  description = "Cursor blink rate in milliseconds."; };
        };

        behavior = {
          # Deliberately tighter than the Rust prescribed default
          # (usize::MAX): the fleet-rendered YAML bounds scrollback
          # RAM; operators override per-host.
          scrollback_lines = { type = "int";  default = 10000; description = "Number of scrollback lines retained."; };
          # copy_on_select mirrors the Rust-side
          # default_copy_on_select() = true — the muscle-memory
          # contract (operator directive 2026-06-11): a highlight
          # goes straight to the clipboard, no extra chord.
          copy_on_select   = { type = "bool"; default = true; description = "Copy selection to clipboard automatically."; };
          # Mirrors the Rust-side default_mouse_hide() = true. Hides the
          # mouse pointer while typing; mado restores it on a mouse MOVE.
          # Operators with a stationary pointer over the window (the
          # "mado makes my mouse vanish" report) set this false.
          mouse_hide_while_typing = { type = "bool"; default = true; description = "Hide the mouse pointer while typing (restored on mouse movement)."; };
        };

        appearance = {
          background = { type = "str";   default = "#2e3440"; description = "Background color (hex)."; };
          foreground = { type = "str";   default = "#eceff4"; description = "Foreground color (hex)."; };
          opacity    = { type = "float"; default = 1.0;       description = "Window opacity (0.0-1.0)."; };
        };

        # Tear-multiplexer integration — pleme.terminal aggregator
        # writes through this group. Lands at
        # `blackmatter.components.mado.tear.*` in Nix and
        # `tear: { … }` in ~/.config/mado/mado.yaml.
        tear = {
          mode = {
            type    = "enum";
            values  = [ "auto" "always" "never" "attach" ];
            default = "auto";
            description = "Tear attachment policy.";
          };
          socket = {
            type = "nullOrStr";
            default = null;
            description = "Daemon socket path. null = default_socket_path().";
          };
          auto_spawn = {
            type = "bool";
            default = true;
            description = "Spawn `tear daemon` on demand when no daemon answers.";
          };
          spawn_wait_ms = {
            type = "int";
            default = 2000;
            description = "Milliseconds to wait for the auto-spawned daemon to bind.";
          };
          session_switching = {
            type = "bool";
            default = true;
            description = "Runtime single-pane re-attach: the Ctrl-S session switcher and the switch_session MCP tool actually switch the displayed pane. Defaults on; set false for the legacy one-shot binding.";
          };
          # runtime + auto_attach were previously authored only via
          # extraSettings (raw attrs). Two modules both defining
          # `extraSettings.tear` shallow-merge-clobbered each other,
          # so the fleet's auto_attach silently rendered ABSENT and
          # the Rust default (Off) won — cd-auto-switch dead in
          # production. Typed-group fields render unconditionally
          # into the YAML, so the defaults below ARE the fleet
          # defaults (same convention as behavior.copy_on_select).
          runtime = {
            type    = "enum";
            values  = [ "embedded" "daemon" "resident" ];
            default = "embedded";
            description = "Tear runtime: embedded = in-process tear_core (no IPC, ghostty-class latency; the default; sessions die with mado); daemon = Unix-socket tear daemon, the window OWNS its session (killed on close); resident = sessions live in the tear daemon and OUTLIVE every window — closing or quitting mado detaches, and Ctrl-S lists and re-attaches every backgrounded session.";
          };
          auto_attach = {
            type    = "enum";
            values  = [ "off" "auto_switch" "suggest" ];
            default = "auto_switch";
            description = "Auto-attach-on-cd (praca automation): when the displayed session cds into a different project — off = never move the pane (Rust default); auto_switch = switch to that project's session, spawning one if needed (fleet default); suggest = surface the decision, never move the pane. Requires session_switching = true.";
          };
          resident_adopt = {
            type = "bool";
            default = true;
            description = "Under runtime = resident, a new window attaches to the newest mado session no other window shows, and creates a session only when none is free.";
          };
          session_naming = {
            type    = "enum";
            values  = [ "fleet" "directory" ];
            default = "fleet";
            description = "Boot session name when session_name is unset: fleet = the curated word hashed from the project path (◉ rime); directory = the project folder's name, or the short hostname at home.";
          };
          session_picker_surface_presets = {
            type = "bool";
            default = true;
            description = "Show saved session presets as ○ latent rows in the Ctrl-S picker. false = the picker lists live sessions only.";
          };
          pane_fate = {
            type    = "enum";
            values  = [ "edge" "poll" ];
            default = "edge";
            description = "When the window reads the displayed pane's fate: edge = when its byte stream ends (tear ends it on exit and on kill) plus a backstop every fate_backstop_secs; poll = on every idle event-loop tick, one get_pane RPC per tick, as before tear PERFORMANCE R10.";
          };
          fate_backstop_secs = {
            type = "int";
            default = 30;
            description = "Under pane_fate = edge, seconds between backstop reads of the displayed pane's fate while its stream stays open. 0 turns the backstop off.";
          };
        };

        # Performance / pacing — null fields defer to garasu::adaptive.
        performance = {
          vsync = { type = "bool"; default = true; description = "Enable vsync for smoother rendering."; };
          target_fps = {
            type = "nullOrInt";
            default = null;
            description = "Explicit fps target. null = adaptive detected refresh.";
          };
          fps_cap = {
            type = "nullOrInt";
            default = null;
            description = "Upper bound on the adaptive recommendation.";
          };
          battery_fps_cap = {
            type = "nullOrInt";
            default = null;
            description = "Upper bound when on battery.";
          };
          histograms = {
            type = "enum";
            values = [ "on" "off" ];
            default = "on";
            description = "Latency and size histograms in frame_perf (input→present, byte→present, parse bytes per tick). off stops recording them; every counter and gauge keeps counting.";
          };
          pacing = {
            type = "enum";
            values = [ "demand" "capped" "continuous" ];
            default = "demand";
            description = "How the window decides when to draw. demand = draw when something changed: the first frame after idle at once, later ones at most once per display refresh, two idle ticks then park, deadlines for blink, fades and backoffs, nothing while the window is occluded or minimized; target_fps (else fps_cap) caps it below the display's rate. capped = tick at target_fps (60 when unset) forever and draw while occluded, as before tear PERFORMANCE R11. continuous = redraw as fast as the loop turns.";
          };
        };

        # Floating & snapping browser surfaces.
        # Lands at blackmatter.components.mado.browser.* in Nix and
        # `browser: { … }` in ~/.config/mado/mado.yaml — the typed mirror of
        # config.rs::BrowserConfig (keep the two in lockstep or a rendered
        # key fails deny_unknown_fields at load).
        browser = {
          enabled = {
            type = "bool";
            default = true;
            description = "Enable floating & snapping browser surfaces. false disables the whole subsystem.";
          };
          default_width = {
            type = "int";
            default = 900;
            description = "Default float width in logical pixels for a new surface.";
          };
          default_height = {
            type = "int";
            default = 640;
            description = "Default float height in logical pixels for a new surface.";
          };
          default_opacity = {
            type = "float";
            default = 0.98;
            description = "Default float opacity (0.0-1.0) — the browser quad's alpha over the grid.";
          };
          snap_enabled = {
            type = "bool";
            default = true;
            description = "Enable edge/corner snapping during a window drag.";
          };
          snap_band = {
            type = "float";
            default = 0.06;
            description = "Snap activation-band thickness as a fraction of the viewport dimension (clamped 0.0-0.5).";
          };
          restore_on_close = {
            type = "bool";
            default = true;
            description = "Restore last float geometry + URL when a surface is re-opened.";
          };
        };
      };

      # Top-level font_family / font_size live outside any typed
      # group in the legacy module — keep them as bespoke options
      # so the YAML round-trips byte-identical. Function-form
      # extraHmOptions receives `lib` from substrate so consumers
      # don't need to declare nixpkgs as a flake input.
      extraHmOptions = lib: {
        fontFamily = lib.mkOption {
          type = lib.types.nullOr lib.types.str;
          default = null;
          description = "Primary monospace family. null = ishou::fleet-fonts.primary.name.";
        };
        fontItalic = lib.mkOption {
          type = lib.types.nullOr lib.types.str;
          default = null;
          description = "Italic-face family. null = ishou::fleet-fonts.italic.name.";
        };
        fontSize = lib.mkOption {
          type = lib.types.nullOr lib.types.float;
          default = null;
          description = "Font size in pixels.";
        };
        world = lib.mkOption {
          type = lib.types.lines;
          default = "";
          description = "Blue source written to `~/.config/mado/mado.b`, the place new customization goes. Empty writes no file. See docs/BLUE-WORLD.md.";
        };
        vigies = lib.mkOption {
          type = lib.types.attrsOf lib.types.lines;
          default = { };
          description = "Blue vigies by name, each written to `~/.config/mado/vigies/<name>.b`.";
        };
        vigy = lib.mkOption {
          default = { };
          description = "The embedded vigy runtime, rendered under `vigy:` in mado.yaml. See docs/BLUE-WORLD.md.";
          type = lib.types.submodule {
            options = {
              enabled = lib.mkOption {
                type = lib.types.nullOr lib.types.bool;
                default = null;
                description = "Start the whole runtime with its heartbeat. null = mado's default.";
              };
              blue = lib.mkOption {
                type = lib.types.nullOr lib.types.bool;
                default = null;
                description = "Run the blue vigies on disk. null = mado's default.";
              };
              tick_ms = lib.mkOption {
                type = lib.types.nullOr lib.types.ints.positive;
                default = null;
                description = "Tick of a blue vigy that names none. null = mado's default.";
              };
              held = lib.mkOption {
                type = lib.types.listOf lib.types.str;
                default = [ ];
                description = "JSON files of held vigies: each runs in a child process with the command and environment its file gives it, in one host at a time.";
              };
            };
          };
        };
        panels =
          let
            opt = type: description:
              lib.mkOption {
                type = lib.types.nullOr type;
                default = null;
                description = "${description} null = mado's default.";
              };
            inherit (lib.types) bool enum number str submodule;
            inherit (lib.types.ints) between;
          in
          lib.mkOption {
            default = { };
            description = "Small declared text panels in the window's corners, rendered under `panels:` in mado.yaml. See docs/PANELS.md.";
            type = submodule {
              options = {
                enabled = opt bool "Draw the declared panels.";
                items = lib.mkOption {
                  default = [ ];
                  description = "The panels, in stacking order.";
                  type = lib.types.listOf (submodule {
                    options = {
                      name = lib.mkOption {
                        type = lib.types.strMatching "[a-z0-9-]+";
                        description = "Unique name.";
                      };
                      enabled = opt bool "Draw this panel.";
                      source = lib.mkOption {
                        description = "Where the document comes from: a file mado follows, or only a vigy or an MCP tool.";
                        default = { kind = "push"; };
                        type = submodule {
                          options = {
                            kind = lib.mkOption { type = enum [ "file" "push" ]; description = "file or push."; };
                            path = lib.mkOption {
                              type = lib.types.nullOr str;
                              default = null;
                              description = "For kind = file: an absolute path, or one that starts with ~/.";
                            };
                          };
                        };
                      };
                      corner = opt (enum [ "top_left" "top_right" "bottom_left" "bottom_right" ]) "The window corner.";
                      at = lib.mkOption {
                        type = lib.types.nullOr (submodule {
                          options = {
                            x = lib.mkOption { type = lib.types.numbers.between 0 1; description = "0 is the left edge, 1 the right one."; };
                            y = lib.mkOption { type = lib.types.numbers.between 0 1; description = "0 is the top edge, 1 the bottom one."; };
                          };
                        });
                        default = null;
                        description = "A start that is no corner, as shares of the free room. Only with text = behind.";
                      };
                      text = opt (enum [ "behind" "around" ]) "The panel floats over the terminal text, or the terminal gives it room of its own.";
                      drag = opt (enum [ "card" "title" "none" ]) "What a person drags the panel by.";
                      remember = opt bool "Keep the place it was dragged to for the next window.";
                      cols = opt (between 8 240) "Width in cells of the panel font.";
                      max_rows = opt (between 1 60) "Lines drawn before one '+N' line.";
                      font_scale = opt number "Factor of the terminal font, 0.5 to 2.0.";
                      margin = opt number "Logical pixels to the window edge.";
                      opacity = opt number "Opacity of the card, 0.0 to 1.0.";
                      show = opt (enum [ "content" "always" ]) "Hide with nothing to say, or always draw.";
                      dodge = opt (enum [ "slide" "fade" "none" ]) "What it does with the caret under it.";
                      open = opt (enum [ "click" "modifier_click" "none" ]) "How a line's link opens.";
                    };
                  });
                };
              };
            };
          };
        keybinds.custom = lib.mkOption {
          default = [ ];
          description = "Keys of your own, over mado's defaults. Several modules may each add some.";
          type = lib.types.listOf (lib.types.submodule {
            options = {
              trigger = lib.mkOption {
                type = lib.types.str;
                example = "cmd+alt+p";
                description = "The chord.";
              };
              action = lib.mkOption {
                type = lib.types.str;
                example = "toggle_panels";
                description = "The action it runs.";
              };
            };
          });
        };
        extraSettings = lib.mkOption {
          type = lib.types.attrs;
          default = { };
          description = "Additional raw settings merged on top of the typed YAML. Do NOT set `suggestions`, `panels` or `keybinds` here when the typed option is used — extraSettings shallow-merges last and would clobber the typed render wholesale (the cross-module tear.* clobber class, 2026-07-02).";
        };

        # ── M2 typed surface for the Ctrl-S suggestion stream ──────────
        # Rich schema (list-of-submodule sources) — too structured for
        # shikumiTypedGroups' flat verbatim fields, so it rides the
        # extraHmOptions idiom (the blackmatter-fortinet precedent).
        # Every scalar is nullable and renders ONLY when set, and the
        # whole `suggestions:` key renders only when something is set —
        # consumers that don't touch this option get a byte-identical
        # YAML. `safra` is deliberately NOT typed yet (no fleet consumer
        # arms it; extraSettings still carries it raw if needed).
        suggestions = lib.mkOption {
          default = { };
          description = "Typed config for the Ctrl-S suggestion stream (the living board). Rendered under `suggestions:` in mado.yaml; per-kind `sources` entries MERGE over mado's prescribed arm-list (SuggestionsConfig::effective_sources) — a params-only entry never disarms the rest.";
          type = lib.types.submodule {
            options = {
              enabled = lib.mkOption {
                type = lib.types.nullOr lib.types.bool;
                default = null;
                description = "Master switch. null = mado's default (on). With engine hot-reload, flipping this at runtime parks/revives the engine without a restart.";
              };
              persist = lib.mkOption {
                type = lib.types.nullOr lib.types.bool;
                default = null;
                description = "Persist the board snapshot across restarts. null = mado's default.";
              };
              ttl_secs = lib.mkOption {
                type = lib.types.nullOr lib.types.int;
                default = null;
                description = "Global row TTL floor in seconds. null = mado's default.";
              };
              max_entries = lib.mkOption {
                type = lib.types.nullOr lib.types.int;
                default = null;
                description = "Hard cap on stored rows (rank-ordered GC). null = mado's default.";
              };
              persist_debounce_secs = lib.mkOption {
                type = lib.types.nullOr lib.types.int;
                default = null;
                description = "Snapshot write coalescing cadence. null = mado's default.";
              };
              default_enabled = lib.mkOption {
                type = lib.types.nullOr lib.types.bool;
                default = null;
                description = "Whether kinds absent from `sources` are armed. null = mado's default.";
              };
              sources_replace = lib.mkOption {
                type = lib.types.nullOr lib.types.bool;
                default = null;
                description = "Escape hatch: true = `sources` REPLACES the prescribed arm-list instead of merging over it.";
              };
              sources = lib.mkOption {
                default = [ ];
                description = "Per-kind overrides (credentials, cadence, params). Merged over the prescribed arm-list by kind.";
                type = lib.types.listOf (lib.types.submodule {
                  options = {
                    kind = lib.mkOption {
                      type = lib.types.str;
                      description = "Source kind slug (e.g. jira-assigned, flux-failing, github-actions-failing).";
                    };
                    enabled = lib.mkOption {
                      type = lib.types.nullOr lib.types.bool;
                      default = null;
                      description = "Arm/disarm this kind. null = omit (mado's per-kind default).";
                    };
                    interval_secs = lib.mkOption {
                      type = lib.types.nullOr lib.types.int;
                      default = null;
                      description = "Poll cadence override in seconds. null = omit.";
                    };
                    max_items = lib.mkOption {
                      type = lib.types.nullOr lib.types.int;
                      default = null;
                      description = "Row budget override for this kind. null = omit.";
                    };
                    params = lib.mkOption {
                      type = lib.types.attrs;
                      default = { };
                      description = "Kind-specific params (site, base_url, secret paths, context, repos, ...). Rendered only when non-empty.";
                    };
                  };
                });
              };
            };
          };
        };
      };

      # Merge font fields into the YAML payload + install canonical
      # fleet font packages via home.packages. Defaults sourced from
      # ishou::fleet-fonts; installing the nixpkgs font packages is
      # load-bearing (glyphon's cosmic-text fontdb falls back to a
      # different metric otherwise, the 2026-05-13 'gap between
      # every character' bug).
      extraHmConfigFn = { cfg, pkgs, lib, ... }:
        let
          fleetFonts = import (ishou + "/rendered/fleet-fonts.nix") { inherit pkgs; };
          resolvedFontFamily = if cfg.fontFamily != null
            then cfg.fontFamily
            else fleetFonts.primary.name;
          resolvedFontItalic = if cfg.fontItalic != null
            then cfg.fontItalic
            else fleetFonts.italic.name;
          fontExtras = {
            font_family = resolvedFontFamily;
            font_italic = resolvedFontItalic;
          } // (if cfg.fontSize != null then { font_size = cfg.fontSize; } else { });
          # Typed suggestions render: nullable scalars appear only when
          # set; a source entry is {kind} plus set-only optionals; the
          # whole `suggestions` key appears only when non-empty — a
          # consumer that never touches the option renders byte-identical
          # YAML. extraSettings still merges LAST (raw wins), so setting
          # suggestions in BOTH places clobbers — documented on the option.
          scalarOpt = name: v: lib.optionalAttrs (v != null) { ${name} = v; };
          renderSource = src:
            { kind = src.kind; }
            // scalarOpt "enabled" src.enabled
            // scalarOpt "interval_secs" src.interval_secs
            // scalarOpt "max_items" src.max_items
            // lib.optionalAttrs (src.params != { }) { params = src.params; };
          suggestionsBody =
            scalarOpt "enabled" cfg.suggestions.enabled
            // scalarOpt "persist" cfg.suggestions.persist
            // scalarOpt "ttl_secs" cfg.suggestions.ttl_secs
            // scalarOpt "max_entries" cfg.suggestions.max_entries
            // scalarOpt "persist_debounce_secs" cfg.suggestions.persist_debounce_secs
            // scalarOpt "default_enabled" cfg.suggestions.default_enabled
            // scalarOpt "sources_replace" cfg.suggestions.sources_replace
            // lib.optionalAttrs (cfg.suggestions.sources != [ ]) {
              sources = map renderSource cfg.suggestions.sources;
            };
          suggestionsExtras =
            lib.optionalAttrs (suggestionsBody != { }) { suggestions = suggestionsBody; };
          setOnly = lib.filterAttrs (_: v: v != null);
          panelsBody =
            scalarOpt "enabled" cfg.panels.enabled
            // lib.optionalAttrs (cfg.panels.items != [ ]) {
              items = map (item: setOnly (item // { source = setOnly item.source; })) cfg.panels.items;
            };
          panelsExtras = lib.optionalAttrs (panelsBody != { }) { panels = panelsBody; };
          vigyBody =
            scalarOpt "enabled" cfg.vigy.enabled
            // scalarOpt "blue" cfg.vigy.blue
            // scalarOpt "tick_ms" cfg.vigy.tick_ms
            // lib.optionalAttrs (cfg.vigy.held != [ ]) { inherit (cfg.vigy) held; };
          vigyExtras = lib.optionalAttrs (vigyBody != { }) { vigy = vigyBody; };
          keybindsExtras = lib.optionalAttrs (cfg.keybinds.custom != [ ]) {
            keybinds = { inherit (cfg.keybinds) custom; };
          };
          extras = fontExtras // suggestionsExtras // panelsExtras // keybindsExtras // vigyExtras // cfg.extraSettings;
          fontPackages = lib.filter (p: p != null) [
            fleetFonts.primary.package
            fleetFonts.italic.package
            fleetFonts.bold.package
            fleetFonts.symbols.package
          ];
        in {
          services.mado.settings = extras;
          home.file = lib.optionalAttrs (cfg.world != "") {
            ".config/mado/mado.b".text = cfg.world;
          } // lib.mapAttrs' (name: text:
            lib.nameValuePair ".config/mado/vigies/${name}.b" { inherit text; }) cfg.vigies;
          home.packages = fontPackages;
        };
    };
    };

    # ── release-macos: build + sign + publish the Mado.app DMG. ───────────
    # A maintainer cuts a local DMG (or pushes a GitHub Release) with
    # `nix run .#release-macos`. The whole pipeline is the typed Rust
    # `mado-release` binary (in the isolated `release/` workspace, which
    # consumes the SHARED `mac-app-release` primitive); this flake app is
    # the sanctioned 3-line glue that builds + execs it. NO bundle/icon
    # logic lives here — it is all in `mac-app-release`.
    #
    # nixpkgs + flake-utils come from substrate's own inputs (the consumer
    # never re-declares them — same closure-dedup rule as the rest of the
    # flake). The release tool runs `cargo build --release --bin mado`
    # itself (mado's GPU build needs the host SDK), so the shim only needs
    # cargo/git/gh on PATH plus the Xcode CLT (codesign/hdiutil/iconutil).
    nixpkgs = substrate.inputs.nixpkgs;
    flake-utils = substrate.inputs.flake-utils;

    releaseOutputs = flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = import nixpkgs { inherit system; };
        releaseMacos = pkgs.writeShellScriptBin "release-macos" ''
          set -euo pipefail
          export PATH="${pkgs.lib.makeBinPath [ pkgs.git pkgs.gh pkgs.coreutils ]}:$PATH"
          start="''${MADO_DIR:-$PWD}"
          here="$(git -C "$start" rev-parse --show-toplevel 2>/dev/null || echo "$start")"
          export MADO_DIR="$here"
          # The release tooling lives in its own workspace under release/ so it
          # never enters mado's substrate-built root crate.
          cargo build --release --manifest-path "$here/release/Cargo.toml" --bin mado-release
          exec "$here/release/target/release/mado-release" "$@"
        '';
      in {
        packages.release-macos = releaseMacos;
        apps.release-macos = {
          type = "app";
          program = "${releaseMacos}/bin/release-macos";
        };
        checks = pkgs.lib.mapAttrs
          (_: check: check.overrideAttrs {
            MADO_FONT_DIRS = pkgs.lib.concatMapStringsSep ":" (font: "${font}/share/fonts") [
              pkgs.nerd-fonts.jetbrains-mono
              pkgs.noto-fonts-color-emoji
            ];
          })
          (pkgs.lib.filterAttrs (name: _: name == "rust-test-mado") (base.checks.${system} or { }));
      });

    # ── Linux GUI runtime wrap — RETIRED 2026-08-21, it lives in the builder ──
    # ~90 lines stood here: a symlinkJoin+wrapProgram over substrate's
    # `host-tool` variant, plus a hand-copied duplicate of
    # `eframe.nix::linuxRuntimeLibs` under a comment reading "keep the two in
    # step if that grows".
    #
    # It was correct, and its own justification named the mistake out loud:
    # "plumbing patchelf cleanly would mean extending substrate. Wrapping stays
    # a one-repo change." The one-repo change is exactly why mado was the ONLY
    # fleet GUI flake that ran on Linux — twelve siblings (tobira, escriba,
    # shirase, fumi, kagi, myaku, nami, namimado, shashin, hasami, hibiki,
    # tanken) had no such wrap and could not start at all.
    #
    # substrate now DERIVES it: `gui-detect.nix` reads Cargo.lock, finds
    # winit/wgpu in mado's closure, flips the linux triples from musl to gnu
    # (a static binary has no dynamic loader, so there is no dlopen for a
    # library path to help) and applies the wrap to every linux artifact. The
    # library list has one home again, and it is the one this file used to
    # copy from.
    #
    # Nothing replaces this block. `packages.default` on linux is already the
    # wrapped glibc binary, and `overlays.default` already carries it.
  in
    # Deep-merge in order: base ← release apps. recursiveUpdate merges
    # per-system `apps`/`packages` without clobbering substrate's.
    #
    # Two further layers used to sit on top of this — the Linux GUI wrap and an
    # overlay that re-emitted it. Both are gone because substrate does the job
    # itself now; see the retirement note above. `base` alone carries the
    # wrapped linux binary AND the overlay that exposes it.
    nixpkgs.lib.recursiveUpdate base releaseOutputs;
}
