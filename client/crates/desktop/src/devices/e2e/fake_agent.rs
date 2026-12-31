//! An OpenAI-compatible endpoint that plays the live assistant's model, as the server's own tests do
//! (scripts/devices-test.mjs): the first instruction acts once and is done; an instruction starting with "Slow" or
//! "Wait forever" is never finished, so a correction ("Use Safari instead") or Stop reaches an agent that works.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use serde_json::{Value, json};

pub const FIRST_WORDS: &str = "Opening Notes.";
pub const CORRECTED_WORDS: &str = "Corrected.";
pub const DONE_WORDS: &str = "Done.";
pub const WORKING_WORDS: &str = "Working";

/// Starts the endpoint on a free port and returns the port; it serves until the test process ends.
pub fn start() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || serve(stream));
        }
    });
    port
}

fn serve(stream: TcpStream) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request_line = String::new();
    let mut length = 0usize;
    reader.read_line(&mut request_line).ok();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body).ok();
    let request: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let mut stream = stream;
    if !request_line.contains("/chat/completions") {
        let _ = write_json(&mut stream, &json!({"data": [{"id": "fake-model"}]}));
        return;
    }
    if request.get("tools").is_none() {
        let _ = write_json(&mut stream, &json!({"choices": [{"index": 0, "message": {"role": "assistant", "content": "Summary."}}]}));
        return;
    }
    let _ = answer(&mut stream, &request);
}

fn write_json(stream: &mut TcpStream, value: &Value) -> std::io::Result<()> {
    let body = value.to_string();
    write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len())
}

fn answer(stream: &mut TcpStream, request: &Value) -> std::io::Result<()> {
    write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n")?;
    let messages = request["messages"].as_array().cloned().unwrap_or_default();
    let said: Vec<String> = messages.iter().filter(|m| m["role"] == "user").map(user_text).collect();
    let last_role = messages.last().map(|m| m["role"].as_str().unwrap_or_default().to_owned()).unwrap_or_default();
    let newest = said.last().map(String::as_str).unwrap_or_default();
    if newest.starts_with("Slow") || newest.starts_with("Wait forever") {
        send(stream, &json!({"content": WORKING_WORDS}))?;
        loop {
            std::thread::sleep(Duration::from_millis(200));
            stream.write_all(b": still here\n\n")?;
        }
    }
    if newest.starts_with("Use Safari instead") && last_role == "user" {
        send(stream, &json!({"content": CORRECTED_WORDS}))?;
    } else if last_role == "user" && said.len() == 1 {
        send(stream, &json!({"content": FIRST_WORDS}))?;
        let call = json!({"index": 0, "id": "call_1", "type": "function", "function": {"name": "act", "arguments": r#"{"actions":[{"type":"click","x":10,"y":20}]}"#}});
        send(stream, &json!({"tool_calls": [call]}))?;
    } else {
        send(stream, &json!({"content": DONE_WORDS}))?;
    }
    stream.write_all(b"data: [DONE]\n\n")
}

fn user_text(message: &Value) -> String {
    let content = &message["content"];
    let text = content.as_str().or_else(|| content[0]["text"].as_str()).unwrap_or_default();
    text.lines().next().unwrap_or_default().to_owned()
}

fn send(stream: &mut TcpStream, delta: &Value) -> std::io::Result<()> {
    let event = json!({"choices": [{"index": 0, "delta": delta}]});
    write!(stream, "data: {event}\n\n")?;
    stream.flush()
}
