# Sashlight

[![CI](https://github.com/davidhfrankelcodes/sashlight/actions/workflows/ci.yml/badge.svg)](https://github.com/davidhfrankelcodes/sashlight/actions/workflows/ci.yml)

A Linux terminal emulator that works like Windows Terminal: a layered
`settings.json`, a settings tab that edits it, profiles, tabs, panes and a
command palette. Written in Rust. Independent, and not affiliated with Microsoft.

![Tabs and split panes](docs/panes.png)

![The settings tab](docs/settings.png)

## Install

Download the archive for your machine from
[Releases](https://github.com/davidhfrankelcodes/sashlight/releases) and unpack it over `~/.local`:

    tar xzf sashlight-*-linux-*.tar.gz --strip-components=1 -C ~/.local

Release builds need glibc 2.39 or newer. To build it yourself with a current stable Rust:

    ./install.sh      # builds, then installs to ~/.local

## Settings

`~/.config/sashlight/settings.json` is created on first run with a profile for each
shell found in `/etc/shells`. It uses Windows Terminal's names and structure, so
schemes, actions and most profile settings can be pasted across. Comments are fine,
and the settings tab keeps them when it saves. Changes apply when the file is saved.

- `ctrl+,` opens the settings tab
- `ctrl+shift+,` opens `settings.json`
- `ctrl+alt+,` opens the built-in defaults, which list every key binding

Values are looked up in the profile, then `profiles.defaults`, then the built-ins.

## Keys to know

| Keys | |
|---|---|
| `ctrl+shift+p` | Command palette (delete the `>` for a command line) |
| `ctrl+shift+t`, `ctrl+shift+1`..`9` | New tab, new tab with a given profile |
| `ctrl+shift+space` | New tab menu. Hold alt for a pane, shift for a window |
| `alt+shift+plus`, `alt+shift+minus` | Split right, split down |
| `alt+arrows`, `alt+shift+arrows` | Move between panes, resize them |
| `ctrl+shift+w` | Close pane |
| `ctrl+shift+f`, `ctrl+shift+m` | Find, mark mode |
| `ctrl+c`, `ctrl+shift+c`, `ctrl+shift+v` | Copy (`ctrl+c` only with a selection), paste |

`ctrl+v` is left to programs, since vim and shells use it. To paste with it as Windows
Terminal does, add `{ "keys": "ctrl+v", "id": "Terminal.PasteFromClipboard" }` to `keybindings`.

## Snippets

Snippets are commands you keep to run again: every `sendInput` action in your settings. Save one by
selecting text and choosing "Save as snippet" from its menu, or from a shell:

    sashlight x-save -n "Disk use" -k ctrl+alt+d -- du -sh .

One saved that way is typed but not run.

"Open snippets pane" in the command palette lists them beside your terminal, and "Run snippet..." in a
menu. Neither has a key binding until you give it one. A snippet that ends in ↵ runs at once. The others
are only typed, so you can finish them. In `settings.json`, `\r` is the enter key:

```json
"actions": [
    { "name": "Git", "commands": [
        { "name": "Status", "command": { "action": "sendInput", "input": "git status\r" } },
        { "name": "Commit", "command": { "action": "sendInput", "input": "git commit -m " } } ] }
]
```

A project can bring its own in a `.wt.json`, as in Windows Terminal. They are listed while you are in its folder or below:

```json
{ "snippets": [ { "name": "Build", "input": "make\r", "description": "Build everything" } ] }
```

## Moving tabs between windows

Drag a tab onto another Sashlight window, or drop it anywhere else to give it a window of its own.
Its programs keep running, and its panes and scrollback come along. "Move tab to new window" in the
tab's menu does the same, as does the `moveTab` action with a `window`: `"new"`, a name or an id.

Both windows have to run the same version of Sashlight. The settings tab can't be moved.

## Picking up where you left off

`"firstWindowPreference"` (*When Sashlight starts* in the settings) decides what Sashlight opens when none of its windows are open:

- `"defaultProfile"`: a new tab. This is the default.
- `"persistedWindowLayout"`: the windows from last time, with their tabs and panes in the same directories.
- `"persistedLayoutAndContent"`: the same, with the text they showed. Programs are started afresh below it.

The text is saved when the window closes, and about once a minute while it changes in case it never
gets to. It is kept in `~/.local/state/sashlight/`, unencrypted but readable only by you, up to
10,000 lines of history per pane. Choosing another option deletes it.

The windows from last time are the last one you closed, any closed within ten seconds before it (so
logging out keeps them all), and any that were killed.

On Hyprland with a Lua config, the window you open stays where you opened it, and the others go back
to the workspaces they were on. A workspace that isn't there anymore is made again on the monitor it
was on, whichever port that is plugged into now. Elsewhere, your compositor decides where they appear.

## Command line

Same shape as `wt`:

    sashlight -w 0 new-tab -p Bash -d ~/src \; split-pane -V -s 0.3 htop

`sashlight --help` has the full list.

## As the default terminal

Many desktops and launchers start programs that need a terminal with
[xdg-terminal-exec](https://github.com/Vladimir-csp/xdg-terminal-exec). To have it use Sashlight, put
this on the first line of `~/.config/xdg-terminals.list`:

    sashlight.desktop

Others have a setting for it, or use `$TERMINAL`. What they need is `-e`, as in most terminals:

    sashlight --title Monitor -e htop -d 5

That opens a window for this command alone, which closes when it ends (`--hold` keeps it open). These
windows aren't restored later, and new tabs don't go there. `--app-id` sets what window rules see.

## Quake mode

`sashlight --quake` drops a terminal down over the top half of the screen you're on, and hides it
again the next time. Bind it to a key in your desktop's settings. In Hyprland's `hyprland.lua`:

```lua
hl.bind("SUPER + F12", hl.dsp.exec_cmd("sashlight --quake"))
```

It is a window named `_quake`, so `sashlight -w _quake nt htop` opens a tab in it. New tabs only go
there when you ask by name. Set `autoHideWindow` to hide it when it loses focus.

In GNOME, add it under Settings → Keyboard → View and Customize Shortcuts → Custom Shortcuts. In KDE
Plasma, it's System Settings → Keyboard → Shortcuts → Add New → Command or Script.

Hyprland needs its Lua config for this. On other Wayland desktops this one window goes through
XWayland, which lets it place itself, and it always opens on the first monitor. Tested on
GNOME 51 and KDE Plasma 6.

## Tray icon

Set `alwaysShowNotificationIcon` for an icon in the tray, one for all windows. Clicking it goes to the
window you used last, and its menu lists them all. Your desktop needs a tray that supports
StatusNotifierItem, as most do; GNOME needs an extension.

With `minimizeToNotificationArea`, minimizing a window hides it until you choose it from the icon.
Hiding needs Hyprland with a Lua config. Tiling compositors don't show the minimize button unless you
set `windowButtons` to `always`. On other desktops windows are minimized as usual. In GNOME, clicking
the icon opens its menu.

## Shell integration

Prompt marks, "select command output" and pass/fail ticks on the scrollbar need the
shell to say where prompts are (OSC 133). For bash:

```bash
if [ "$TERM_PROGRAM" = sashlight ]; then
  __sashlight_prompt() { local e=$?; printf '\e]133;D;%s\a\e]7;file://%s%s\a' "$e" "$HOSTNAME" "$PWD"; return $e; }
  PROMPT_COMMAND="__sashlight_prompt${PROMPT_COMMAND:+;$PROMPT_COMMAND}"
  PS1='\[\e]133;A\a\]'$PS1'\[\e]133;B\a\]'
  PS0='\e]133;C\a'$PS0
fi
```

Starship rebuilds `PS1` before every prompt, so with it these `PS1` marks are lost and
Sashlight falls back to marking the line where you press Enter only if no OSC 133 arrives at all.
Leave the snippet out in that case.

## Images

Programs can show images in the terminal as sixels. With ImageMagick, for example:

    magick photo.jpg -resize 800x sixel:-

Images scroll with the text and grow and shrink with the font. They move along with a tab, but they
aren't saved: when a window comes back with its text, there is empty space where they were.

## Not the same as Windows Terminal

Missing so far: `globalSummon` for windows other than the quake one, custom pixel shaders,
suggestions other than snippets, JSON fragment extensions, and `experimental.colorSelection`.

Different on Linux: blur behind a translucent window comes from your compositor;
Wayland doesn't let a window place itself or, outside of the compositor's own menus, stay on top; each window is its own process.

## Development

    cargo run
    cargo test                                   # includes headless UI tests
    SASHLIGHT_SHOTS=/some/dir cargo test ui_tests # also saves a screenshot from each

The UI tests render through Vulkan. Without a GPU, install a software driver
(`mesa-vulkan-drivers` on Ubuntu, `vulkan-swrast` on Arch). CI runs `cargo fmt --check`,
`cargo clippy` with warnings as errors, the tests, and `cargo deny` on every pull request.

To release, set `version` in `Cargo.toml`, run `cargo check` to update `Cargo.lock`, commit,
then push a matching tag such as `v0.4.0`. GitHub Actions tests, builds and publishes it.

## License

[MIT](LICENSE). The built-in settings and color schemes are partly from
[Windows Terminal](https://github.com/microsoft/terminal), also MIT ([notice](licenses/windows-terminal.txt)).
Release downloads list the licenses of everything built in, in `share/doc/sashlight/THIRD-PARTY-LICENSES.txt`;
`licenses/collect.py` makes that file.
