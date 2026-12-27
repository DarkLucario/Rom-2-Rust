//! The local AI models: a llama.cpp server, or another one with the same interface as OpenAI's.
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use crate::cards::{list, text};
use crate::common::tools;
use crate::{cmd, json as python};

pub const FIRST: &str = "Swift-Qwen4-35B-A3B-Q4_K_XL";

/// Why there is no answer.
#[derive(Debug, Clone, PartialEq)]
pub enum Silent {
    /// Something the user has to sort out. The message is shown as it is.
    Stop(String),
    /// The server says no: its number and what it says.
    Refused(u16, String),
    /// It did not answer, or not in a way that makes sense.
    Failed(String),
}

fn router() -> String {
    std::env::var("ROM2RUST_MODELS").unwrap_or("http://127.0.0.1:9931".into())
}

/// Asks the server at this address, and gives back its answer.
fn api(base: &str, path: &str, payload: Option<&Value>, seconds: u64) -> Result<Value, Silent> {
    let failed = |e: std::io::Error| Silent::Failed(if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) { "timed out".into() } else { e.to_string() });
    let odd = || Silent::Failed(format!("{base} is no address of a model server. It looks like http://127.0.0.1:9931"));
    let (host, below) = base.strip_prefix("http://").map(|x| x.split_once('/').unwrap_or((x, ""))).ok_or_else(odd)?;
    let at = if host.rsplit(']').next().unwrap_or("").contains(':') { host.to_owned() } else { format!("{host}:80") };
    let mut last = None;
    let mut stream = at.to_socket_addrs().map_err(failed)?.find_map(|a| TcpStream::connect_timeout(&a, Duration::from_secs(15)).map_err(|e| last = Some(e)).ok())
        .ok_or_else(|| last.map_or_else(odd, failed))?;
    stream.set_read_timeout(Some(Duration::from_secs(seconds))).map_err(failed)?;
    let body = payload.map(python::dumps).unwrap_or_default();
    let below = if below.is_empty() { String::new() } else { format!("/{}", below.trim_end_matches('/')) };
    let request = format!("{} {below}{path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", if payload.is_some() { "POST" } else { "GET" }, body.len());
    stream.write_all(request.as_bytes()).map_err(failed)?;
    let (mut all, mut part) = (vec![], [0; 65536]);
    loop {
        match stream.read(&mut part) {
            Ok(0) => break,
            Ok(n) => all.extend(&part[..n]),
            Err(_) if complete(&all) => break, // what the server does afterwards does not matter
            Err(e) => return Err(failed(e)),
        }
        if complete(&all) {
            break;
        }
    }
    let short = || Silent::Failed("the answer was cut off".into());
    let cut = all.windows(4).position(|x| x == b"\r\n\r\n").ok_or_else(short)?;
    let (head, mut said) = (String::from_utf8_lossy(&all[..cut]).to_lowercase(), all[cut + 4..].to_vec());
    let code: u16 = head.split(' ').nth(1).and_then(|x| x.parse().ok()).ok_or_else(short)?;
    let given = |name: &str| head.lines().find_map(|x| x.strip_prefix(name)).map(str::trim);
    if given("transfer-encoding:") == Some("chunked") {
        said = whole(&said).ok_or_else(short)?;
    } else if given("content-length:").and_then(|x| x.parse().ok()).is_some_and(|n: usize| n > said.len()) {
        return Err(short());
    }
    if code >= 400 {
        return Err(Silent::Refused(code, String::from_utf8_lossy(&said).chars().take(600).collect()));
    }
    serde_json::from_slice(&said).map_err(|e| Silent::Failed(e.to_string()))
}

/// Whether an answer that says how long it is has arrived as a whole.
fn complete(all: &[u8]) -> bool {
    all.windows(4).position(|x| x == b"\r\n\r\n").is_some_and(|cut| {
        let head = String::from_utf8_lossy(&all[..cut]).to_lowercase();
        head.lines().find_map(|x| x.strip_prefix("content-length:")).and_then(|x| x.trim().parse::<usize>().ok()).is_some_and(|n| all.len() >= cut + 4 + n)
    })
}

/// An answer that came in pieces, each with its size in front.
fn whole(mut said: &[u8]) -> Option<Vec<u8>> {
    let mut out = vec![];
    loop {
        let line = said.windows(2).position(|x| x == b"\r\n")?;
        let size = usize::from_str_radix(std::str::from_utf8(&said[..line]).ok()?.split(';').next()?.trim(), 16).ok()?;
        if size == 0 {
            return Some(out);
        }
        out.extend(said.get(line + 2..line + 2 + size)?);
        said = said.get(line + 4 + size..)?;
    }
}

/// The models of the server. Starts it when it is not there.
pub fn known(root: &Path) -> Result<Vec<Value>, Silent> {
    let ask = || api(&router(), "/v1/models", None, 15).map(|x| list(&x, "data").to_vec());
    match ask() {
        Err(Silent::Failed(_)) => {}
        other => return other,
    }
    let start = tools(root).join("start-router.ps1");
    if !start.is_file() {
        return Err(Silent::Stop(format!("No local model server answers at {}. Start one, or name its address in ROM2RUST_MODELS.", router())));
    }
    println!("Starting the local model server...");
    // Not on the leash: the local AI stays on after this. It gets nothing of this program's: it would keep a pipe open.
    let done = std::process::Command::new("powershell").args(cmd!["-NoProfile", "-File", &start]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status();
    if !done.is_ok_and(|x| x.success()) {
        return Err(Silent::Stop(format!("The local model server did not start. Run {} to see why.", start.display())));
    }
    ask()
}

fn refuse_if_busy(models: &[Value]) -> Result<(), Silent> {
    for m in models {
        let (status, args) = (&m["status"], list(&m["status"], "args"));
        if status["value"] == "loading" {
            return Err(Silent::Stop(format!("{} is still loading. Try again in a minute.", text(m, "id"))));
        }
        if let Some(port) = args.iter().position(|x| x == "--port").and_then(|i| args.get(i + 1)?.as_str()).filter(|_| status["value"] == "loaded")
            && api(&format!("http://127.0.0.1:{port}"), "/slots", None, 15)?.as_array().is_some_and(|x| x.iter().any(|x| x["is_processing"] == true)) {
            return Err(Silent::Stop(format!("{} is busy with another job. Try again when it has finished.", text(m, "id"))));
        }
    }
    Ok(())
}

/// How much of its answer a model that thinks first needs for that, and nothing for one that does not.
fn thoughts(model: &Value) -> Option<i64> {
    let args = list(&model["status"], "args");
    let given = |name: &str| args.iter().rposition(|x| x == name).and_then(|i| args.get(i + 1)?.as_str());
    (given("--reasoning-effort").is_some() && given("--reasoning") != Some("off")).then(|| given("--reasoning-budget").and_then(|x| x.parse().ok()).unwrap_or(4096).max(0) + 100)
}

/// One question.
pub struct Question<'a> {
    pub model: &'a str,
    pub prompt: &'a str,
    /// Tokens of the answer.
    pub limit: usize,
    pub temperature: f64,
    pub system: &'a str,
    pub seconds: u64,
}

/// The answer, and whether it was cut off.
pub fn request(root: &Path, q: &Question) -> Result<(String, bool), Silent> {
    let all = known(root)?;
    let mine = all.iter().find(|m| m["id"] == q.model).ok_or_else(|| Silent::Stop(format!("The model server has no model called {}.", q.model)))?;
    refuse_if_busy(&all)?;
    let mut body = json!({"model": q.model, "max_tokens": q.limit, "temperature": q.temperature, "messages": [{"role": "system", "content": q.system}, {"role": "user", "content": q.prompt}]});
    if let Some(more) = thoughts(mine) { // its thoughts count as part of the answer: leave room
        body["max_tokens"] = json!(q.limit as i64 + more);
        body["reasoning_effort"] = "medium".into();
    }
    let said = api(&router(), "/v1/chat/completions", Some(&body), q.seconds)?;
    let choice = list(&said, "choices").first().filter(|x| x["message"].is_object()).ok_or_else(|| Silent::Failed("its answer has no text".into()))?;
    Ok((text(&choice["message"], "content").into(), choice["finish_reason"] == "length"))
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_that_thinks_gets_room_for_it() {
        let args = |more: &[&str]| { let all = [&["x", "--reasoning-budget", "4096"], more].concat(); json!({"status": {"args": all}}) };
        assert_eq!(thoughts(&args(&["--reasoning-effort", "high"])), Some(4196));
        assert_eq!(thoughts(&args(&["--reasoning-effort", "high", "--reasoning", "off"])), None);
        assert_eq!(thoughts(&args(&[])), None);
    }

    #[test]
    fn an_answer_in_pieces() {
        assert_eq!(whole(b"3\r\nabc\r\n2;x=1\r\nde\r\n0\r\n\r\n").unwrap(), b"abcde");
        assert_eq!(whole(b"3\r\nab"), None);
    }

    #[test]
    fn a_server_that_hangs_up_or_does_not() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", server.local_addr().unwrap());
        std::thread::spawn(move || {
            let mut open = vec![];
            for (i, mut s) in server.incoming().flatten().enumerate() {
                let mut got = [0; 4096];
                let mut n = 0;
                while !got[..n].ends_with(b"{\"a\": 1}") {
                    n += s.read(&mut got[n..]).unwrap();
                }
                s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\n{\"b\":2}").unwrap();
                if i % 2 == 0 { open.push(s) } // it stays open
            }
        });
        for _ in 0..500 {
            assert_eq!(api(&address, "/x", Some(&json!({"a": 1})), 5).ok(), Some(json!({"b": 2})));
        }
    }
}
