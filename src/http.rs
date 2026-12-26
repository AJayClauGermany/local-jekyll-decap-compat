//! Just enough of an HTTP server for browsers on this computer. Each connection
//! has a thread of its own, so none can wait for another.

use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

pub struct Request {
    pub method: String,
    pub url: String,
    headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

pub struct Response {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn new(status: u16, kind: &str, body: impl Into<Vec<u8>>) -> Self {
        let headers = vec![("Content-Type", kind.to_string()), ("Cache-Control", "no-cache".to_string())];
        Response { status, headers, body: body.into() }
    }

    pub fn with(mut self, name: &'static str, value: impl ToString) -> Self {
        self.headers.retain(|(n, _)| *n != name);
        self.headers.push((name, value.to_string()));
        self
    }
}

/// Reachable from this computer only. `localhost` can mean either address, so
/// the port has to be free on both.
pub fn listen(port: u16) -> io::Result<Vec<TcpListener>> {
    let mut found = vec![TcpListener::bind((Ipv4Addr::LOCALHOST, port))?];
    match TcpListener::bind((Ipv6Addr::LOCALHOST, port)) {
        Ok(l) => found.push(l),
        Err(e) if e.kind() == ErrorKind::AddrInUse => return Err(e),
        // Not every computer has IPv6.
        Err(_) => {}
    }
    Ok(found)
}

pub fn serve(listeners: Vec<TcpListener>, handler: Arc<dyn Fn(Request) -> Response + Send + Sync>) {
    for listener in listeners {
        let handler = handler.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let handler = handler.clone();
                // A browser that goes away in the middle is no problem of ours.
                std::thread::spawn(move || drop(talk(stream, &*handler)));
            }
        });
    }
}

fn talk(stream: TcpStream, handler: &dyn Fn(Request) -> Response) -> io::Result<()> {
    // Browsers keep connections open for later, but not forever.
    stream.set_read_timeout(Some(Duration::from_secs(120)))?;
    stream.set_nodelay(true)?;
    let from: Option<SocketAddr> = stream.peer_addr().ok();
    if !from.is_some_and(|a| a.ip().is_loopback()) {
        return Ok(());
    }
    let mut input = BufReader::new(stream.try_clone()?);
    let mut output = stream;
    while let Some(request) = read(&mut input, &mut output)? {
        let close = request.header("Connection").is_some_and(|v| v.eq_ignore_ascii_case("close"));
        let head_only = request.method == "HEAD";
        let response = handler(request);
        write(&mut output, &response, head_only)?;
        if close {
            break;
        }
    }
    Ok(())
}

fn bad(message: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}

fn read(input: &mut impl BufRead, output: &mut impl Write) -> io::Result<Option<Request>> {
    let mut lines = vec![];
    let mut head = input.take(64 * 1024);
    loop {
        let mut line = vec![];
        if head.read_until(b'\n', &mut line)? == 0 {
            return if lines.is_empty() { Ok(None) } else { Err(bad("the request ended early")) };
        }
        let line = String::from_utf8_lossy(&line).trim_end().to_string();
        match (line.is_empty(), lines.is_empty()) {
            (true, true) => {}
            (true, false) => break,
            _ => lines.push(line),
        }
    }
    let mut first = lines[0].split(' ');
    let (Some(method), Some(url)) = (first.next(), first.next()) else { return Err(bad("not a request")) };
    let headers = lines[1..].iter().filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().into(), v.trim().into())).collect();
    let mut request = Request { method: method.into(), url: url.into(), headers, body: vec![] };
    if request.header("Transfer-Encoding").is_some() {
        write(output, &Response::new(411, "text/plain", "The length of the content is missing"), false)?;
        return Err(bad("chunked content"));
    }
    if let Some(length) = request.header("Content-Length") {
        let length: u64 = length.parse().map_err(|_| bad("bad length"))?;
        if request.header("Expect").is_some_and(|v| v.eq_ignore_ascii_case("100-continue")) {
            output.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        }
        if input.take(length).read_to_end(&mut request.body)? as u64 != length {
            return Err(bad("the request ended early"));
        }
    }
    Ok(Some(request))
}

fn write(output: &mut impl Write, response: &Response, head_only: bool) -> io::Result<()> {
    let reason = match response.status {
        200 => "OK",
        302 => "Found",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Status",
    };
    let mut head = format!("HTTP/1.1 {} {reason}\r\nContent-Length: {}\r\n", response.status, response.body.len());
    for (name, value) in &response.headers {
        // A line break would start another header.
        head.push_str(&format!("{name}: {}\r\n", value.replace(['\r', '\n'], " ")));
    }
    head.push_str("\r\n");
    let mut bytes = head.into_bytes();
    if !head_only {
        bytes.extend_from_slice(&response.body);
    }
    output.write_all(&bytes)?;
    output.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_many_open_connections() {
        let listeners = listen(0);
        // Port 0 gives each address another port; one of them is enough here.
        let listener = listeners.unwrap().remove(0);
        let address = listener.local_addr().unwrap();
        serve(vec![listener], Arc::new(|r: Request| Response::new(200, "text/plain", [r.url.as_bytes(), b" ", &r.body].concat())));
        let mut open = vec![];
        for i in 0..40 {
            let mut stream = TcpStream::connect(address).unwrap();
            for part in ["a", "b"] {
                write!(stream, "POST /{i}{part} HTTP/1.1\r\nHost: x\r\ncontent-length: 2\r\n\r\nhi").unwrap();
                let mut buffer = [0; 1024];
                let n = stream.read(&mut buffer).unwrap();
                let text = String::from_utf8_lossy(&buffer[..n]).into_owned();
                assert!(text.starts_with("HTTP/1.1 200 OK\r\n") && text.ends_with(&format!("\r\n\r\n/{i}{part} hi")), "{text}");
            }
            open.push(stream);
        }
    }
}
