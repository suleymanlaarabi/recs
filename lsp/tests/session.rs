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
    let init = server.request(1, "initialize", json!({"capabilities": {}}));
    let triggers = init["capabilities"]["completionProvider"]["triggerCharacters"]
        .as_array()
        .unwrap();
    for trigger in ["s", "H", "_", ".", " "] {
        assert!(triggers.contains(&json!(trigger)));
    }
    server.notify("initialized", json!({}));

    let uri = "file:///typing.ecs";
    let doc = json!({"uri": uri});
    server.notify(
        "textDocument/didOpen",
        json!({
            "textDocument": {"uri": uri, "languageId": "recs", "version": 1, "text": "s"}
        }),
    );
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

    for (version, text) in [
        (2, "system Move {"),
        (3, "system Move { let x = missing; }"),
    ] {
        server.notify(
            "textDocument/didChange",
            json!({
                "textDocument": {"uri": uri, "version": version},
                "contentChanges": [{"text": text}]
            }),
        );
    }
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

    server.notify(
        "textDocument/didChange",
        json!({
            "textDocument": {"uri": uri, "version": 4},
            "contentChanges": [{"text": "system Move {"}]
        }),
    );
    let report = server.diagnostics();
    assert_eq!(report["version"], 4);
    assert_eq!(report["diagnostics"][0]["code"], "E201");

    server.notify(
        "textDocument/didChange",
        json!({
            "textDocument": {"uri": uri, "version": 5},
            "contentChanges": [{"text": "system Move {}"}]
        }),
    );
    let report = server.diagnostics();
    assert_eq!(report["version"], 5);
    assert_eq!(report["diagnostics"], json!([]));
    server.notify(
        "textDocument/didChange",
        json!({
            "textDocument": {"uri": uri, "version": 6},
            "contentChanges": [{"text": "use "}]
        }),
    );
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
