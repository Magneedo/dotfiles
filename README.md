# dotfiles

bren's configuration for an Artix Linux (runit) laptop running
[dwl](https://github.com/Magneedo/brendwl) on Wayland. The files are plain
copies of the live ones, laid out the way they sit on disk: no symlinks and no
dotfile manager.

## Install

[brenOS](https://github.com/Magneedo/brenOS) installs everything on a fresh
Artix system. To take single files, copy them:

```sh
git clone https://github.com/Magneedo/dotfiles ~/Projects/dotfiles
cp ~/Projects/dotfiles/home/.config/foot/foot.ini ~/.config/foot/
```

`statusd`, `mcp-lazy` and the emoji picker's list are built, for which you need
Rust and Python:

```sh
cd ~/Projects/dotfiles
cargo install --locked --no-track --force --path . --root ~/.local
python3 scripts/characters.py
```

Many files assume the user `bren` and the path `~/Projects/dotfiles`; brenOS
renames them for another user.

## Layout

| Path | What it holds |
| --- | --- |
| `home/` | Mirrors `~`: shell profile, `.config/` (foot, tofi, mako, lf, mpv, swaylock, btop, OBS) and the scripts in `.local/bin` |
| `etc/` | Mirrors `/etc`: doas, nftables, sysctl, cron, runit services, pacman hook |
| `usr/` | Mirrors `/usr/local`: backup, snapshot, network and power helpers that run as root |
| `src/` | `statusd` and `mcp-lazy`, in Rust |
| `scripts/` | Emoji list, and one-time setup of the backup drive |
| `tests/` | Tests for the power-profile and weekly-snapshot helpers, and for `mcp-lazy` (`cargo test`) |
| `docs/` | [This machine](docs/machine.md): disk, services, power profiles, backups, why Rust |

## Programs in `~/.local/bin`

| Program | What it does |
| --- | --- |
| `dwl-session`, `dwl-autostart` | Start dwl at login, then the bar, notifications, wallpaper and status |
| `statusd` | Status text for the bar, with click and scroll actions |
| `bar-panel` | Calendar and notification history cards for the bar's clock |
| `tofi-power`, `tofi-power-profile`, `tofi-net`, `tofi-audio`, `tofi-emoji`, `tofi-rank` | Menus: power, power profile, network, audio output, emoji and symbols, and launcher history ranking |
| `screenshots`, `bluefilter`, `fetch` | Region screenshot to file and clipboard, blue light filter, system summary |
| `tv` | Pick a channel, movie or episode in fzf and play it in mpv |
| `windows` | Start the Windows VM in QEMU and open it over RDP once the guest answers |
| `dotfiles-drift` | List live files that differ from their copy here |
| `bitwarden`, `brave`, `freerdp`, `t3-code`, `transmission` | App launcher links and wrappers |
| `brenbots`, `agentdesk`, `agent-notify`, `mcp-lazy`, `mailbox`, `no-agent-files`, `no-ai-attribution` | Tools for the coding agents: their tmux popup, a headless desktop for them, notifications, on-demand MCP servers, mail over SSH, and commit hooks |

## Keeping it current

Change a live file that has a copy here and update the copy too.
`dotfiles-drift` lists the files that differ or are missing and exits 1 if
there are any.

## Look

Colors and font follow stock dwl: `#222222` background, `#444444` lines,
`#005577` accent, `#eeeeee` text, `#bbbbbb` muted text, Noto Sans Mono 14.

## Related

- [brendwl](https://github.com/Magneedo/brendwl): the compositor.
- [brendwlb](https://github.com/Magneedo/brendwlb): the bar.
- [brenOS](https://github.com/Magneedo/brenOS): the installer.

## License

MIT: see [LICENSE](LICENSE).
