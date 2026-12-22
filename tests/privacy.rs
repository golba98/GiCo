//! What a model may see. Secrets are removed from everything that is sent, and
//! error output goes to OpenAI only if the user agrees.

mod support;

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::Path,
    process::Command,
    sync::{Arc, Mutex},
    time::Duration,
};

use gico::redact::redact;
use portable_pty::CommandBuilder;
use serde_json::{json, Value};
use support::{spawn_pty, PtySession};

const GITHUB: &str = concat!("ghp_", "16C7e42F292c6912E7710c838347Ae178B4a");
const LONG: Duration = Duration::from_secs(5);

/// Text, and the part of it that must not be sent.
const SECRETS: &[(&str, &str)] = &[
    // Pairs.
    ("password=hunter2", "hunter2"),
    ("password = 'correct horse'", "horse"),
    ("password=\"with \\\" quote\"", "quote"),
    ("password=\"no closing quote", "closing"),
    ("PASSWORD: hunter2", "hunter2"),
    ("passwd:hunter2", "hunter2"),
    ("{\"password\": \"hunter2\"}", "hunter2"),
    ("{\\\"password\\\": \\\"hunter2\\\"}", "hunter2"),
    ("{'db_password': 'hunter2'}", "hunter2"),
    ("PGPASSWORD=hunter2 psql", "hunter2"),
    ("MYSQL_PWD=hunter2", "hunter2"),
    ("user=bob;pwd=hunter2;", "hunter2"),
    ("DB_PASS=hunter2", "hunter2"),
    ("passphrase: correct horse battery", "battery"),
    ("secret=abc", "abc"),
    ("client_secret => 'abcd'", "abcd"),
    ("SECRET_KEY_BASE=abcdef", "abcdef"),
    ("token=abc", "abc"),
    ("access_token: abc.def", "abc.def"),
    ("NPM_TOKEN=abcdef", "abcdef"),
    ("authToken = abcdef", "abcdef"),
    ("https://example.com/hook?token=abcdef&x=1", "abcdef"),
    ("api_key=abcdef", "abcdef"),
    ("API-KEY: abcdef", "abcdef"),
    ("apikey: abcdef", "abcdef"),
    ("X-Api-Key: abcdef", "abcdef"),
    ("aws_secret_access_key = wJalrXUtnFEMI/K7MDENG", "wJalr"),
    ("private_key: abcdef", "abcdef"),
    ("error: password=hunter2 was refused", "hunter2"),
    ("a: b token: c1d2", "c1d2"),
    ("<password>hunter2</password>", "hunter2"),
    // Words and options.
    ("password hunter2", "hunter2"),
    ("the password is hunter2", "hunter2"),
    ("tool --password hunter two", "hunter"),
    ("tool --token abcdef", "abcdef"),
    ("tool --api-key=abcdef", "abcdef"),
    ("curl -u bob:hunter2 https://example.com", "hunter2"),
    ("curl --user 'bob:hunter2' https://example.com", "hunter2"),
    ("mysql -u root -phunter2 shop", "hunter2"),
    ("sshpass -p hunter2 ssh host", "hunter2"),
    // Headers.
    ("Authorization: Bearer abcdefghij", "abcdefghij"),
    ("curl -H 'Authorization: Basic Ym9iOmh1bnRlcjI='", "Ym9i"),
    ("authorization: token abcdefghij", "abcdefghij"),
    ("sent bearer abcdefghij123", "abcdefghij123"),
    ("Cookie: session=abcdef; theme=dark", "abcdef"),
    // Addresses with a login.
    ("https://bob:hunter2@example.com/x", "hunter2"),
    ("https://bob:hunt@er2@example.com/x", "er2"),
    ("postgres://bob:hunt/er2@db/shop", "er2"),
    ("https://abcdef0123@github.com/a/b", "abcdef0123"),
    ("redis://:hunter2@cache:6379", "hunter2"),
    // Keys known by their beginning. All of them are made up. They are written in
    // two parts so that secret scanners do not report this file.
    (
        concat!("token ghp_", "16C7e42F292c6912E7710c838347Ae178B4a"),
        "16C7",
    ),
    (
        concat!("github_pat_", "11ABCDEFG0abcdefghij_klmnop"),
        "11ABC",
    ),
    (concat!("gho_", "16C7e42F292c6912E771"), "16C7"),
    (concat!("sk-", "proj-abcdefghijklmnop"), "abcdefgh"),
    (concat!("sk-", "abcdefghijklmnopqrstuvwx"), "abcdefgh"),
    (concat!("sk-", "ant-api03-abcdefghijkl"), "abcdefgh"),
    (concat!("AKIA", "IOSFODNN7EXAMPLE"), "IOSFODNN"),
    (concat!("xoxb-", "123456789012-abcdefghij"), "123456789012"),
    (concat!("xapp-", "1-A0123-456-abcdef"), "A0123"),
    (
        concat!("https://hooks.slack.com/", "services/T000/B000/XXXX"),
        "B000",
    ),
    (
        concat!("AIza", "SyA-1234567890abcdefghijklmnopqrstu"),
        "SyA-123",
    ),
    (concat!("ya29.", "a0AfH6SMBabcdef"), "a0AfH6"),
    (
        concat!(
            "eyJ",
            "hbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0In0.dozjgNryP4J3jVmN"
        ),
        "dozjg",
    ),
    // Private keys, whole and cut off on either side.
    (
        concat!(
            "-----BEGIN ",
            "OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAA\n-----END OPENSSH PRIVATE KEY-----"
        ),
        "b3Blbn",
    ),
    (
        concat!("-----BEGIN ", "PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG"),
        "MIIEvQ",
    ),
    (
        "QIBADANBgkqhkiG9w0BAQEF\nMIIEvQIBADANBgkqhkiG\n-----END RSA PRIVATE KEY-----",
        "MIIEvQ",
    ),
    // Colours must not hide a pair.
    ("\x1b[31mpassword\x1b[0m=\x1b[1mhunter2\x1b[0m", "hunter2"),
];

/// Ordinary text that must stay readable.
const HARMLESS: &[&str] = &[
    "error[E0425]: cannot find value `x` in this scope",
    "src/tokenizer.rs:10: tokenizer = Tokenizer::new()",
    "syntax error near unexpected token `fi'",
    "unexpected token: }",
    "used 512 tokens: 12 input, 500 output",
    "Permission denied (publickey,password).",
    "password: required",
    "token: null",
    "fatal: could not read from ssh://git@github.com/a/b.git",
    "see https://example.com/a?b=c and user@example.com",
    "npm ERR! 404 https://registry.npmjs.org/@types%2fnode",
    "bash: line 1: foo: command not found",
    "PWD=/home/bob",
    "the bearer of this letter",
    "find . -name '*token*'",
    "secret-santa.txt not found",
];

#[test]
fn secrets_are_removed_and_ordinary_text_is_kept() {
    let mut wrong = Vec::new();
    for (text, secret) in SECRETS {
        let clean = redact(text);
        if clean.contains(secret) || !clean.contains("REDACTED") {
            wrong.push(format!("{text:?} became {clean:?}"));
        }
        // A second pass changes nothing.
        if redact(&clean) != clean {
            wrong.push(format!("{clean:?} became {:?}", redact(&clean)));
        }
        // Also inside other text, on its own line.
        let clean = redact(&format!("before\n{text}\nafter 1"));
        if clean.contains(secret) || !clean.contains("before") {
            wrong.push(format!("in context, {text:?} became {clean:?}"));
        }
    }
    for text in HARMLESS {
        if redact(text) != *text {
            wrong.push(format!("{text:?} became {:?}", redact(text)));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A model server on this machine that keeps everything it receives.
struct Model {
    endpoint: String,
    received: Arc<Mutex<Vec<String>>>,
}

impl Model {
    /// Answers with these decisions in order, then repeats the last one.
    fn start(decisions: &[Value]) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let received = Arc::new(Mutex::new(Vec::new()));
        let (log, decisions) = (received.clone(), decisions.to_vec());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                    if line.trim().is_empty() {
                        break;
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let mut reply = json!({"models":[], "data":[]});
                if first.starts_with("POST") && length > 0 {
                    let body = String::from_utf8(body).unwrap();
                    let mut log = log.lock().unwrap();
                    let decision = decisions[log.len().min(decisions.len() - 1)].clone();
                    log.push(body);
                    reply = if first.contains("/responses") {
                        let mut arguments = decision.clone();
                        let name = arguments.as_object_mut().unwrap().remove("kind");
                        json!({"status":"completed", "usage":{}, "output":[{
                            "type":"function_call", "status":"completed",
                            "name":name, "arguments":arguments.to_string()}]})
                    } else {
                        json!({"message":{"content":decision.to_string()},
                            "done":true, "done_reason":"stop"})
                    };
                }
                let reply = reply.to_string();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                )
                .unwrap();
            }
        });
        Self { endpoint, received }
    }

    fn received(&self) -> Vec<String> {
        self.received.lock().unwrap().clone()
    }
}

fn shell(command: &str) -> Value {
    json!({"kind":"shell","command":command})
}

/// A folder with a script that prints secrets and fails.
fn folder() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("deploy.sh"),
        format!(
            "echo 'connecting to staging' >&2\necho 'password=hunter2' >&2\n\
             echo 'token {GITHUB}' >&2\nexit 4\n"
        ),
    )
    .unwrap();
    dir
}

fn gico(dir: &Path, model: &Model, backend: &str) -> CommandBuilder {
    let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_gico"));
    cmd.args(["--no-cache", "--backend", backend]);
    if backend == "ollama" {
        cmd.args(["--endpoint", &model.endpoint, "--model", "fixture"]);
    }
    cmd.env("GICO_TEST_OPENAI_ENDPOINT", &model.endpoint);
    for (name, value) in support::home_settings(dir) {
        cmd.env(name, value);
    }
    cmd.env("NO_COLOR", "1");
    cmd.env("SHELL", "/bin/sh");
    cmd.env_remove("GICO_MOCK_COMMAND");
    cmd.env_remove("OPENAI_API_KEY");
    cmd.cwd(dir);
    cmd
}

fn expect(session: &PtySession, text: &str) -> String {
    let output = session.read_until(text, LONG);
    assert!(output.contains(text), "wanted {text:?}, got {output:?}");
    output
}

fn assert_no_secrets(received: &[String]) {
    for body in received {
        for secret in ["hunter2", "ghp_", "16C7e42F", "s3cr3tvalue"] {
            assert!(!body.contains(secret), "{secret} was sent: {body}");
        }
    }
}

// On Windows a command writes to the console itself and GiCo never sees its
// errors: see `a_failure_on_windows_sends_only_the_exit_code`.
#[cfg(unix)]
#[test]
fn a_local_model_gets_error_output_without_the_secrets() {
    let dir = folder();
    let model = Model::start(&[
        shell("sh deploy.sh --token=s3cr3tvalue"),
        shell("sh deploy.sh --dry-run"),
        shell("echo finished"),
    ]);
    let mut cmd = gico(dir.path(), &model, "ollama");
    cmd.arg("publish the site to staging");
    let mut session = spawn_pty(cmd);
    expect(&session, "c cancel");
    session.send("\r");
    // The automatic correction after the failure.
    expect(&session, "Corrected after failure");
    expect(&session, "c cancel");
    let received = model.received();
    assert_eq!(received.len(), 2);
    assert!(received[1].contains("connecting to staging"));
    assert!(received[1].contains("REDACTED"));
    assert_no_secrets(&received);
    // A refinement by the user.
    session.send("r");
    expect(&session, "Refine ›");
    session.send("only say finished, password=hunter2\r");
    expect(&session, "echo finished");
    expect(&session, "c cancel");
    session.send("c");
    session.wait();
    let received = model.received();
    assert_eq!(received.len(), 3);
    assert!(received[2].contains("only say finished"));
    assert!(received[2].contains("connecting to staging"));
    assert_no_secrets(&received);
}

#[test]
fn file_excerpts_and_the_request_are_cleaned_too() {
    let dir = folder();
    std::fs::write(
        dir.path().join("notes.md"),
        format!("The site moved.\ndeploy with {GITHUB}\n"),
    )
    .unwrap();
    let model = Model::start(&[json!({"kind":"answer","text":"It moved."})]);
    for request in [
        "what does notes.md say?",
        "why does password=hunter2 not work",
    ] {
        let mut cmd = gico(dir.path(), &model, "ollama");
        cmd.arg(request);
        let mut session = spawn_pty(cmd);
        expect(&session, "It moved.");
        session.wait();
    }
    let received = model.received();
    assert_eq!(received.len(), 2);
    assert!(received[0].contains("The site moved."));
    assert_no_secrets(&received);
}

// On Windows a command writes to the console itself and GiCo never sees its
// errors: see `a_failure_on_windows_sends_only_the_exit_code`.
#[cfg(unix)]
#[test]
fn openai_gets_error_output_only_after_a_yes() {
    for agree in [false, true] {
        let dir = folder();
        let mut decisions = vec![shell("sh deploy.sh"), shell("echo finished")];
        if agree {
            decisions.insert(1, shell("sh deploy.sh --dry-run"));
        }
        let model = Model::start(&decisions);
        let mut cmd = gico(dir.path(), &model, "openai");
        cmd.arg("publish the site to staging");
        let mut session = spawn_pty(cmd);
        let shown = expect(&session, "c cancel");
        assert!(shown.contains("sent to OpenAI (gpt-6-luna)"), "{shown:?}");
        session.send("\r");
        let asked = expect(&session, "y/N");
        assert!(asked.contains("Send the error output to OpenAI (gpt-6-luna)"));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(model.received().len(), 1, "sent before the user agreed");
        session.send(if agree { "y\r" } else { "\r" });
        let shown = expect(&session, "c cancel");
        assert_eq!(shown.contains("sent to OpenAI"), agree, "{shown:?}");
        assert_eq!(model.received().len(), 1 + usize::from(agree));
        // The answer also holds for a refinement after the same failure.
        session.send("r");
        expect(&session, "Refine ›");
        session.send("only say finished\r");
        let shown = expect(&session, "echo finished");
        assert!(!shown.contains("y/N"), "{shown:?}");
        expect(&session, "c cancel");
        session.send("c");
        session.wait();
        let received = model.received();
        assert_eq!(received.len(), 2 + usize::from(agree));
        for body in &received[1..] {
            assert_eq!(body.contains("connecting to staging"), agree, "{body}");
        }
        assert!(received.last().unwrap().contains("only say finished"));
        assert_no_secrets(&received);
    }
}

#[cfg(windows)] // Elsewhere GiCo reads the errors: see the two tests above.
#[test]
fn a_failure_on_windows_sends_only_the_exit_code() {
    for backend in ["ollama", "openai"] {
        let dir = tempfile::tempdir().unwrap();
        let script = "@echo connecting to staging password=hunter2 1>&2\r\n@exit /b 4\r\n";
        std::fs::write(dir.path().join("deploy.cmd"), script).unwrap();
        let model = Model::start(&[shell(r".\deploy.cmd"), shell("echo finished")]);
        let mut cmd = gico(dir.path(), &model, backend);
        cmd.arg("publish the site to staging");
        let mut session = spawn_pty(cmd);
        expect(&session, "c cancel");
        session.send("\r");
        expect(&session, "exited with code 4");
        let shown = expect(&session, "c cancel");
        assert!(!shown.contains("y/N"), "{shown:?}");
        assert_eq!(model.received().len(), 1, "nothing is sent by itself");
        session.send("r");
        expect(&session, "Refine ›");
        session.send("only say finished\r");
        expect(&session, "echo finished");
        expect(&session, "c cancel");
        session.send("c");
        session.wait();
        let received = model.received();
        assert_eq!(received.len(), 2);
        assert!(received[1].contains("only say finished"));
        assert!(received[1].contains("exited with code 4"));
        assert!(!received[1].contains("connecting"), "{}", received[1]);
        assert_no_secrets(&received);
    }
}

fn run(dir: &Path, model: &Model, arguments: &[&str]) -> (String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_gico"))
        .args(["--no-cache", "--backend", "openai"])
        .args(arguments)
        .current_dir(dir)
        .env("GICO_TEST_OPENAI_ENDPOINT", &model.endpoint)
        .envs(support::home_settings(dir))
        .env_remove("GICO_MOCK_COMMAND")
        .env_remove("OPENAI_API_KEY")
        .output()
        .unwrap();
    (
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

#[test]
fn debug_shows_what_openai_was_sent() {
    let dir = folder();
    let model = Model::start(&[shell("sh deploy.sh")]);
    let request = "publish the site with password=hunter2";
    let (stdout, stderr) = run(dir.path(), &model, &["--debug", request]);
    assert!(stdout.contains("sh deploy.sh"), "{stdout}");
    assert!(stderr.contains("sent to OpenAI (gpt-6-luna)"), "{stderr}");
    assert!(
        stderr.contains("model input: Translate the user request"),
        "{stderr}"
    );
    assert!(stderr.contains("publish the site with"), "{stderr}");
    assert!(!stderr.contains("hunter2"), "{stderr}");
}

#[test]
fn openai_is_only_named_when_something_was_sent() {
    let dir = folder();
    let model = Model::start(&[shell("sh deploy.sh")]);
    let (stdout, stderr) = run(dir.path(), &model, &["list files in this directory"]);
    assert!(
        stdout.contains(support::pick("ls -la", "Get-ChildItem -Force")),
        "{stdout}"
    );
    assert!(!stderr.contains("OpenAI"), "{stderr}");
    assert!(model.received().is_empty());
}

#[test]
fn a_removed_secret_is_pointed_out_in_the_suggestion() {
    let dir = folder();
    let model = Model::start(&[shell("sh deploy.sh --token=REDACTED")]);
    let request = "publish the site with token=s3cr3tvalue";
    let (stdout, _) = run(dir.path(), &model, &[request]);
    assert!(stdout.contains("a secret was left out"), "{stdout}");
    assert_no_secrets(&model.received());
}
