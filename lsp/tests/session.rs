use std::io::BufReader;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use lsp_server::{Message, Notification, Request};
use serde_json::{Value, json};

struct Session {
    child: Child,
    input: ChildStdin,
    output: Receiver<Message>,
}

impl Session {
    fn start() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_recs-lsp"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start the language server");
        let input = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let (sender, output) = mpsc::channel();
        std::thread::spawn(move || {
            while let Some(message) = Message::read(&mut stdout).expect("read LSP message") {
                if sender.send(message).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            input,
            output,
        }
    }

    fn send(&mut self, message: impl Into<Message>) {
        message
            .into()
            .write(&mut self.input)
            .expect("write LSP message");
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(Notification::new(method.into(), params));
    }

    fn request(&mut self, id: i32, method: &str, params: Value) -> Value {
        self.send(Request::new(id.into(), method.into(), params));
        loop {
            if let Message::Response(response) = self.next() {
                assert_eq!(response.id, id.into());
                assert!(response.error.is_none(), "{response:?}");
                return response.result.unwrap_or(Value::Null);
            }
        }
    }

    fn next(&self) -> Message {
        self.output
            .recv_timeout(Duration::from_secs(5))
            .expect("server must stay connected and respond")
    }

    fn initialize(&mut self) -> Value {
        let init = self.request(1, "initialize", json!({"capabilities": {}}));
        self.notify("initialized", json!({}));
        init
    }

    fn open(&mut self, uri: &str, text: &str) {
        self.notify(
            "textDocument/didOpen",
            json!({
                "textDocument": {"uri": uri, "languageId": "recs", "version": 1, "text": text}
            }),
        );
    }

    fn change(&mut self, uri: &str, version: i32, text: &str) {
        self.notify(
            "textDocument/didChange",
            json!({
                "textDocument": {"uri": uri, "version": version},
                "contentChanges": [{"text": text}]
            }),
        );
    }

    fn diagnostics(&self) -> Value {
        let Message::Notification(message) = self.next() else {
            panic!("expected publishDiagnostics");
        };
        assert_eq!(message.method, "textDocument/publishDiagnostics");
        message.params
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn typing_at_eof_keeps_completion_and_current_diagnostics_live() {
    let mut server = Session::start();
    let init = server.initialize();
    let triggers = init["capabilities"]["completionProvider"]["triggerCharacters"]
        .as_array()
        .unwrap();
    for trigger in ["s", "H", "_", ".", " "] {
        assert!(triggers.contains(&json!(trigger)));
    }

    let uri = "file:///typing.ecs";
    let doc = json!({"uri": uri});
    server.open(uri, "s");
    assert_eq!(server.diagnostics()["version"], 1);
    let list = server.request(
        2,
        "textDocument/completion",
        json!({
            "textDocument": doc,
            "position": {"line": 0, "character": 1},
            "context": {"triggerKind": 2, "triggerCharacter": "s"},
        }),
    );
    let system = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["label"] == "system")
        .unwrap();
    assert_eq!(
        system["textEdit"]["range"],
        json!({
            "start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}
        })
    );

    server.change(uri, 2, "system Move {");
    server.change(uri, 3, "system Move { let x = missing; }");
    let mut report = server.diagnostics();
    if report["version"] == 2 {
        report = server.diagnostics();
    }
    assert_eq!(report["version"], 3);
    assert_eq!(report["diagnostics"][0]["code"], "E302");
    assert_eq!(
        report["diagnostics"][0]["range"],
        json!({
            "start": {"line": 0, "character": 22}, "end": {"line": 0, "character": 29}
        })
    );

    server.change(uri, 4, "system Move {");
    let report = server.diagnostics();
    assert_eq!(report["version"], 4);
    assert_eq!(report["diagnostics"][0]["code"], "E201");

    server.change(uri, 5, "system Move {}");
    let report = server.diagnostics();
    assert_eq!(report["version"], 5);
    assert_eq!(report["diagnostics"], json!([]));
    server.change(uri, 6, "use ");
    let import = server.request(
        3,
        "textDocument/completion",
        json!({
            "textDocument": doc,
            "position": {"line": 0, "character": 4},
            "context": {"triggerKind": 2, "triggerCharacter": " "},
        }),
    );
    assert_eq!(import["items"][0]["label"], "engine");
    assert_eq!(import["items"][0]["textEdit"]["newText"], "engine;");
    assert_eq!(server.diagnostics()["version"], 6);

    server.notify("textDocument/didClose", json!({"textDocument": doc}));
    assert_eq!(server.diagnostics(), json!({"uri": uri, "diagnostics": []}));
    server.request(4, "shutdown", Value::Null);
    server.notify("exit", Value::Null);
    assert!(server.child.wait().unwrap().success());
}

#[test]
fn scene_hover_navigation_and_colors_use_source_locations() {
    use recs_lsp::text::{Encoding, Lines};

    let mut server = Session::start();
    let init = server.initialize();
    assert_eq!(init["capabilities"]["colorProvider"], true);

    let uri = "file:///pine-hollow/main.ecs";
    let text = r#"use engine;
const size: u32 = 3;
screen : Window { clear: #afdbea }
prefab Island : Spatial {
    for x in 0..size {
        Cube { position: {x * 14, 0, 0} }
    }
}
home : Island {}
system Input { if key_down(Key.A) { stop; } }
"#;
    let lines = Lines::new(text, Encoding::Utf16);
    let size_declaration = text
        .lines()
        .find(|line| line.starts_with("const size:"))
        .unwrap();
    let at = |needle: &str, delta: usize| {
        let offset = text.find(needle).unwrap() + delta;
        lines.position(text, offset as u32)
    };
    server.open(uri, text);
    for (id, needle, delta, expected) in [
        (2, "use engine;", 5, "Imports the built-in engine"),
        (3, "0..size", 1, "constant `u32` bounds"),
        (4, "0..size", 4, size_declaration),
        (5, ": Window", 3, "initial size in logical pixels"),
        (6, "clear: #afdbea", 10, "(175, 219, 234)"),
        (7, "clear: #afdbea", 2, "Window.clear: Color"),
    ] {
        let hover = server.request(
            id,
            "textDocument/hover",
            json!({
                "textDocument": {"uri": uri}, "position": at(needle, delta)
            }),
        );
        assert!(
            hover["contents"]["value"]
                .as_str()
                .is_some_and(|value| value.contains(expected)),
            "{needle}: {hover}"
        );
    }

    for (id, method, needle, delta, declaration, start) in [
        (8, "definition", "0..size", 4, "const size:", 6),
        (9, "declaration", "x * 14", 0, "for x in", 4),
        (10, "definition", ": Island {", 3, "prefab Island", 7),
    ] {
        let result = server.request(
            id,
            &format!("textDocument/{method}"),
            json!({
                "textDocument": {"uri": uri}, "position": at(needle, delta)
            }),
        );
        assert_eq!(result["uri"], uri);
        assert_eq!(result["range"]["start"], json!(at(declaration, start)));
    }

    let engine = include_str!("../../src/syntax/engine.ecs");
    let engine_lines = Lines::new(engine, Encoding::Utf16);
    for (id, method, needle, delta, expected_offset) in [
        (11, "definition", "use engine;", 5, 0),
        (
            12,
            "typeDefinition",
            "screen : Window",
            1,
            engine.find("struct Window(").unwrap() + 7,
        ),
        (
            13,
            "definition",
            "clear: #afdbea",
            1,
            engine.find("clear: Color").unwrap(),
        ),
        (
            14,
            "definition",
            "key_down(Key.A)",
            1,
            engine.find("fn key_down(").unwrap() + 3,
        ),
    ] {
        let result = server.request(
            id,
            &format!("textDocument/{method}"),
            json!({
                "textDocument": {"uri": uri}, "position": at(needle, delta)
            }),
        );
        assert!(
            result["uri"]
                .as_str()
                .is_some_and(|uri| uri.ends_with("/engine.ecs")),
            "{result}"
        );
        assert_eq!(
            result["range"]["start"],
            json!(engine_lines.position(engine, expected_offset as u32))
        );
    }

    let colors = server.request(
        15,
        "textDocument/documentColor",
        json!({"textDocument": {"uri": uri}}),
    );
    let clear = &colors[0];
    assert_eq!(clear["range"]["start"], json!(at("#afdbea", 0)));
    assert_eq!(clear["range"]["end"], json!(at("#afdbea", 7)));
    assert!((clear["color"]["red"].as_f64().unwrap() - 175.0 / 255.0).abs() < 1e-6);
    let presentations = server.request(
        16,
        "textDocument/colorPresentation",
        json!({
            "textDocument": {"uri": uri}, "range": clear["range"], "color": clear["color"]
        }),
    );
    assert_eq!(presentations[0]["textEdit"]["newText"], "#afdbea");

    let uri = "file:///colors.ecs";
    server.open(uri, "use engine;\n// #ffffff\nconst label = \"🌲 #111111\"; const color = #ABCDEF;\nconst bad = #abc;");
    let colors = server.request(
        17,
        "textDocument/documentColor",
        json!({"textDocument": {"uri": uri}}),
    );
    assert_eq!(colors.as_array().unwrap().len(), 1);
    assert_eq!(
        colors[0]["range"]["start"],
        json!({"line": 2, "character": 42})
    );
}
