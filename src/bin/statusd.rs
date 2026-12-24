//! Status text for dwlb: battery, brightness, volume, network and clock, with
//! click and scroll actions. It sleeps until the kernel or the sound server
//! reports a change or the minute turns, and starts no other programs.
use rustix::event::{PollFd, PollFlags, poll};
use rustix::fd::OwnedFd;
use rustix::io::Errno;
use rustix::net::{AddressFamily, SocketFlags, SocketType, bind, netlink, socket_with};
use rustix::time::{
    ClockId, Itimerspec, TimerfdClockId, TimerfdFlags, TimerfdTimerFlags, Timespec, clock_gettime,
    timerfd_create, timerfd_settime,
};
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Instant;
use std::{env, fs, process};

macro_rules! sink {
    () => {
        "@DEFAULT_AUDIO_SINK@"
    };
}

/// The files in `dir`, sorted.
fn list(dir: impl AsRef<Path>) -> Vec<PathBuf> {
    let mut paths: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|file| file.path())
        .collect();
    paths.sort();
    paths
}

/// The first line of `dir`/`name`, empty if it can't be read.
fn get(dir: &Path, name: &str) -> String {
    let text = fs::read_to_string(dir.join(name)).unwrap_or_default();
    text.lines().next().unwrap_or_default().into()
}

fn battery() -> Option<String> {
    list("/sys/class/power_supply")
        .iter()
        .filter(|supply| get(supply, "type") == "Battery")
        .map(|supply| get(supply, "capacity"))
        .find(|capacity| !capacity.is_empty())
        .map(|capacity| capacity + "%")
}

fn brightness() -> Option<String> {
    let screens = list("/sys/class/backlight");
    let number = |name| get(screens.first()?, name).parse::<u64>().ok();
    let now = number("actual_brightness")
        .or_else(|| number("brightness"))
        .unwrap_or(0);
    Some(format!(
        "{}%",
        (now * 100).checked_div(number("max_brightness")?)?
    ))
}

/// Airplane mode, or what the IPv4 default route with the lowest metric uses.
fn network() -> String {
    let off: Vec<_> = list("/sys/class/rfkill")
        .iter()
        .filter(|radio| get(radio, "soft") == "1")
        .map(|radio| get(radio, "type"))
        .collect();
    if off.iter().any(|radio| radio == "all")
        || ["wlan", "bluetooth"]
            .iter()
            .all(|kind| off.iter().any(|radio| radio == kind))
    {
        return "✈".into();
    }
    let routes = fs::read_to_string("/proc/net/route").unwrap_or_default();
    let via = routes
        .lines()
        .filter_map(|line| {
            let field: Vec<_> = line.split_whitespace().collect();
            let default = field.get(1) == Some(&"00000000") && field.get(7) == Some(&"00000000");
            Some((
                field.get(6).filter(|_| default)?.parse::<u32>().ok()?,
                field[0],
            ))
        })
        .filter(|(_, name)| *name != "*") // unreachable
        .min_by_key(|(metric, _)| *metric);
    match via {
        None => "off".into(),
        Some((_, name)) if name.starts_with("eth") || name.starts_with("en") => "eth".into(),
        Some((_, name)) if name.starts_with("wl") => "wifi".into(),
        // dwlb reads ^ as the start of a command; ^^ prints one.
        Some((_, name)) => name.replace('^', "^^"),
    }
}

// The sound server speaks PulseAudio's native protocol: a 20-byte header, then
// tagged values, all big-endian. These four requests are all it takes.
const ERROR: u32 = 0;
const REPLY: u32 = 2;
const AUTH: u32 = 8;
const NAME: u32 = 9;
const SINK_INFO: u32 = 21;
const SUBSCRIBE: u32 = 35;
const EVENT: u32 = 66;

struct Sound(UnixStream);

impl Sound {
    fn connect(path: &Path) -> io::Result<Self> {
        let mut sound = Self(UnixStream::connect(path)?);
        // Version 13 and a blank 256-byte cookie.
        sound.ask(
            AUTH,
            &[b"L\0\0\0\x0dx\0\0\x01\0".as_slice(), &[0; 256]].concat(),
        )?;
        sound.ask(NAME, b"PN")?;
        Ok(sound)
    }

    fn ask(&mut self, command: u32, args: &[u8]) -> io::Result<()> {
        let mut packet = Vec::with_capacity(512);
        packet.extend((10 + args.len() as u32).to_be_bytes());
        packet.extend([255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        for value in [command, command] {
            // The reply repeats the second.
            packet.push(b'L');
            packet.extend(value.to_be_bytes());
        }
        packet.extend(args);
        self.0.write_all(&packet)
    }

    /// Handle a packet. Returns the volume if it says so.
    fn receive(&mut self) -> io::Result<Option<String>> {
        let mut head = [0; 20];
        self.0.read_exact(&mut head)?;
        let mut packet = vec![
            0;
            number(&head, 0)
                .filter(|len| (10..16384).contains(len))
                .ok_or(io::ErrorKind::InvalidData)? as usize
        ];
        self.0.read_exact(&mut packet)?;
        let (command, tag) = (number(&packet, 1), number(&packet, 6));
        if (command, tag) == (Some(REPLY), Some(NAME)) {
            self.ask(SUBSCRIBE, b"L\0\0\0\x81")?; // sinks and the server's defaults
        }
        if command == Some(EVENT) || (command, tag) == (Some(REPLY), Some(NAME)) {
            self.ask(SINK_INFO, b"L\xff\xff\xff\xfft@DEFAULT_SINK@\0")?;
        }
        Ok(match (command, tag) {
            (Some(ERROR), Some(SINK_INFO)) => Some("n/a".into()),
            (Some(REPLY), Some(SINK_INFO)) => volume(&packet[10..]),
            _ => None,
        })
    }
}

fn number(packet: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(packet.get(at..at + 4)?.try_into().ok()?))
}

/// The volume in a description of a sink.
fn volume(mut sink: &[u8]) -> Option<String> {
    // Skip the fields before it. Whether it is muted comes next.
    while *sink.first()? != b'v' {
        let len = match sink[0] {
            b'L' => 5,
            b't' => sink.iter().position(|byte| *byte == 0)? + 1,
            b'a' => 7,
            b'm' => 2 + *sink.get(1)? as usize,
            _ => 1,
        };
        sink = sink.get(len..)?;
    }
    let channels = *sink.get(1)? as usize;
    if channels == 0 {
        return None;
    }
    let muted = *sink.get(2 + 4 * channels)? == b'1';
    let level = (number(sink, 2)? as u64 * 100 + 0x8000) / 0x10000;
    Some(if muted {
        "mu".into()
    } else {
        format!("{level}%")
    })
}

/// The time in seconds, and as text in the user's language.
fn clock() -> (i64, String) {
    // Not time(): it lags behind the timer.
    let now = clock_gettime(ClockId::Realtime).tv_sec;
    let mut text = [0u8; 64];
    // SAFETY: the format is a C string, `text` is as long as stated, and with
    // one thread nothing else uses localtime's buffer meanwhile.
    let len = unsafe {
        let format = c"%b %-d, %-I:%M %p".as_ptr();
        libc::strftime(
            text.as_mut_ptr().cast(),
            text.len(),
            format,
            libc::localtime(&now),
        )
    };
    (now, String::from_utf8_lossy(&text[..len]).into())
}

fn watch(protocol: Option<rustix::net::Protocol>, groups: u32) -> io::Result<OwnedFd> {
    let flags = SocketFlags::CLOEXEC | SocketFlags::NONBLOCK;
    let socket = socket_with(AddressFamily::NETLINK, SocketType::RAW, flags, protocol)?;
    bind(&socket, &netlink::SocketAddrNetlink::new(0, groups))?;
    Ok(socket)
}

/// Whether something happened. The messages themselves don't matter.
fn news(fd: &OwnedFd) -> bool {
    let mut any = false;
    while matches!(
        rustix::io::read(fd, &mut [0u8; 8192]),
        Ok(1..) | Err(Errno::NOBUFS | Errno::CANCELED)
    ) {
        any = true;
    }
    any
}

fn main() -> io::Result<()> {
    let Some(runtime) = env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) else {
        process::exit(1)
    };
    // SAFETY: there are no other threads, and the string is a C string.
    unsafe { libc::setlocale(libc::LC_TIME, c"".as_ptr()) };
    let kernel = watch(Some(netlink::KOBJECT_UEVENT), 1)?; // charger, backlight, airplane mode
    // A route also goes, unannounced, with its interface.
    let route = watch(None, (libc::RTMGRP_IPV4_ROUTE | libc::RTMGRP_LINK) as u32)?;
    let timer = timerfd_create(
        TimerfdClockId::Realtime,
        TimerfdFlags::CLOEXEC | TimerfdFlags::NONBLOCK,
    )?;
    let mut sound: Option<Sound> = None;
    let na = || "n/a".to_string();
    let (mut bat, mut bri, mut net, mut vol) = (na(), na(), na(), na());
    let mut last = String::new();
    let mut late: Option<Instant> = None; // since when no bar takes the text
    let (mut changed, mut moved, mut heard) = (true, false, false);
    loop {
        if changed {
            bat = battery().unwrap_or_else(na);
            bri = brightness().unwrap_or_else(na);
            net = network();
        }
        match &mut sound {
            None => sound = Sound::connect(&runtime.join("pulse/native")).ok(),
            Some(server) if heard => match server.receive() {
                Ok(level) => vol = level.unwrap_or(vol),
                Err(_) => (sound, vol) = (None, na()),
            },
            _ => {}
        }

        // Give new text to every bar.
        let (now, date) = clock();
        let text = format!(
            concat!(
                "all status [ ^lm(tofi-power)^rm(tofi-power-profile)bat {}^rm()^lm() | ",
                "^lm(bluefilter menu)^us(brightnessctl -q set 1%+)^ds(brightnessctl -q set 1%-)bri {}^ds()^us()^lm() | ",
                "^lm(wpctl set-mute ",
                sink!(),
                " toggle)^rm(tofi-audio)^us(wpctl set-volume -l 1 ",
                sink!(),
                " 1%+)",
                "^ds(wpctl set-volume ",
                sink!(),
                " 1%-)vol {}^ds()^us()^rm()^lm() | ",
                "^lm(tofi-net)net {}^lm() | ^lm(bar-panel calendar)^rm(bar-panel history){}^rm()^lm() ]"
            ),
            bat, bri, vol, net, date
        );
        if text != last {
            late.get_or_insert_with(Instant::now);
            for bar in list(runtime.join("dwlb")) {
                if bar
                    .file_name()
                    .is_some_and(|name| name.as_encoded_bytes().starts_with(b"dwlb-"))
                    && UnixStream::connect(bar)
                        .and_then(|mut bar| bar.write_all(text.as_bytes()))
                        .is_ok()
                {
                    last.clone_from(&text);
                    late = None;
                }
            }
        }

        // Look again at the next minute, or sooner if the clock is set. After a
        // route changes, and while the bar starts (for 5 s), 0.1 s; while the
        // sound server is away, 1.1 s.
        let soon = moved || late.is_some_and(|since| since.elapsed().as_secs() < 5);
        let (flags, tv_sec, tv_nsec) = if soon || sound.is_none() {
            (TimerfdTimerFlags::empty(), !soon as i64, 100_000_000)
        } else {
            (
                TimerfdTimerFlags::ABSTIME | TimerfdTimerFlags::CANCEL_ON_SET,
                now - now % 60 + 60,
                0,
            )
        };
        let once = Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let next = Itimerspec {
            it_interval: once,
            it_value: Timespec { tv_sec, tv_nsec },
        };
        if timerfd_settime(&timer, flags, &next).is_err() {
            changed = true; // the clock was just set
            continue;
        }

        let mut fds = vec![
            PollFd::new(&kernel, PollFlags::IN),
            PollFd::new(&route, PollFlags::IN),
            PollFd::new(&timer, PollFlags::IN),
        ];
        fds.extend(
            sound
                .as_ref()
                .map(|server| PollFd::new(&server.0, PollFlags::IN)),
        );
        let _ = poll(&mut fds, None);
        heard = fds.get(3).is_some_and(|fd| !fd.revents().is_empty());
        changed = news(&kernel) | news(&timer);
        // The kernel announces that a route goes before it is gone.
        moved = news(&route) || (moved && !changed);
    }
}
