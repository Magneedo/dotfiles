//! mcp-lazy between this client and a small shell server that logs its life.
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::{fs, path::PathBuf, thread, time::Duration};

const SERVER: &str = r#"
echo start >> "$HOME/log"
[ ! -p "$HOME/gate" ] || read -r _ < "$HOME/gate"
while read -r line; do
    id=$(echo "$line" | sed -n 's/.*"id": *\("[^"]*"\|[0-9]*\).*/\1/p')
    case $line in
    *'"crash"'*) exit ;;
    *'"ask"'*) echo '{"id":"q","method":"roots/list"}' ;;
    *'"result"'*) echo "{\"id\":5,\"result\":$id}" ;;
    *'"quiet"'* | *notifications/*) ;;
    *'"slow"'*) sleep 6; echo "{\"id\":$id,\"result\":\"ok\"}" ;;
    *tools/list*) echo "{\"id\":$id,\"result\":{\"tools\":[]}}" ;;
    *) echo "{\"id\":$id,\"result\":\"ok\"}" ;;
    esac
done
echo end >> "$HOME/log"
"#;
const INIT: &str = r#"{"id":0,"method":"initialize","params":{}}"#;

struct Client(Child, BufReader<ChildStdout>, PathBuf);

impl Client {
    fn new(home: &PathBuf) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_mcp-lazy"))
            .args(["--stop-after", "stop", "sh", "-c", SERVER])
            .env("HOME", home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        Self(child, output, home.join("log"))
    }

    /// Send a line and return the next answer, without its spaces.
    fn ask(&mut self, line: &str) -> String {
        writeln!(self.0.stdin.as_ref().unwrap(), "{line}").unwrap();
        let mut answer = String::new();
        self.1.read_line(&mut answer).unwrap();
        answer.trim().replace(' ', "")
    }

    fn call(&mut self, id: &str, tool: &str) -> String {
        self.ask(&format!(
            r#"{{"id":{id},"method":"tools/call","params":{{"name":"{tool}"}}}}"#
        ))
    }

    /// The servers' starts and ends, once there are this many.
    fn log(&self, lines: usize) -> String {
        for _ in 0..100 {
            let log = fs::read_to_string(&self.2).unwrap_or_default();
            if log.lines().count() >= lines {
                return log.replace('\n', " ");
            }
            thread::sleep(Duration::from_millis(20));
        }
        "too few".into()
    }
}

#[test]
fn serves_lazily() {
    let home = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("mcp-lazy");
    let _ = fs::remove_dir_all(&home);
    fs::create_dir(&home).unwrap();
    let initialized = r#"{"jsonrpc":"2.0","id":0,"result":"ok"}"#;
    let list = r#"{"id":"l","method":"tools/list"}"#;
    let listed = r#"{"jsonrpc":"2.0","id":"l","result":{"tools":[]}}"#;

    // The first client's initialize needs the server, which then stops.
    let mut client = Client::new(&home);
    assert!(
        client
            .ask(r#"{"id":9,"method":"server/discover"}"#)
            .contains("-32601")
    );
    assert_eq!(client.ask(INIT), initialized);
    assert_eq!(client.log(2), "start end ");

    // The next one's is answered without it, until a tool is called.
    let mut client = Client::new(&home);
    assert_eq!(client.ask(INIT), initialized);
    assert_eq!(client.ask(list), listed);
    assert!(client.call("1", "stop").contains("Notrunning."));
    assert_eq!(client.log(2), "start end ");
    assert_eq!(client.call("\"a b\"", "x"), r#"{"id":"ab","result":"ok"}"#);
    assert_eq!(client.log(3), "start end start ");

    // The server's own request comes back to it under its own id.
    let request = client.call("5", "ask");
    assert_eq!(request, r#"{"id":"1'q","method":"roots/list"}"#);
    assert_eq!(
        client.ask(r#"{"id":"1'q","result":[]}"#),
        r#"{"id":5,"result":"q"}"#
    );

    // It stops after the tool for that, and starts again when needed.
    assert_eq!(client.call("6", "stop"), r#"{"id":6,"result":"ok"}"#);
    assert_eq!(client.log(4), "start end start end ");
    assert_eq!(client.ask(list), listed);
    assert!(client.call("7", "crash").contains("exited"));
    assert_eq!(client.call("8", "x"), r#"{"id":8,"result":"ok"}"#);

    // Unless another call is pending: then the server goes on.
    let quiet = r#"{"id":9,"method":"tools/call","params":{"name":"quiet"}}"#;
    writeln!(client.0.stdin.as_ref().unwrap(), "{quiet}").unwrap();
    assert_eq!(client.call("10", "stop"), r#"{"id":10,"result":"ok"}"#);
    assert_eq!(client.call("11", "x"), r#"{"id":11,"result":"ok"}"#);

    // It ends with the client, whose last words are answered.
    write!(
        client.0.stdin.as_ref().unwrap(),
        r#"{{"id":12,"method":"ping"}}"#
    )
    .unwrap();
    drop(client.0.stdin.take());
    let mut rest = String::new();
    client.1.read_to_string(&mut rest).unwrap();
    assert!(
        rest.contains(r#""id":12"#) || rest.contains(r#""id": 12"#),
        "{rest}"
    );
    assert!(client.0.wait().unwrap().success());
    assert_eq!(client.log(7), "start end start end start start end ");
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn rejects_missing_command() {
    for args in [&[][..], &["--stop-after"], &["--stop-after", "stop"]] {
        let status = Command::new(env!("CARGO_BIN_EXE_mcp-lazy"))
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn answers_calls_held_at_eof() {
    let home = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("mcp-lazy-held");
    let _ = fs::remove_dir_all(&home);
    fs::create_dir(&home).unwrap();
    let mut client = Client::new(&home);
    assert_eq!(
        client.ask(INIT),
        r#"{"jsonrpc":"2.0","id":0,"result":"ok"}"#
    );
    // The next server answers nothing before the gate opens.
    let gate = home.join("gate");
    assert!(
        Command::new("mkfifo")
            .arg(&gate)
            .status()
            .unwrap()
            .success()
    );
    let mut gate = fs::File::options()
        .read(true)
        .write(true)
        .open(gate)
        .unwrap();
    // The ping has no newline: its answer shows that the end was seen.
    let calls = r#"{"id":1,"method":"tools/call","params":{"name":"x"}}
{"id":2,"method":"ping"}"#;
    let mut input = client.0.stdin.take().unwrap();
    input.write_all(calls.as_bytes()).unwrap();
    drop(input);
    let mut answer = String::new();
    client.1.read_line(&mut answer).unwrap();
    assert!(answer.contains(r#""id": 2"#), "{answer}");
    gate.write_all(b"\n").unwrap();
    let mut rest = String::new();
    client.1.read_to_string(&mut rest).unwrap();
    assert_eq!(rest, "{\"id\":1,\"result\":\"ok\"}\n");
    assert!(client.0.wait().unwrap().success());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn drains_large_request_at_eof() {
    let home = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("mcp-lazy-eof");
    let _ = fs::remove_dir_all(&home);
    fs::create_dir(&home).unwrap();
    let mut client = Client::new(&home);
    assert_eq!(
        client.ask(INIT),
        r#"{"jsonrpc":"2.0","id":0,"result":"ok"}"#
    );
    // The server only takes the second call in after the first, more than the
    // 5 s later that it has to exit.
    writeln!(
        client.0.stdin.as_ref().unwrap(),
        r#"{{"id":1,"method":"tools/call","params":{{"name":"slow"}}}}"#
    )
    .unwrap();
    let big = "a".repeat(524_288);
    writeln!(
        client.0.stdin.as_ref().unwrap(),
        r#"{{"id":2,"method":"tools/call","params":{{"name":"x","arguments":{{"d":"{big}"}}}}}}"#
    )
    .unwrap();
    drop(client.0.stdin.take());
    let mut rest = String::new();
    client.1.read_to_string(&mut rest).unwrap();
    assert_eq!(rest.matches(r#""result":"ok""#).count(), 2, "{rest}");
    assert!(client.0.wait().unwrap().success());
    fs::remove_dir_all(home).unwrap();
}
