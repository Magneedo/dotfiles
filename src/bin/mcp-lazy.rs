//! mcp-lazy [--stop-after TOOL] CMD [ARG...]: run the stdio MCP server CMD only
//! while it is used. It starts at the first tool call and, with --stop-after,
//! stops once a call to TOOL returns and nothing else is pending. Meanwhile
//! initialize and tools/list are answered from the server's answers last time,
//! kept in ~/.cache/mcp-lazy and keyed on CMD and the client's initialize
//! parameters: the tool list must not depend on anything else (environment).
//!
//! Messages are lines of JSON, passed on as they came.
use rustix::buffer::spare_capacity;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fd::{AsFd, OwnedFd};
use rustix::io::{Errno, ioctl_fionbio, write};
use rustix::process::{
    Pid, PidfdFlags, Signal, WaitOptions, kill_process_group, pidfd_open, setsid, wait,
};
use serde_json::{Value, value::RawValue};
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::os::unix::process::CommandExt;
use std::process::{ChildStdin, ChildStdout, Command, ExitCode, Stdio, exit, id};
use std::time::{Duration, Instant};
use std::{env, fs, mem, path::PathBuf};

const SECOND: Timespec = Timespec {
    tv_sec: 1,
    tv_nsec: 0,
};
const EXITED: &[u8] = br#"{"code": -32603, "message": "The MCP server exited."}"#;
const FAILED: &[u8] = br#"{"code": -32603, "message": "The MCP server failed to start."}"#;
const TOO_LATE: &[u8] =
    br#"{"code": -32603, "message": "The MCP server did not start within 30 s."}"#;
const UNKNOWN: &[u8] = br#"{"code": -32601, "message": "Method not found"}"#;

/// The fields of a JSON object as raw text.
struct Object<'a>(BTreeMap<String, &'a RawValue>);

impl<'a> Object<'a> {
    fn new(json: &'a [u8]) -> Option<Self> {
        serde_json::from_slice(json).ok().map(Self)
    }

    /// None if it is missing or null.
    fn get(&self, key: &str) -> Option<&'a [u8]> {
        self.0
            .get(key)
            .map(|value| value.get().as_bytes())
            .filter(|value| value != b"null")
    }

    fn object(&self, key: &str) -> Option<Self> {
        Self::new(self.get(key)?)
    }

    fn string(&self, key: &str) -> Option<String> {
        serde_json::from_slice(self.get(key)?).ok()
    }
}

/// Whether two ids are the same, however they are written.
fn same(a: &[u8], b: &[u8]) -> bool {
    let value = |id| serde_json::from_slice::<Value>(id).ok();
    a == b || value(a).is_some_and(|a| Some(a) == value(b))
}

/// The line, whose id is `old`, with another id.
fn with_id(line: &[u8], old: &[u8], id: &[u8]) -> Vec<u8> {
    let old = line.subslice_range(old).unwrap();
    [&line[..old.start], id, &line[old.end..]].concat()
}

/// Write to the client.
fn tell(line: &[u8]) {
    let _ = io::stdout().write_all(line);
}

fn answer(id: Option<&[u8]>, kind: &str, value: &[u8]) {
    if let Some(id) = id {
        tell(
            &[
                br#"{"jsonrpc": "2.0", "id": "#,
                id,
                b", \"",
                kind.as_bytes(),
                b"\": ",
                value,
                b"}\n",
            ]
            .concat(),
        );
    }
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Starting,
    Ready,
    /// Stops once the pending requests are over, unless a tool is called.
    Leaving,
}

struct Server {
    state: State,
    pid: Pid,
    /// Readable once it has exited.
    exited: OwnedFd,
    /// None once it is to end.
    input: Option<ChildStdin>,
    output: ChildStdout,
    /// When it started, or its input was closed.
    since: Instant,
    /// What it has yet to take in: waiting for it could be mutual.
    unsent: Vec<u8>,
    /// A line it hasn't finished.
    partial: Vec<u8>,
    /// Its answers to initialize and tools/list, so far.
    answers: Vec<u8>,
}

impl Server {
    /// Write what it takes without waiting.
    fn send(&mut self, line: &[u8]) {
        self.unsent.extend(line);
        while let (Some(input), false) = (&self.input, self.unsent.is_empty()) {
            match write(input, &self.unsent) {
                Ok(len) => drop(self.unsent.drain(..len)),
                Err(Errno::INTR) => continue,
                Err(Errno::AGAIN) => break,
                Err(_) => self.unsent.clear(), // it is exiting
            }
        }
    }

    fn close(&mut self) {
        if self.input.take().is_some() {
            self.since = Instant::now();
        }
    }

    /// Read what it still says until it exits. After 5 and 10 s, make it.
    fn end(self) {
        let mut output = Some(&self.output);
        for (seconds, signal) in [(5, Signal::TERM), (10, Signal::KILL)] {
            while self.since.elapsed().as_secs() < seconds {
                let mut fds = vec![PollFd::new(&self.exited, PollFlags::IN)];
                fds.extend(output.map(|output| PollFd::new(output, PollFlags::IN)));
                let _ = poll(&mut fds, Some(&SECOND));
                if !fds[0].revents().is_empty() {
                    return;
                }
                if fds.get(1).is_some_and(|fd| !fd.revents().is_empty())
                    && receive(&self.output, &mut Vec::new()).is_none()
                {
                    output = None;
                }
            }
            let _ = kill_process_group(self.pid, signal);
        }
    }
}

/// A request the server has yet to answer.
struct Request {
    id: Vec<u8>,
    stops: bool,
}

#[derive(Default)]
struct Proxy {
    command: Vec<String>,
    stop_tool: Option<String>,
    server: Option<Server>,
    /// How many servers there have been.
    run: u32,
    /// The client's initialize parameters.
    init: Option<Vec<u8>>,
    cache: PathBuf,
    answers: Vec<u8>,
    pending: Vec<Request>,
    /// Messages for once the server is ready.
    held: Vec<Vec<u8>>,
}

impl Proxy {
    fn state(&self) -> Option<State> {
        self.server.as_ref().map(|server| server.state)
    }

    fn stops(&self, call: &Object) -> bool {
        let tool = || call.object("params")?.string("name");
        self.stop_tool.is_some()
            && call.string("method").as_deref() == Some("tools/call")
            && tool() == self.stop_tool
    }

    fn start(&mut self) {
        let mut command = Command::new(&self.command[0]);
        command
            .args(&self.command[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        // SAFETY: setsid is a plain system call, fine between fork and exec.
        unsafe { command.pre_exec(|| Ok(setsid().map(drop)?)) };
        self.run += 1;
        match command.spawn().and_then(|child| {
            Ok((
                pidfd_open(Pid::from_child(&child), PidfdFlags::empty())?,
                child,
            ))
        }) {
            Ok((exited, mut child)) => {
                let input = child.stdin.take();
                let _ = input.as_ref().map(|input| ioctl_fionbio(input, true));
                self.server = Some(Server {
                    state: State::Starting,
                    pid: Pid::from_child(&child),
                    exited,
                    input,
                    output: child.stdout.take().unwrap(),
                    since: Instant::now(),
                    unsent: Vec::new(),
                    partial: Vec::new(),
                    answers: Vec::new(),
                });
                let init = self.init.as_deref().unwrap_or(b"{}");
                self.send(
                    &[
                        br#"{"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": "#,
                        init,
                        b"}\n",
                    ]
                    .concat(),
                );
            }
            Err(error) => {
                eprintln!("{}: {error}", self.command[0]);
                self.refuse(EXITED);
            }
        }
    }

    fn send(&mut self, line: &[u8]) {
        if let Some(server) = &mut self.server {
            server.send(line);
        }
    }

    /// Leave the server to a process that sees it out.
    fn stop(&mut self) {
        let Some(mut server) = self.server.take() else {
            return;
        };
        server.close();
        // SAFETY: this process has one thread.
        if unsafe { libc::fork() } == 0 {
            // Let go of the client's pipes.
            let _ = rustix::stdio::dup2_stdin(io::stderr());
            let _ = rustix::stdio::dup2_stdout(io::stderr());
            server.end();
            exit(0);
        }
    }

    /// Answer all that waits for this server with an error.
    fn fail(&mut self, error: &[u8]) {
        for request in self.pending.drain(..) {
            answer(Some(&request.id), "error", error);
        }
        if let Some(server) = &mut self.server
            && mem::replace(&mut server.state, State::Leaving) == State::Starting
        {
            self.refuse(error);
        }
    }

    fn refuse(&mut self, error: &[u8]) {
        for line in mem::take(&mut self.held) {
            answer(
                Object::new(&line).and_then(|message| message.get("id")),
                "error",
                error,
            );
        }
    }

    /// A request is over. False if there is none with this id.
    fn done(&mut self, id: Option<&[u8]>) -> bool {
        let is = |request: &Request| id.is_some_and(|id| same(&request.id, id));
        let Some(at) = self.pending.iter().position(is) else {
            return false;
        };
        if self.pending.remove(at).stops
            && let Some(server) = &mut self.server
        {
            server.state = State::Leaving;
        }
        true
    }

    /// Find the server's answers last time.
    fn load(&mut self, params: &[u8]) {
        let words = self.command.iter().flat_map(|word| word.bytes().chain([0]));
        let hash = words
            .chain(params.iter().copied())
            .fold(0xcbf29ce484222325u64, |hash, byte| {
                (hash ^ byte as u64).wrapping_mul(0x100000001b3) // FNV-1a
            });
        self.init = Some(params.into());
        self.cache = env::home_dir().unwrap_or_default().join(".cache/mcp-lazy");
        let _ = fs::create_dir_all(&self.cache);
        self.cache.push(format!("{hash:016x}.json"));
        self.answers = fs::read(&self.cache).unwrap_or_default();
        let tools = || {
            Object::new(&self.answers)?
                .object("tools/list")?
                .get("tools")
        };
        if tools().is_none() {
            self.answers.clear();
        }
    }

    fn save(&self) {
        let temporary = self.cache.with_extension(format!("json.{}", id()));
        let _ =
            fs::write(&temporary, &self.answers).and_then(|()| fs::rename(&temporary, &self.cache));
    }

    fn on_client(&mut self, line: &[u8]) {
        let Some(message) = Object::new(line) else {
            return;
        };
        let (id, method, params) = (
            message.get("id"),
            message.string("method"),
            message.get("params"),
        );
        let method = method.as_deref();
        let state = self.state();
        let ready = state == Some(State::Ready)
            || state == Some(State::Leaving) && !self.pending.is_empty();
        let answers =
            |proxy: &Self, method| Some(Object::new(&proxy.answers)?.get(method)?.to_vec());
        let mut result = None;

        if method == Some("initialize") {
            if !ready {
                self.load(params.unwrap_or(b"{}")); // else it was held for these answers
            }
            result = answers(self, "initialize");
        } else if self.init.is_none() {
            return answer(id, "error", UNKNOWN); // a newer client's probe, e.g. server/discover
        } else if method == Some("notifications/initialized") {
            return; // each server gets its own
        } else if method.is_none() {
            // To a request by on_server().
            if let (Some(id), Some(_)) = (id, &self.server) {
                let run = format!("\"{}", self.run);
                match id
                    .strip_prefix(run.as_bytes())
                    .and_then(|id| id.strip_suffix(b"\""))
                {
                    Some([b'\'', old @ ..]) => {
                        self.send(&with_id(line, id, &[b"\"", old, b"\""].concat()))
                    }
                    Some([b' ', old @ ..]) => self.send(&with_id(line, id, old)),
                    _ => {}
                }
            }
            return;
        } else if method == Some("notifications/cancelled")
            && self.done(
                message
                    .object("params")
                    .and_then(|params| params.get("requestId")),
            )
        {
            return self.send(line);
        } else if ready {
            self.send(line);
            if let (Some("tools/call"), Some(server)) = (method, &mut self.server) {
                server.state = State::Ready;
            }
            if let Some(id) = id {
                let stops = self.stops(&message);
                self.pending.push(Request {
                    id: id.into(),
                    stops,
                });
            }
            return;
        } else if method == Some("tools/list") {
            result = answers(self, "tools/list");
        } else if method == Some("ping") {
            result = Some(b"{}".into());
        } else if self.stops(&message) && self.held.is_empty() {
            result = Some(br#"{"content": [{"type": "text", "text": "Not running."}]}"#.into());
        }

        if let Some(result) = result {
            answer(id, "result", &result);
        } else if id.is_some() || !self.held.is_empty() {
            self.held.push(line.into());
            if self.server.is_none() {
                self.start();
            }
        }
    }

    fn replay(&mut self) {
        for line in mem::take(&mut self.held) {
            self.on_client(&line);
        }
    }

    fn on_server(&mut self, line: &[u8]) {
        let (Some(message), Some(server)) = (Object::new(line), &mut self.server) else {
            return;
        };
        if message.get("method").is_some() {
            // The next server may use the same id: mark this run's.
            match message.get("id") {
                Some(id @ [b'"', inner @ .., b'"']) => {
                    tell(&with_id(
                        line,
                        id,
                        &[format!("\"{}'", self.run).as_bytes(), inner, b"\""].concat(),
                    ));
                }
                Some(id) => tell(&with_id(
                    line,
                    id,
                    &[format!("\"{} ", self.run).as_bytes(), id, b"\""].concat(),
                )),
                None => tell(line),
            }
        } else if server.state != State::Starting {
            self.done(message.get("id"));
            tell(line);
        } else if let Some(result) = message.get("result") {
            if server.answers.is_empty() {
                server.answers = [b"{\"initialize\": ", result, b", \"tools/list\": "].concat();
                self.send(
                    b"{\"jsonrpc\": \"2.0\", \"method\": \"notifications/initialized\"}\n\
                    {\"jsonrpc\": \"2.0\", \"id\": 1, \"method\": \"tools/list\", \"params\": {}}\n",
                );
            } else {
                server.answers.extend([result, b"}"].concat());
                server.state = State::Ready;
                self.answers = mem::take(&mut server.answers);
                self.save();
                self.replay();
                if let Some(server) = &mut self.server
                    && self.pending.is_empty()
                {
                    server.state = State::Leaving; // started only for its answers
                }
            }
        } else {
            self.fail(message.get("error").unwrap_or(FAILED));
        }
    }
}

/// Read what `fd` has. Returns the lines that are now whole, None at its end.
fn receive(fd: impl AsFd, partial: &mut Vec<u8>) -> Option<Vec<u8>> {
    let old = partial.len();
    partial.reserve(65536);
    loop {
        match rustix::io::read(&fd, spare_capacity(partial)) {
            Ok(0) => return None,
            Ok(_) => break,
            Err(Errno::INTR) => continue,
            Err(Errno::AGAIN) => return Some(Vec::new()),
            Err(_) => return None,
        }
    }
    match partial[old..].iter().rposition(|byte| *byte == b'\n') {
        Some(end) => {
            let rest = partial.split_off(old + end + 1);
            Some(mem::replace(partial, rest))
        }
        None => Some(Vec::new()),
    }
}

fn split(lines: &[u8]) -> impl Iterator<Item = &[u8]> {
    lines.split_inclusive(|byte| *byte == b'\n')
}

fn main() -> ExitCode {
    let mut command: Vec<_> = env::args().skip(1).collect();
    let mut stop_tool = None;
    if command.first().map(String::as_str) == Some("--stop-after") {
        if command.len() < 3 {
            command.clear();
        } else {
            stop_tool = command.drain(..2).nth(1);
        }
    }
    if command.is_empty() {
        eprintln!("usage: mcp-lazy [--stop-after TOOL] CMD [ARG...]");
        return ExitCode::from(2);
    }
    let mut proxy = Proxy {
        command,
        stop_tool,
        ..Proxy::default()
    };
    let (stdin, mut partial, mut open) = (io::stdin(), Vec::new(), true);

    loop {
        if proxy.state() == Some(State::Leaving) && proxy.pending.is_empty() {
            proxy.stop();
            proxy.replay();
        }
        let children = loop {
            match wait(WaitOptions::NOHANG) {
                Ok(Some(_)) => {}
                running => break running.is_ok(),
            }
        };
        // Look at the time, or for the end of the last server, now and then.
        let starting = proxy.state() == Some(State::Starting);
        let watch = starting || !open || children && proxy.server.is_none();
        let mut fds = Vec::new();
        if let Some(server) = &mut proxy.server {
            server.send(b"");
            if !open && server.unsent.is_empty() && proxy.held.is_empty() {
                server.close();
            }
            fds.push(PollFd::new(&server.output, PollFlags::IN));
            if !open {
                fds.push(PollFd::new(&server.exited, PollFlags::IN));
            }
            if let (Some(input), false) = (&server.input, server.unsent.is_empty()) {
                fds.push(PollFd::new(input, PollFlags::OUT));
            }
        } else if !open {
            return ExitCode::SUCCESS;
        }
        if open {
            fds.push(PollFd::new(&stdin, PollFlags::IN));
        }
        let _ = poll(&mut fds, watch.then_some(&SECOND));
        let ready: Vec<_> = fds.iter().map(|fd| !fd.revents().is_empty()).collect();

        if let Some(server) = &mut proxy.server {
            let age = server.since.elapsed();
            if ready[0] {
                match receive(&server.output, &mut server.partial) {
                    Some(lines) => split(&lines).for_each(|line| proxy.on_server(line)),
                    None => proxy.fail(EXITED),
                }
            } else if !open && (ready[1] || server.input.is_none() && age > Duration::from_secs(5))
            {
                proxy.fail(EXITED);
            } else if starting && age > Duration::from_secs(30) {
                proxy.fail(TOO_LATE);
            }
        }
        if open && ready.last() == Some(&true) {
            if let Some(lines) = receive(&stdin, &mut partial) {
                split(&lines).for_each(|line| proxy.on_client(line));
            } else {
                open = false;
                partial.push(b'\n');
                proxy.on_client(&partial);
            }
        }
    }
}
