@moduledoc """
shiyou (仕様): what mado is made of, what it keeps, what it owes, and how far each of its pages can be believed. This is the one place to change first; `spec/check.b` holds it against the code.

    layers[0][:name] #=> :wire
"""

@doc """
layers: The parts of mado, lowest first. `parts` are the modules of `src`, `hears` are the layers it may use, `gives` is what it is for. What breaks this order today is in `crossings`.

    layers[1][:hears] #=> [:wire]
"""
def layers()
  [
    {
      name: :wire,
      gives: "What a shell and its program are told: the escapes mado writes, the name and capabilities it advertises, the frames of its wire, the PTY and the process it starts.",
      parts: %w[
        caps
        host
        ibuki
        pty
        ring
        shell_resolve
        spawn
        term_spec
        terminfo
        vt
      ],
      hears: []
    },
    {
      name: :grid,
      gives: "The screen as data: the VT parser, cells, scrollback, marks, links, search and selection.",
      parts: %w[
        clipboard_store
        glyph_class
        grid_col
        grid_damage
        kuse
        links
        osc_1337
        pointer_shape
        prompt_mark
        search
        selection
        terminal
        url
        vt_answer
      ],
      hears: [:wire]
    },
    {
      name: :settings,
      gives: "The typed configuration, its defaults, the keys, the themes and the looks that can be declared.",
      parts: %w[
        ambience
        auto_detect
        config
        font_size
        frost
        glass
        keybind
        motion
        theme
        window_chrome
      ],
      hears: %i[wire grid]
    },
    {
      name: :notices,
      gives: "When a person is told something, and how a click finds its pane.",
      parts: %w[focus_server notify_card notify_center pane_alert],
      hears: %i[wire grid settings]
    },
    {
      name: :boards,
      gives: "What could be worked on next: suggestions, tracked signals, janitors and the store they share.",
      parts: %w[
        board_row
        fibers
        janitors
        praca_store
        prewarm
        safra
        single_writer
        suggest
      ],
      hears: %i[wire grid settings]
    },
    {
      name: :browser,
      gives: "Floating pages: fetch, lay out, snap, and the commands that drive them.",
      parts: %w[
        browser_bridge
        browser_engine
        browser_fetch
        browser_snapshot
        float
      ],
      hears: [:wire]
    },
    {
      name: :pickers,
      gives: "The cards over the grid: sessions, directories, recovery and the attach pill.",
      parts: %w[attach_pill dir_picker picker recovery session_picker],
      hears: %i[wire grid settings boards]
    },
    {
      name: :panels,
      gives: "Small declared documents in the corners of the window.",
      parts: ["panels"],
      hears: %i[wire grid settings boards pickers]
    },
    {
      name: :paint,
      gives: "From data to pixels, and the numbers of each frame.",
      parts: %w[panel_fit perf relayout render render_graph row_budget],
      hears: %i[wire grid settings boards browser pickers panels]
    },
    {
      name: :platform,
      gives: "What only the system can do: menus, window style, quick terminal, drag and drop.",
      parts: %w[file_drop platform],
      hears: %i[wire grid settings notices]
    },
    {
      name: :ux,
      gives: "The one engine for input: every key, click, paste and drag becomes an effect here.",
      parts: ["ux"],
      hears: %i[
        wire
        grid
        settings
        notices
        boards
        browser
        pickers
        panels
        paint
        platform
      ]
    },
    {
      name: :tear,
      gives: "The window on a session of tear: find, attach, switch, mirror.",
      parts: %w[
        auto_attach
        engate_consumer
        gui_tear_attach
        pane_stream
        session_switch
        tear_discovery
      ],
      hears: %i[
        wire
        grid
        settings
        notices
        boards
        browser
        pickers
        panels
        paint
        platform
        ux
      ]
    },
    {
      name: :alone,
      gives: "The window on a PTY of its own, when there is no tear.",
      parts: %w[scenario session single_pane],
      hears: %i[wire grid settings pickers paint]
    },
    {
      name: :blue,
      gives: "What a person programs: mado.b, the vigies, and a build tried inside a pane.",
      parts: %w[inside vigy_host world],
      hears: %i[wire grid settings boards browser panels paint tear]
    },
    {
      name: :agents,
      gives: "What a program drives: MCP, the live state of the window, the ibuki endpoint and the smoke test.",
      parts: %w[action_injection e2e ibuki_serve kanshou_state mcp],
      hears: %i[
        wire
        grid
        settings
        notices
        boards
        browser
        pickers
        panels
        paint
        tear
        alone
        blue
      ]
    },
    {
      name: :program,
      gives: "The command line and what only it or a test uses.",
      parts: %w[
        banner
        bench
        hanko
        l1_engate_loop
        lib
        livestream
        main
        shell_seam
      ],
      hears: %i[
        wire
        grid
        settings
        notices
        boards
        browser
        pickers
        panels
        paint
        platform
        ux
        tear
        alone
        blue
        agents
      ]
    }
  ]
end

@doc """
crossings: The uses that go against the order of `layers` today, as `[user, used]`. Each is to be removed: a new one turns the check red, and so does one that is gone and still listed.

    member?(["terminal", "ux"], crossings) #=> true
"""
def crossings()
  [
    %w[config float],
    %w[config janitors],
    %w[config pane_alert],
    %w[config panels],
    %w[config safra],
    %w[config suggest],
    %w[config ux],
    %w[focus_server platform],
    %w[focus_server session_switch],
    %w[gui_tear_attach action_injection],
    %w[gui_tear_attach inside],
    %w[gui_tear_attach kanshou_state],
    %w[keybind ux],
    %w[links config],
    %w[notify_card ux],
    %w[notify_center platform],
    %w[notify_center ux],
    %w[panels render],
    %w[picker ux],
    %w[platform inside],
    %w[render ux],
    %w[session_picker auto_attach],
    %w[session_picker perf],
    %w[session_picker session_switch],
    %w[session_switch inside],
    %w[terminal config],
    %w[terminal notify_card],
    %w[terminal pane_alert],
    %w[terminal perf],
    %w[terminal ux],
    %w[theme picker],
    %w[theme render],
    %w[ux auto_attach],
    %w[ux inside],
    %w[ux world]
  ]
end

@doc """
promises: What mado keeps, in the order of `layers`. Each `name` is the name of a test, `says` is the promise in plain words, and `serves` names the beliefs of `philosophy/` behind it, where one is plain.

    promises[0][:says] #=> "what a program prints looks the same however the bytes are cut"
"""
def promises()
  [
    {
      name: "parsing is chunk boundary independent",
      says: "what a program prints looks the same however the bytes are cut"
    },
    {
      name: "random byte stream never panics and keeps cursor in bounds",
      says: "no stream of bytes stops the terminal or moves the cursor off the screen"
    },
    {
      name: "cpr liveness survives adversarial apc prefixes",
      says: "a program that asks where the cursor is gets an answer, whatever was printed before"
    },
    {
      name: "reflow roundtrip preserves wrapped logical line",
      says: "a narrower window and back gives the same lines"
    },
    {
      name: "cursor reanchors to cell position across rewrap",
      says: "the cursor stays on its character when the lines wrap anew"
    },
    {
      name: "an unlimited line cap is still bounded in bytes",
      says: "scrollback without a line limit still has a limit in bytes"
    },
    {
      name: "output while scrolled keeps view pinned to content",
      says: "new output does not move what you read further up"
    },
    {
      name: "kitty keyboard stack cleared on command end",
      says: "a program that dies leaves no strange keyboard behind"
    },
    {
      name: "test ris restores the theme not an app override",
      says: "a reset gives your theme back"
    },
    {
      name: "a kitty image over the limit is refused with an error reply and no placement",
      says: "an image that is too large is refused alone, and the program is told",
      serves: ["growing:refused-alone"]
    },
    {
      name: "sixel payload decodes to expected dims and one placement",
      says: "a sixel image is drawn once, at its size"
    },
    {
      name: "osc 133 d exit status round trip with deterministic clock",
      says: "each command keeps its exit status and how long it ran"
    },
    {
      name: "notification flood is bounded at the queue",
      says: "a program cannot bury you in notifications"
    },
    {
      name: "corrupt osc 52 leaves the clipboard untouched",
      says: "a broken clipboard write changes nothing"
    },
    {
      name: "advertised term is honest about styled underlines",
      says: "the terminal name mado gives promises only what it draws"
    },
    {
      name: "cap probe rows hold against the engine",
      says: "each capability mado advertises is answered by the engine"
    },
    {
      name: "shell seam matrix",
      says: "the prompt lands where the shell thinks it lands, for each shell that is installed",
      serves: ["knowing:a-prompt-is-agreed"]
    },
    {
      name: "search matches reanchor after grid resize",
      says: "a search hit stays on its text when the window changes size"
    },
    {
      name: "invalid regex refuses instead of falling back to literal",
      says: "a broken search pattern is refused and never read as plain text"
    },
    {
      name: "a settled quiet renderer needs no frame",
      says: "a still screen asks for no frame",
      serves: ["speed:draw-on-demand"]
    },
    {
      name: "with no panel declared nothing is composed and the loop sleeps",
      says: "a feature that is not declared costs nothing",
      serves: ["speed:draw-on-demand"]
    },
    {
      name: "every painted frame has exactly one reason",
      says: "each painted frame says why it was painted",
      serves: ["speed:draw-on-demand"]
    },
    {
      name: "incremental frames match a full repaint oracle across a rotating swapchain",
      says: "painting only what changed gives the same picture as painting all",
      serves: ["speed:no-repaint-for-safety"]
    },
    {
      name: "the default configuration renders no shadow",
      says: "the default look is flat",
      serves: ["meeting:flat-and-calm"]
    },
    {
      name: "full bg rows tile without horizontal seams",
      says: "a coloured background has no lines between its rows"
    },
    {
      name: "truecolor roundtrip is gamma correct both paths",
      says: "a colour on the screen is the colour the program sent"
    },
    {
      name: "wide char prompt keeps text left of the cursor",
      says: "an emoji in the prompt does not push text past the cursor"
    },
    {
      name: "synthetic italic only when no real italic face",
      says: "a font with a real italic is never slanted by hand"
    },
    {
      name: "the cursor blinks in even halves after two weeks of uptime",
      says: "time does not wear out the animations",
      serves: ["speed:one-law-for-a-deadline"]
    },
    {
      name: "glass text keeps full strength",
      says: "text on a translucent window is not translucent",
      serves: ["meeting:glass"]
    },
    {
      name: "the kitty image pass is clipped to a pane",
      says: "an image never draws outside its pane"
    },
    {
      name: "neither event loop contains direct ux logic",
      says: "each way of running mado has the same copy, paste, search and mouse"
    },
    {
      name: "paste is bracketed and pasteguard sanitized",
      says: "pasted text cannot run itself"
    },
    {
      name: "paste and drop reach the pty as one atomic framed write",
      says: "nothing gets between the parts of a paste"
    },
    {
      name: "cmd v of a screenshot thumbnail pastes a copy a shell can read",
      says: "a pasted screenshot is a file the shell can open"
    },
    {
      name: "cmd click on a url opens it and reports nothing in mouse mode",
      says: "a link opens, and the program below does not see the click"
    },
    {
      name: "shift click and wheel bypass mouse tracking",
      says: "shift takes the mouse back from a program"
    },
    {
      name: "copy last command output selects and copies the zone",
      says: "one action copies what the last command printed"
    },
    {
      name: "a live drag pushes one resize per cell change never per pixel",
      says: "a dragged window does not flood the shell with sizes"
    },
    {
      name: "a recorded fault opens the recovery overlay with its actions",
      says: "a pane that fails says so and offers what you can do"
    },
    {
      name: "plain one escape closes every picker and nothing reaches the shell",
      says: "Escape closes a picker, and the shell never sees it"
    },
    {
      name: "vim every operator works on the name",
      says: "a session name is edited with the vim keys you know",
      serves: ["meeting:the-name-is-the-line"]
    },
    {
      name: "precise round trip returns to start no drift",
      says: "a trackpad scroll up and down ends where it began"
    },
    {
      name: "a retarget mid flight keeps position and velocity continuous",
      says: "the picker bar that is sent elsewhere does not jump",
      serves: ["meeting:flat-and-calm"]
    },
    {
      name: "only resident sessions outlive windows",
      says: "you choose whether a session outlives its window, and only one choice says yes",
      serves: ["speed:runtime"]
    },
    {
      name: "resident windows adopt the newest detached mado session only",
      says: "a new window takes back the newest session that a closed one left",
      serves: ["speed:runtime"]
    },
    {
      name: "an idle window reads no pane fate and reads it once when the stream ends",
      says: "an idle window asks tear nothing",
      serves: ["speed:idle-costs-nothing"]
    },
    {
      name: "a switch whose attach is refused returns to the previous pane and retry recovers",
      says: "a failed switch leaves you where you were"
    },
    {
      name: "replay never writes to the pty",
      says: "drawing the history again types nothing into the shell"
    },
    {
      name: "a replay applied twice leaves the mirror where once does",
      says: "a second replay changes no mode, so the keys and the mouse still work"
    },
    {
      name: "cd into a new project spawns and switches then no thrash",
      says: "entering a project opens its session once"
    },
    {
      name: "auto mode falls back when no daemon and no spawn",
      says: "without tear you still get a shell"
    },
    {
      name: "a named shell that is missing is refused not substituted",
      says: "mado never starts a shell you did not ask for"
    },
    {
      name: "every spawn entry point routes through the env projection",
      says: "every shell starts with the same declared environment"
    },
    {
      name: "the default config shows nothing and starts no thread",
      says: "without a declaration there is no panel and no work",
      serves: ["speed:idle-costs-nothing"]
    },
    {
      name: "a document turns stale exactly when its promise runs out",
      says: "an old panel says that it is old",
      serves: ["meeting:a-dead-writer-never-looks-quiet"]
    },
    {
      name: "hostile text loses what could steer the reader",
      says: "a panel cannot be made to lie with hidden characters"
    },
    {
      name: "only web and file links survive",
      says: "a panel link opens a page or a file and nothing else"
    },
    {
      name: "a dragged panel follows the pointer and neither the terminal nor its link hears of it",
      says: "a panel is dragged away without a click below it"
    },
    {
      name: "a panel stays where it is dropped in this window and in the next",
      says: "a panel is where the person left it",
      serves: ["meeting:place"]
    },
    {
      name: "text around a panel keeps every row clear of it at either edge",
      says: "with text around, no row of text lies behind a panel",
      serves: ["meeting:room-is-a-band"]
    },
    {
      name: "text around reserves room that words and a drag in hand never change",
      says: "new words in a panel never resize the shell",
      serves: ["meeting:room-is-a-band"]
    },
    {
      name: "config has no unaccounted fields",
      says: "each setting is either used or listed as unused"
    },
    {
      name: "every dead knob carries a real reason",
      says: "a setting that does nothing says why"
    },
    {
      name: "committed config schema matches the live type",
      says: "the published schema is the real one"
    },
    {
      name: "follow os reduce motion defaults on everywhere a default is built",
      says: "mado follows the system when it asks for less motion"
    },
    {
      name: "every new window default changes nothing",
      says: "a new window setting changes nothing until you set it",
      serves: ["meeting:defaults-change-nothing"]
    },
    {
      name: "mcp registry every tool is named described and schemad",
      says: "an agent can read what each tool does and takes"
    },
    {
      name: "frame perf with no gui is blind never zeros",
      says: "a number that could not be read is never shown as zero",
      serves: ["knowing:blind-is-not-zero"]
    },
    {
      name: "mcp spawn send snapshot end to end",
      says: "an agent can open a shell, type into it and read the screen"
    },
    {
      name: "tools talk to the window unless another is named",
      says: "a tool talks to your window unless you name another"
    },
    {
      name: "close session leaf refuses non agent session",
      says: "an agent cannot close a session that a person opened"
    },
    {
      name: "mado e2e smoke matrix passes with bin sh",
      says: "the built program passes its own smoke test"
    },
    {
      name: "the endpoint answers the binary protocol over udp",
      says: "a docked blue program can draw in mado"
    },
    {
      name: "a bad field is refused alone and its siblings apply",
      says: "one mistake in mado.b does not cost the rest of it",
      serves: ["growing:refused-alone"]
    },
    {
      name: "a loop and a native runaway cannot hold the window",
      says: "code in mado.b can never freeze the window",
      serves: ["growing:blue-away-from-the-window"]
    },
    {
      name: "a refused world keeps the yaml and says why",
      says: "a mado.b that cannot be read leaves your settings and gives the reason",
      serves: ["growing:blue-for-what-is-new"]
    },
    {
      name: "every window opens through inside run and gives its vigies back",
      says: "a window that closes leaves its vigies for another window"
    },
    {
      name: "a window that closes gives its vigies back and never waits long",
      says: "giving the vigies back does not hold up the close"
    },
    {
      name: "the inner mado leaves the machine to the outer window",
      says: "a build tried inside a pane touches nothing of the outer window",
      serves: ["knowing:tried-inside-first"]
    },
    {
      name: "nothing alerts while the pane is focused",
      says: "you are never told about what you are looking at"
    },
    {
      name: "a newer card for the pane carries the same id",
      says: "a pane has one card, and the new one replaces the old"
    },
    {
      name: "a real card click over the real socket lands on the window that shows the pane",
      says: "a click on a card brings you to its pane"
    },
    {
      name: "suggestion rows rank high priority first on empty query",
      says: "the board shows first what matters most"
    },
    {
      name: "spawn suggestion is idempotent no duplicate session",
      says: "a suggestion taken twice opens one session"
    },
    {
      name: "stale suggestion shows a freshness age fresh stays calm",
      says: "an old suggestion shows its age"
    },
    {
      name: "second acquire on the same dir loses",
      says: "one mado at a time writes the shared board"
    },
    {
      name: "quick terminal is dormant unless enabled",
      says: "the quick terminal does nothing until you turn it on"
    },
    {
      name: "the taken over delegate accepts and lands a png only drag",
      says: "an image dragged from any program arrives as a file"
    },
    {
      name: "only files owned by this user are reapable",
      says: "mado removes only its own old temporary files"
    },
    {
      name: "a stale epoch fetch is dropped",
      says: "a slow page never replaces the one you opened after it"
    },
    {
      name: "every ledger pinning test exists in the tree",
      says: "each test that the ledger of closed mistakes names is there"
    }
  ]
end

@doc """
owed: What is wanted and not built, in building order, one commit each. `name` is the name the test will have, `after` are the debts it waits for, and `serves` names the beliefs of `philosophy/` behind it. What each waits for in other projects is in `roadmap/`.

    owed[0][:after] #=> []
"""
def owed()
  [
    {
      name: "a number past its budget is refused",
      says: "one file holds a ceiling for each measured number, and growth past it turns the check red",
      serves: %w[speed:sensors-first speed:one-budget-file],
      after: []
    },
    {
      name: "every painted frame adds one frame time sample",
      says: "the time of each painted frame is counted, so its p50, p90 and p99 can be read",
      serves: ["speed:sensors-first"],
      after: ["a number past its budget is refused"]
    },
    {
      name: "a gpu that cannot tell time is blind never zero",
      says: "the time the GPU takes is told where the GPU can tell it",
      serves: %w[speed:sensors-first knowing:blind-is-not-zero],
      after: ["every painted frame adds one frame time sample"]
    },
    {
      name: "a late present counts as one dropped frame",
      says: "a frame that comes later than one refresh after it was asked for is counted",
      serves: ["speed:sensors-first"],
      after: ["every painted frame adds one frame time sample"]
    },
    {
      name: "the launch phases are told in order",
      says: "how long each part of the start took can be read",
      serves: ["speed:sensors-first"],
      after: ["a number past its budget is refused"]
    },
    {
      name: "status tells the footprint the system charges",
      says: "the memory the system counts for mado is on status",
      serves: ["speed:sensors-first"],
      after: ["a number past its budget is refused"]
    },
    {
      name: "a flood of output leaves a rate",
      says: "a hundred megabytes of output give a speed that can be compared",
      serves: ["speed:sensors-first"],
      after: ["a number past its budget is refused"]
    },
    {
      name: "no row of the budget is unmeasured",
      says: "every number of the budget has a ceiling",
      serves: %w[speed:sensors-first speed:one-budget-file],
      after: [
        "a gpu that cannot tell time is blind never zero",
        "a late present counts as one dropped frame",
        "the launch phases are told in order",
        "status tells the footprint the system charges",
        "a flood of output leaves a rate"
      ]
    },
    {
      name: "sixty idle seconds paint nothing",
      says: "a window that nobody touches paints no frame",
      serves: ["speed:draw-on-demand"],
      after: []
    },
    {
      name: "at most one paint in a hundred changes nothing",
      says: "mado foresees a frame that would change nothing, and does not paint it",
      serves: %w[speed:targets-of-october speed:not-painting-is-the-gain],
      after: ["sixty idle seconds paint nothing"]
    },
    {
      name: "a session past its byte budget evicts and does not grow",
      says: "a session has one budget for its history, whichever parser holds it",
      serves: ["speed:targets-of-october"],
      after: []
    },
    {
      name: "all terminals together stay under one image cap",
      says: "images have one budget for the whole program",
      serves: ["speed:targets-of-october"],
      after: []
    },
    {
      name: "a key makes no tear call on the ui thread",
      says: "a key is never held up by another process",
      serves: ["speed:key-waits-for-a-queue"],
      after: []
    },
    {
      name: "the exit code glow starts off",
      says: "nothing glows until you ask for it",
      serves: ["meeting:glow-waits"],
      after: []
    },
    {
      name: "the fuzz corpus replays without a panic",
      says: "each input that once broke the parser is tried again",
      serves: ["knowing:fuzzer-needs-a-door"],
      after: []
    },
    {
      name: "unsafe code stands only in the named seams",
      says: "unsafe code does not compile outside the few files that need it",
      serves: %w[growing:system-through-objc2 knowing:unsafe-grows-unwatched],
      after: []
    },
    {
      name: "panic sites outside tests only fall",
      says: "the number of places that can stop mado only gets smaller",
      after: ["a number past its budget is refused"]
    },
    {
      name: "status tells the uptime and the last crash",
      says: "a crash can be seen without looking for a report",
      after: []
    },
    {
      name: "the picker moves on the shared spring",
      says: "there is one spring for every program of the house",
      after: []
    },
    {
      name: "the quick terminal slides on the shared spring",
      says: "the quick terminal can be turned round while it moves",
      after: ["the picker moves on the shared spring"]
    },
    {
      name: "every moving surface has a still form",
      says: "less motion is honoured by every surface that moves",
      after: []
    },
    {
      name: "a settled surface stands on whole pixels",
      says: "what has come to rest is sharp",
      serves: ["meeting:flat-and-calm"],
      after: []
    },
    {
      name: "the motion fixtures drop no frame",
      says: "a scroll, a resize and the picker drop no frame",
      serves: ["meeting:flat-and-calm"],
      after: ["a late present counts as one dropped frame"]
    },
    {
      name: "blue to yaml to blue is the same configuration",
      says: "a configuration written in blue loses nothing on its way",
      serves: ["growing:blue-for-what-is-new"],
      after: []
    },
    {
      name: "a window starts from blue alone",
      says: "a person who writes blue needs no YAML file",
      serves: ["growing:blue-for-what-is-new"],
      after: ["blue to yaml to blue is the same configuration"]
    },
    {
      name: "every moving surface names its recipe",
      says: "how a surface moves is declared in blue and not hidden in the code",
      serves: ["growing:blue-for-what-is-new"],
      after: [
        "the picker moves on the shared spring",
        "every moving surface has a still form"
      ]
    },
    {
      name: "an edited recipe moves the open window",
      says: "a changed recipe is seen without a new window",
      serves: ["growing:blue-for-what-is-new"],
      after: ["every moving surface names its recipe"]
    },
    {
      name: "a user shader runs after the last pass",
      says: "a shader of your own is the last thing drawn",
      after: []
    },
    {
      name: "text below the minimum contrast is lifted",
      says: "text that is too close to its background is made readable",
      after: []
    },
    {
      name: "text being composed is drawn and not sent",
      says: "a person who writes with an input method sees what they compose",
      after: []
    },
    {
      name: "xtgettcap answers from the advertised capabilities",
      says: "a program asks mado what it can do and does not guess",
      after: []
    },
    {
      name: "modified keys reach a program that asks for them",
      says: "a program that does not speak the kitty protocol still sees every modifier",
      after: []
    },
    {
      name: "sgr pixel mouse reports pixels",
      says: "a program that draws pictures knows the exact point of a click",
      after: []
    },
    {
      name: "mode 2027 measures a whole grapheme",
      says: "an emoji of several parts has one width for the program and for mado",
      after: []
    },
    {
      name: "a resize is reported in band",
      says: "a program behind ssh hears of a new size in the stream",
      after: []
    },
    {
      name: "a block selection copies a rectangle",
      says: "a column of a table can be copied",
      after: []
    },
    {
      name: "a hint opens any link without the mouse",
      says: "each link on the screen opens with two keys",
      after: []
    },
    {
      name: "every knob is read by something",
      says: "no setting is parsed and then ignored",
      after: [
        "a user shader runs after the last pass",
        "text below the minimum contrast is lifted"
      ]
    }
  ]
end

@doc """
claims: What the code shows where a page tells it differently. `stands` says whether `text` is in `file`.

    claims[0][:stands] #=> :there
"""
def claims()
  [
    {
      says: "a shader of the user is read by nothing yet, so the shader chain in README.md is a wish",
      file: "src/config.rs",
      text: "The WGSL post-processing chain is Phase 2 and unwired",
      stands: :there
    },
    {
      says: "the contrast floor is derived and then never applied",
      file: "src/config.rs",
      text: "(minimum_contrast_from_fleet) and then never read",
      stands: :there
    },
    {
      says: "the default theme is nord; vellum is one theme among the others",
      file: "src/config.rs",
      text: "const MADO_PRESCRIBED_THEME_NAME: &str = \"nord\";",
      stands: :there
    },
    {
      says: "entering a project switches to its session unless it is turned off",
      file: "src/config.rs",
      text: "c.tear.auto_attach = AutoAttachMode::AutoSwitch;",
      stands: :there
    },
    {
      says: "the terminal has no visual mode; the vim modes are those of the picker",
      file: "src/keybind.rs",
      text: "Visual",
      stands: :gone
    },
    {
      says: "the features of a font reach the shaper",
      file: "src/render.rs",
      text: "self.set_font_features(&config.font.features)",
      stands: :there
    },
    {
      says: "one overlay at a time has the keys and is drawn, and one value says which",
      file: "src/render.rs",
      text: "overlay_focus: Arc<Mutex<crate::ux::modes::Overlay>>",
      stands: :there
    },
    {
      says: "there is a spring, and only the picker moves on it",
      file: "src/picker/spring.rs",
      text: "pub struct SpringParams",
      stands: :there
    },
    {
      says: "the quick terminal is moved by the system, so it cannot be turned round",
      file: "src/platform.rs",
      text: "window.setFrame_display_animate(rect, true, animate);",
      stands: :there
    },
    {
      says: "the terminal is not in the library, so no fuzzer outside the program can feed it",
      file: "src/lib.rs",
      text: "pub mod terminal",
      stands: :gone
    },
    {
      says: "mado tells its name and version when a program asks",
      file: "src/terminal.rs",
      text: "fn xtversion_reply_names_mado_and_its_version",
      stands: :there
    }
  ]
end

@doc """
standings: How far a page can be believed.

    standings[:stale] #=> "⚠️ parts are wrong: believe the code"
"""
def standings()
  {
    current: "✅ agrees with the code where it was checked",
    stale: "⚠️ parts are wrong: believe the code",
    historical: "📜 true on its date, kept for the why"
  }
end

@doc """
chapters: Every page of mado, with its standing and what it holds. A page nobody listed turns the check red.

    chapters["docs/PANELS.md"][0] #=> :current
"""
def chapters()
  {
    "README.md" => [
      :stale,
      "What mado is and how to run it. Wrong in the code's eyes: shaders, the default theme, auto attach, the version"
    ],
    "CLAUDE.md" => [
      :current,
      "How to work here. The long lists of targets are wishes; what is owed is in this spec"
    ],
    "docs/BLUE-WORLD.md" => [
      :current,
      "mado.b and the vigies: words, order, budget, faults"
    ],
    "docs/COMPETITIVE.md" => [
      :historical,
      "Research on other terminals, June 2026, with rows closed later"
    ],
    "docs/DESIGN.md" => [
      :stale,
      "The theory of mado. The overlay debt it names is paid, and its ledger still shows it open"
    ],
    "docs/GAP-ANALYSIS.md" => [
      :historical,
      "The audit of 2026-05-31. Many of its gaps are closed"
    ],
    "docs/GLASS.md" => [
      :current,
      "The translucent window: shape, rim, band, frost"
    ],
    "docs/GRID-THREADING-CONTRACT.md" => [
      :current,
      "The damage types that wait for a render thread. Nothing uses them, as it says"
    ],
    "docs/INSIDE.md" => [:current, "How a new build is tried in a pane"],
    "docs/INTEGRATION-TESTING.md" => [
      :current,
      "The layers of the integration tests, with what is not built yet"
    ],
    "docs/JANITORS.md" => [
      :current,
      "What watches the board and the sessions, in shadow first"
    ],
    "docs/MACRO-TEST-PLAN.md" => [
      :historical,
      "A plan for macros and tests, 2026-05-31"
    ],
    "docs/MACRO-VOCABULARY.md" => [
      :historical,
      "Which shapes are worth a macro and which are not, July 2026"
    ],
    "docs/MADO-FOR-CLAUDE-CODE.md" => [
      :historical,
      "A design for an agent in the terminal. No part of it is in the code"
    ],
    "docs/MOTION.md" => [
      :stale,
      "Motion as data. It says there is no spring; the picker has one"
    ],
    "docs/NOTIFICATIONS.md" => [
      :current,
      "Who is told what, and when. Some of its switches are unused settings"
    ],
    "docs/PANELS.md" => [
      :current,
      "The panels: document, staleness, where they stand and the room they take"
    ],
    "docs/PICKER.md" => [:current, "The Ctrl-S picker: modes, keys, flows"],
    "docs/PREWARM.md" => [
      :current,
      "A session that is ready when it opens. The first part is built, the rest is a wish"
    ],
    "docs/REMEDIATION-PLAN.md" => [:historical, "The plan of 2026-05-31"],
    "docs/RESPONSIVE-GUI.md" => [
      :stale,
      "Cards that fit the window. Two small parts are built, the widget library is not"
    ],
    "docs/ROADMAP.md" => [
      :historical,
      "The plan and the numbers of 2026-10-24. The living plan is roadmap/"
    ],
    "docs/SAFRA.md" => [
      :stale,
      "Tracked signals on the board. The first part is built; it says vigies run it, and the suggestion engine does"
    ],
    "docs/SIBLING-PINS.md" => [
      :current,
      "How to move the pin of a sibling. The revisions it names are old"
    ],
    "docs/SUGGESTION-STREAM.md" => [
      :current,
      "Where the rows of the board come from"
    ],
    "docs/UNREPRESENTABILITY-VERIFICATION.md" => [
      :current,
      "The ledger of mistakes that can no longer be made. Each test it names exists"
    ]
  }
end
