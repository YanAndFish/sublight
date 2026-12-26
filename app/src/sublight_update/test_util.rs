//! A stand-in for GitHub on the loopback interface.

use std::io::{BufRead as _, BufReader, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use warpui::ModelContext;

use super::UpdateCheck;
use super::release::Endpoint;

struct Answer {
    status: u16,
    headers: &'static str,
    body: String,
}

/// Records every request and holds it until the test gives the next answer.
pub(crate) struct FakeGitHub {
    port: u16,
    requests: Arc<Mutex<Vec<Vec<String>>>>,
    answers: mpsc::Sender<Answer>,
}

impl FakeGitHub {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (answers, next_answer) = mpsc::channel::<Answer>();
        let next_answer = Arc::new(Mutex::new(next_answer));
        let received = requests.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let (received, next_answer) = (received.clone(), next_answer.clone());
                thread::spawn(move || {
                    let mut stream: TcpStream = stream.unwrap();
                    let head = BufReader::new(&stream)
                        .lines()
                        .map(Result::unwrap)
                        .take_while(|line| !line.is_empty())
                        .collect();
                    received.lock().unwrap().push(head);
                    let Ok(answer) = next_answer.lock().unwrap().recv() else {
                        return;
                    };
                    // The client may have given up on the request.
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {} Answer\r\nContent-Length: {}\r\nConnection: close\r\n{}\r\n{}",
                        answer.status,
                        answer.body.len(),
                        answer.headers,
                        answer.body,
                    );
                });
            }
        });
        Self {
            port,
            requests,
            answers,
        }
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/releases/latest", self.port)
    }

    pub(super) fn endpoint(&self) -> Endpoint {
        Endpoint {
            url: self.url(),
            timeout: Duration::from_secs(30),
        }
    }

    pub fn answer(&self, status: u16, body: impl Into<String>) {
        self.answer_with_headers(status, "", body);
    }

    /// `headers` are lines that each end in CRLF.
    pub fn answer_with_headers(&self, status: u16, headers: &'static str, body: impl Into<String>) {
        self.answers
            .send(Answer {
                status,
                headers,
                body: body.into(),
            })
            .unwrap();
    }

    /// Answers with a release tagged `tag`, in the shape GitHub gives it.
    pub fn answer_with_release(&self, tag: &str) {
        self.answer(200, release_json(tag));
    }

    /// The request line and headers of every request so far.
    pub fn requests(&self) -> Vec<Vec<String>> {
        self.requests.lock().unwrap().clone()
    }
}

impl UpdateCheck {
    pub(crate) fn asking(github: &FakeGitHub, ctx: &mut ModelContext<Self>) -> Self {
        Self::new(github.endpoint(), ctx)
    }
}

/// GitHub's record of a release tagged `tag`, with every address in it on another host.
pub(crate) fn release_json(tag: &str) -> String {
    serde_json::json!({
        "url": "https://elsewhere.example.invalid/api",
        "html_url": "https://elsewhere.example.invalid/page",
        "assets": [{ "browser_download_url": "https://elsewhere.example.invalid/app.dmg" }],
        "tag_name": tag,
        "name": tag,
        "draft": false,
        "prerelease": false,
    })
    .to_string()
}
