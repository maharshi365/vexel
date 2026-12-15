use super::*;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    thread,
    time::Instant,
};

static ENVIRONMENT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn plan_body_preserves_text_and_base64_padding() {
    let task = "quotes \" slash \\ newline\n tab\t and 日本語";
    let history = vec!["previous\n\"step\"".into(), "é".repeat(300)];
    for size in 0..10 {
        let jpeg = (0..size).map(|i| (i * 31) as u8).collect::<Vec<_>>();
        let body = plan_body(task, &jpeg, &history).unwrap();
        let actual: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            actual,
            serde_json::json!({
                "task": task,
                "image": STANDARD.encode(&jpeg),
                "history": history,
            })
        );
    }
}

#[test]
fn rejects_insecure_remote_urls() {
    for url in [
        "http://example.com",
        "http://192.168.1.1",
        "http://localhost.example.com",
        "ftp://localhost",
        "https://user:password@example.com",
        "https://example.com?token=secret",
    ] {
        assert!(parse_base_url(url).is_err(), "{url}");
    }
}

#[test]
fn accepts_tls_and_loopback_with_base_paths() {
    for url in [
        "https://example.com/vexel",
        "http://localhost:3000/vexel",
        "http://127.0.0.1:3000/vexel",
        "http://[::1]:3000/vexel",
    ] {
        let base = parse_base_url(url).unwrap();
        assert_eq!(
            base.join("api/plan").unwrap().as_str(),
            format!("{url}/api/plan")
        );
    }
}

struct Requests {
    connections: usize,
    captured: Vec<(String, Vec<u8>)>,
}

fn server(
    count: usize,
    capture: bool,
    status: &'static str,
) -> (String, thread::JoinHandle<Requests>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let handle = thread::spawn(move || {
        let mut requests = Requests {
            connections: 0,
            captured: Vec::new(),
        };
        let mut received = 0;
        while received < count {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            stream.set_nodelay(true).unwrap();
            requests.connections += 1;
            let mut reader = BufReader::new(stream);
            loop {
                let mut headers = String::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap() == 0 {
                        break;
                    }
                    if line == "\r\n" {
                        break;
                    }
                    headers.push_str(&line);
                }
                if headers.is_empty() {
                    break;
                }
                let length = headers
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().unwrap())
                    })
                    .unwrap();
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let response = if headers.starts_with("POST /api/transcribe ") {
                    r#"{"text":"ok"}"#
                } else {
                    r#"{"action":"done","text":"ok"}"#
                };
                if capture {
                    requests.captured.push((headers, body));
                }
                write!(
                    reader.get_mut(),
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nLocation: http://127.0.0.1:1/must-not-follow\r\n\r\n{response}",
                    response.len()
                )
                .unwrap();
                received += 1;
                if received == count {
                    return requests;
                }
            }
        }
        requests
    });
    (address, handle)
}

struct Environment {
    url: Option<std::ffi::OsString>,
    token: Option<std::ffi::OsString>,
}

impl Environment {
    fn set(url: &str, token: &str) -> Self {
        let saved = Self {
            url: env::var_os("VEXEL_URL"),
            token: env::var_os("VEXEL_TOKEN"),
        };
        env::set_var("VEXEL_URL", url);
        env::set_var("VEXEL_TOKEN", token);
        saved
    }
}

impl Drop for Environment {
    fn drop(&mut self) {
        for (name, value) in [("VEXEL_URL", &self.url), ("VEXEL_TOKEN", &self.token)] {
            match value {
                Some(value) => env::set_var(name, value),
                None => env::remove_var(name),
            }
        }
    }
}

#[test]
fn repeated_clients_share_connections_without_sharing_authorization() {
    let _lock = ENVIRONMENT_LOCK.lock().unwrap();
    let (url, handle) = server(4, true, "200 OK");
    let _environment = Environment::set(&url, "first-secret");
    let first = Client::from_env().unwrap();
    first.plan("first", &[1, 2], &[]).unwrap();
    env::set_var("VEXEL_TOKEN", "second-secret");
    first.plan("first again", &[], &[]).unwrap();
    drop(first);
    let second = Client::from_env().unwrap();
    second.plan("second", &[3], &[]).unwrap();
    assert_eq!(second.transcribe(vec![1, 2, 3]).unwrap(), "ok");
    let requests = handle.join().unwrap();
    for ((headers, _), token) in requests.captured.iter().zip([
        "first-secret",
        "first-secret",
        "second-secret",
        "second-secret",
    ]) {
        assert!(
            headers.contains(&format!("authorization: Bearer {token}\r\n")),
            "{headers}"
        );
    }
    assert!(requests.captured[3].0.starts_with("POST /api/transcribe "));
    assert_eq!(requests.captured[3].1, [1, 2, 3]);
    assert_eq!(requests.connections, 1, "from_env must reuse the HTTP pool");

    let (url, handle) = server(1, true, "302 Found");
    env::set_var("VEXEL_URL", url);
    let error = Client::from_env()
        .unwrap()
        .plan("do not redirect", &[], &[])
        .unwrap_err();
    assert!(error.contains("HTTP 302"), "{error}");
    handle.join().unwrap();
    env::set_var("VEXEL_TOKEN", "private\ninvalid");
    let error = Client::from_env().err().unwrap();
    assert!(!error.contains("private"));
    env::set_var("VEXEL_TOKEN", " ");
    assert!(Client::from_env().is_err());
}

#[test]
#[ignore = "local HTTP benchmark; run alone with --ignored --nocapture"]
fn benchmark_plan_keep_alive() {
    let _lock = ENVIRONMENT_LOCK.lock().unwrap();
    const COUNT: usize = 100;
    let jpeg = vec![0xa5; 512 * 1024];
    let history = vec!["clicked button".to_string(); 10];
    let (url, handle) = server(COUNT, false, "200 OK");
    let _environment = Environment::set(&url, "benchmark-local-only");
    let start = Instant::now();
    for _ in 0..COUNT {
        let client = Client::from_env().unwrap();
        let action = client.plan("local benchmark", &jpeg, &history).unwrap();
        assert_eq!(action, vexel_agent::Action::Done { text: "ok".into() });
    }
    let elapsed = start.elapsed();
    let requests = handle.join().unwrap();
    eprintln!(
        "{COUNT} plans, 512 KiB JPEG: {elapsed:?}, {:.3} ms/plan, {} TCP connections",
        elapsed.as_secs_f64() * 1000.0 / COUNT as f64,
        requests.connections
    );
}
