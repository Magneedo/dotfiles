# This machine

Framework 13 (1240P) with Artix Linux, runit, seatd and dwl on Wayland.
[brenOS](https://github.com/Magneedo/brenOS) lists its packages and services.

## Disk and boot

- The `Artix` EFI entry starts the kernel directly: `\vmlinuz-linux` with
  `\intel-ucode.img` and Booster's `\booster-linux.img`.
- Btrfs: `@` at `/`, home included, and `@snapshots` at `/.snapshots`, both with
  `noatime,compress=zstd:1,ssd,discard=async,space_cache=v2,commit=30`. `/boot`
  is FAT, `/tmp` is in memory (`size=50%,nr_inodes=1m`).
- A swap partition (`discard=once,pri=100`) also holds hibernation, through
  `resume=UUID=…`. `hibernate` locks the screen first and restores the power
  profile afterwards.

## Services

Runit's definitions are in `/etc/runit/sv`; a link in
`/etc/runit/runsvdir/default` enables one. These differ from the packages':
tty1 logs bren in, dhcpcd stays in the foreground (`-B -q -w`), wpa_supplicant
uses the network that `net` chose, and seatd is ready once its socket is. A
package upgrade may replace them; `dotfiles-drift` shows it.

BusyBox `crond` checks for a due snapshot every hour and logs to
`/var/log/cron`. After each transaction a pacman hook cuts the package cache to
two versions of installed packages and none of removed ones.

## Power profiles

`Mod+Shift+Escape` (`tofi-power-profile`) picks one. Plugging in selects
`normal`, unplugging `battery-saver`, also at boot; a choice by hand lasts until
then, through suspend and hibernation.

| Profile | Energy preference | Turbo | HWP boost | Wi-Fi saving |
| --- | --- | --- | --- | --- |
| `battery-saver` | `power` | off | off | on |
| `normal` | `balance_performance` | on | on | off |
| `performance` | `performance` | on | on | off |

`power-profile status` reads the CPU's settings, and says `custom` if they fit
none. Four rules in `/etc/doas.conf` let bren switch without a password.

## Emoji and symbols

``Mod+` `` (`tofi-emoji`) types the choice into the focused app and copies it.
Search takes whole words in any order: names and keywords such as `smile`,
`delta` or `root`. `scripts/characters.py` makes the list from Unicode 17 and
CLDR 48, without what the installed Noto fonts can't draw. Run it again after a
font change.

## Snapshots and backups

- `weekly-snapshot` (hourly, by cron) keeps four weekly read-only snapshots in
  `/.snapshots/weekly`, each with a copy of `/boot`. It waits while pacman is
  busy or under 20 GiB are free. If it is killed midway,
  `/var/lib/pacman/db.lck` can stay: make sure pacman isn't running, then
  remove it.
- `backup` takes one by hand in `/.snapshots/manual`; delete it with
  `doas btrfs subvolume delete /.snapshots/manual/NAME`.
- `backupexternal` saves home, `/etc`, `/usr/local` and `/root` to the USB drive
  labelled `brenbackup` with restic, encrypted with `/etc/usb-backup/password`
  (also in Bitwarden). It leaves out `.cache`, Steam and folders with a
  `CACHEDIR.TAG`, keeps 7 daily, 4 weekly and 12 monthly backups, and reads back
  a random 5%. Shut down VMs first. `~/VM` may be the subvolume `@vm` with its
  own line in fstab: it is saved too. It stops if `~/VM` is empty or not mounted,
  and if it finds a nested subvolume, which a snapshot would miss.
  `doas scripts/install-usb-backup /dev/sdX` prepares a drive and erases it.

A file comes back by copying it from a snapshot's `home/bren/`. For the whole
system, start a live system, keep the current `@` under another name, make a
writable snapshot of the good one as `@` and copy its `boot/` to the EFI
partition. That also takes home back.

From the drive, holding the lock so that no backup runs meanwhile:

```sh
doas flock /run/backupexternal.lock sh
mount /dev/disk/by-label/brenbackup /mnt
export RESTIC_REPOSITORY=/mnt/restic RESTIC_PASSWORD_FILE=/etc/usb-backup/password
restic snapshots
restic restore latest --target /home/bren/restore --include /home/bren/Vault
umount /mnt
exit
```

On another machine, restic asks for the password.

## Monthly check

On AC power, in a terminal that stays open, without suspending:

```sh
doas btrfs scrub start -B --limit 256M /    # `resume` continues a broken-off one
doas btrfs device stats /
doas smartctl -a /dev/nvme0n1
```

File data has one copy, so a scrub finds damage it can't repair: save what
matters before anything else. In September 2026 the drive had no media errors,
100% spare, 1% used and 350 unsafe shutdowns.

## statusd and mcp-lazy

Both were scripts, and were measured in C and Rust before choosing:

| | Script | C | Rust |
| --- | --- | --- | --- |
| `statusd`: processes, memory | 16, 4.8 MB | 1, 0.2 MB | 1, 0.5 MB |
| CPU in 55 s | 270–320 ms | 9 ms | 9 ms |
| `mcp-lazy`: first answer | 27–32 ms | 0.8 ms | 1.0 ms |
| memory | 7.6 MB | 0.2 MB | 0.6 MB |
| CPU per call | 30–41 µs | 7.5 µs | 8.2 µs |

C saves 0.3 MB each, which nobody notices. Rust checks memory accesses, and
`mcp-lazy` reads text from web pages.
