# teer in a status line

`teer status` prints one line when items wait for you, and nothing when
none waits:

```
3 · 1 close · 1 fixed
```

- `3`: the items whose turn is yours. This number is always first.
- `1 close`: how many of them have a unit that needs a close look.
- `1 fixed`: how many of them are a fix that an agent sent back.

A part with the number 0 is left out. The order of the parts does not change.

`teer status` starts no server. With no server it reads `inbox.json`. One
run takes about 25 ms (release build, macOS, median of 30 runs, with and
without a server; an empty program takes 7 ms on the same machine).

| File | Where it shows | Tried by hand |
| --- | --- | --- |
| `tmux.conf` | tmux `status-right`, every 5 seconds | no (tmux was not installed) |
| `starship.toml` | a starship custom module | yes, starship 1.26 |
| `teer.zsh` | the zsh right prompt | yes, zsh 5.9 |
| `lualine.lua` | a lualine component for Neovim | the function yes (Neovim 0.12), inside lualine no |

The zsh and starship snippets run `teer status` before each prompt. The
lualine component uses `require('teer').status()` when the teer plugin is
there. Without the plugin it runs `teer status` in the background every 5
seconds.

## The notification

The server shows one desktop notification when a turn comes to you:
`osascript` on macOS, `notify-send` on Linux. Without that program there
is none. Set `TEER_NO_NOTIFY=1` in the environment that starts the server
to turn the notification off.
