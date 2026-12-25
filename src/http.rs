//! A small web server for the local network. One request for each connection, and hard
//! limits on everything that a stranger can send. Speaks HTTP to a browser and HTTPS to
//! Laci and its app on the same port: a browser would refuse our own certificate.

use std::io::{self, BufRead, BufReader, Cursor, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rustls::{ServerConfig, ServerConnection, StreamOwned};

use crate::secure::SafeServer;

// ponytail: one device can take all of them for a moment. Count per address if that happens.
const MOST_CONNECTIONS: usize = 48;
const LONGEST_HEAD: usize = 16 << 10;
const HEAD_TIME: Duration = Duration::from_secs(10);
/// Without a single byte moving.
const SILENCE: Duration = Duration::from_secs(30);
/// How long a refused upload is still read, because a browser only then looks at the answer.
const REFUSED: Duration = Duration::from_secs(10);

/// The first byte of a TLS connection. No HTTP request starts with it.
const TLS: u8 = 0x16;

enum Wire {
    Plain(TcpStream),
    Safe(Box<SafeServer>),
}

impl Wire {
    /// The handshake has to be over in time, also when it comes byte by byte.
    fn open(mut stream: TcpStream, config: Arc<ServerConfig>) -> io::Result<Self> {
        let mut first = [0];
        if stream.peek(&mut first)? == 0 || first[0] != TLS {
            return Ok(Self::Plain(stream));
        }
        let mut connection = ServerConnection::new(config).map_err(io::Error::other)?;
        let start = Instant::now();
        while connection.is_handshaking() {
            if start.elapsed() > HEAD_TIME {
                return Err(io::ErrorKind::TimedOut.into());
            }
            if connection.wants_write() {
                connection.write_tls(&mut stream)?;
            } else if connection.read_tls(&mut stream)? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            } else if let Err(error) = connection.process_new_packets() {
                // Tells the other side why.
                let _ = connection.write_tls(&mut stream);
                return Err(io::Error::other(error));
            }
        }
        Ok(Self::Safe(Box::new(StreamOwned::new(connection, stream))))
    }

    fn socket(&self) -> &TcpStream {
        match self {
            Self::Plain(stream) => stream,
            Self::Safe(stream) => &stream.sock,
        }
    }

    fn finish(&mut self) -> io::Result<()> {
        if let Self::Safe(stream) = self {
            stream.conn.send_close_notify();
            stream.flush()?;
        }
        self.socket().shutdown(std::net::Shutdown::Write)
    }
}

impl Read for Wire {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(stream) => stream.read(buffer),
            Self::Safe(stream) => stream.read(buffer),
        }
    }
}

impl Write for Wire {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        match self {
            Self::Plain(stream) => stream.write(buffer),
            Self::Safe(stream) => stream.write(buffer),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Plain(stream) => stream.flush(),
            Self::Safe(stream) => stream.flush(),
        }
    }
}

/// Reads as its body, never more than its size.
pub struct Request {
    /// Encrypted. Keys of devices and files of the laptop go no other way.
    pub safe: bool,
    pub post: bool,
    pub url: String,
    pub from: IpAddr,
    pub size: Option<u64>,
    left: u64,
    stream: BufReader<Wire>,
}

impl Read for Request {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = (&mut self.stream).take(self.left).read(buffer)?;
        self.left -= count as u64;
        Ok(count)
    }
}

pub struct Answer {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub size: u64,
    pub body: Box<dyn Read>,
}

impl Answer {
    pub fn text(status: u16, kind: &str, text: String) -> Self {
        let headers = vec![("Content-Type", format!("{kind}; charset=utf-8"))];
        Self { status, headers, size: text.len() as u64, body: Box::new(Cursor::new(text)) }
    }
}

/// Closes the port when dropped. Connections that are busy end by themselves.
pub struct Server {
    pub address: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // It sleeps until someone comes in.
        if TcpStream::connect_timeout(&self.address, Duration::from_secs(1)).is_ok()
            && let Some(thread) = self.thread.take()
        {
            let _ = thread.join();
        }
    }
}

pub fn serve(address: SocketAddr, config: Arc<ServerConfig>, answer: impl Fn(&mut Request) -> Answer + Send + Sync + 'static) -> io::Result<Server> {
    let listener = TcpListener::bind(address)?;
    let address = listener.local_addr()?;
    let stop = Arc::new(AtomicBool::new(false));
    let (stopped, answer, open) = (stop.clone(), Arc::new(answer), Arc::new(AtomicUsize::new(0)));
    let thread = thread::spawn(move || {
        loop {
            let connection = listener.accept();
            if stopped.load(Ordering::Relaxed) {
                break;
            }
            let Ok((stream, from)) = connection else {
                thread::sleep(Duration::from_millis(50));
                continue;
            };
            let place = Place(open.clone());
            if open.fetch_add(1, Ordering::Relaxed) >= MOST_CONNECTIONS {
                continue;
            }
            let (answer, config) = (answer.clone(), config.clone());
            thread::spawn(move || {
                let _place = place;
                let _ = talk(stream, config, from.ip(), &*answer);
            });
        }
    });
    Ok(Server { address, stop, thread: Some(thread) })
}

/// One of the connections. Is free again even when a broken file makes the thread panic.
struct Place(Arc<AtomicUsize>);

impl Drop for Place {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

fn talk(stream: TcpStream, config: Arc<ServerConfig>, from: IpAddr, answer: &dyn Fn(&mut Request) -> Answer) -> io::Result<()> {
    stream.set_read_timeout(Some(HEAD_TIME))?;
    stream.set_write_timeout(Some(SILENCE))?;
    let mut stream = BufReader::new(Wire::open(stream, config)?);
    let Some((post, url, size)) = read_head(&mut stream)? else {
        write_answer(stream.get_mut(), Answer::text(400, "text/plain", String::new()))?;
        return stream.get_mut().finish();
    };
    stream.get_ref().socket().set_read_timeout(Some(SILENCE))?;
    let safe = matches!(stream.get_ref(), Wire::Safe(_));
    let mut request = Request { safe, post, url, from, size, left: size.unwrap_or(0), stream };
    let result = answer(&mut request);
    let out = request.stream.get_mut();
    write_answer(out, result)?;
    let _ = out.finish();
    out.socket().set_read_timeout(Some(Duration::from_secs(2)))?;
    let start = Instant::now();
    let mut waste = [0; 16 << 10];
    while start.elapsed() < REFUSED && request.read(&mut waste)? > 0 {}
    Ok(())
}

/// POST or not, the address and the size of the body. `None` when it is no request that this
/// server understands.
fn read_head(stream: &mut BufReader<Wire>) -> io::Result<Option<(bool, String, Option<u64>)>> {
    let start = Instant::now();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let Some(&byte) = stream.fill_buf()?.first() else { return Ok(None) };
        stream.consume(1);
        head.push(byte);
        if head.len() > LONGEST_HEAD || start.elapsed() > HEAD_TIME {
            return Ok(None);
        }
    }
    let head = String::from_utf8_lossy(&head);
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let post = match first.next() {
        Some("GET") => false,
        Some("POST") => true,
        _ => return Ok(None),
    };
    let Some(url) = first.next().filter(|url| url.starts_with('/')) else { return Ok(None) };
    let mut size = None;
    let mut waits = false;
    for (name, value) in lines.filter_map(|line| line.split_once(':')) {
        match name.to_ascii_lowercase().as_str() {
            "content-length" => match value.trim().parse::<u64>() {
                Ok(length) => size = Some(length),
                Err(_) => return Ok(None),
            },
            "transfer-encoding" => return Ok(None),
            "expect" => waits = true,
            _ => {}
        }
    }
    if waits {
        stream.get_mut().write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        stream.get_mut().flush()?;
    }
    Ok(Some((post, url.to_owned(), size)))
}

fn write_answer(out: &mut Wire, answer: Answer) -> io::Result<()> {
    let mut head = format!("HTTP/1.1 {} .\r\nConnection: close\r\nContent-Length: {}\r\n", answer.status, answer.size);
    let always = [("X-Content-Type-Options", "nosniff"), ("Referrer-Policy", "no-referrer"), ("Cache-Control", "no-store")];
    for (name, value) in always {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    for (name, value) in &answer.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    out.write_all((head + "\r\n").as_bytes())?;
    let mut body = answer.body.take(answer.size);
    let mut buffer = vec![0; 128 << 10];
    loop {
        match body.read(&mut buffer)? {
            0 => return out.flush(),
            count => out.write_all(&buffer[..count])?,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strangers_cannot_break_it() {
        let any = SocketAddr::from(([127, 0, 0, 1], 0));
        let server = serve(any, crate::secure::Identity::new().config, |request| {
            if request.url == "/panik" {
                panic!("a broken picture");
            }
            Answer::text(200, "text/plain", format!("{:?} {}", request.size, request.url))
        })
        .unwrap();
        let address = server.address;
        let ask = |text: &[u8]| {
            let mut stream = TcpStream::connect(address).unwrap();
            stream.write_all(text).unwrap();
            let _ = stream.shutdown(std::net::Shutdown::Write);
            let mut out = Vec::new();
            let _ = stream.read_to_end(&mut out);
            String::from_utf8_lossy(&out).into_owned()
        };
        // The old server took as much memory as this says, and the whole app went down.
        for size in ["1000000000000000", "18446744073709551615"] {
            let answer = ask(format!("POST /a HTTP/1.1\r\nContent-Length: {size}\r\n\r\nx").as_bytes());
            assert!(answer.starts_with("HTTP/1.1 200") && answer.ends_with(&format!("Some({size}) /a")), "{answer}");
        }
        for bad in ["POST /a HTTP/1.1\r\nContent-Length: -1\r\n\r\n", "POST /a HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n", "PUT /a HTTP/1.1\r\n\r\n", "GET http://x/ HTTP/1.1\r\n\r\n", "\r\n\r\n"] {
            assert!(ask(bad.as_bytes()).starts_with("HTTP/1.1 400"), "{bad}");
        }
        assert!(!ask(b"\x16\x03\x01\x00\x05bukan TLS").contains("200"));
        assert!(!ask(&[b'a'; LONGEST_HEAD + 100]).contains("200"));
        for _ in 0..MOST_CONNECTIONS + 5 {
            assert_eq!(ask(b"GET /panik HTTP/1.1\r\n\r\n"), "");
        }
        assert!(ask(b"GET /b HTTP/1.1\r\n\r\n").ends_with("None /b"), "panics give their place back");
        let silent: Vec<_> = (0..MOST_CONNECTIONS).map(|_| TcpStream::connect(address).unwrap()).collect();
        thread::sleep(Duration::from_millis(200));
        assert_eq!(ask(b"GET /b HTTP/1.1\r\n\r\n"), "", "no more than the limit");
        drop(silent);
        drop(server);
        assert!(TcpListener::bind(address).is_ok(), "the port is free at once");
    }
}
