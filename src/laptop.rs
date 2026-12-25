//! Sends files to Laci on another laptop. The other side is the server in `phone`.

use std::fs::File;
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use crate::phone::{PORT, own_address, percent_encode};
use crate::secure::{DIGITS, call, nonce, seal};
use crate::task::{Outcome, Progress, cannot_read};

/// One that let us in before.
#[derive(Clone, PartialEq, Debug)]
pub struct Laptop {
    pub key: String,
    pub address: SocketAddr,
    /// Of its certificate.
    pub print: String,
    pub name: String,
}

const GONE: &str = "Laptop itu tidak menjawab. Pastikan Laci di sana terbuka dan siap menerima, dan Wi-Fi-nya sama.";
/// Long, because an old laptop may be busy with its disk.
const PATIENCE: Duration = Duration::from_secs(60);
/// For an address that should answer.
const KNOWN: Duration = Duration::from_secs(3);
/// More than any answer of Laci. Something else may be listening there.
const LONGEST_ANSWER: u64 = 64 << 10;

/// Of what is said between two devices. Goes up when an older Laci would no longer understand it,
/// here and in Laptop.java of laci-mobile.
pub const VERSION: u32 = 1;

/// Asks every address of the usual home or office network who is there.
pub fn find() -> Vec<(String, SocketAddr)> {
    // ponytail: only the 254 neighbours in the same /24. Larger networks type the address.
    let Ok(IpAddr::V4(own)) = own_address() else { return Vec::new() };
    let [a, b, c, me] = own.octets();
    let (next, found) = (AtomicU8::new(1), Mutex::new(Vec::new()));
    std::thread::scope(|scope| {
        for _ in 0..64 {
            scope.spawn(|| {
                loop {
                    let last = next.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1));
                    let Ok(last) = last else { break };
                    let address = SocketAddr::from(([a, b, c, last], PORT));
                    if last != me && let Some((name, ..)) = hello(address, Duration::from_secs(1)) {
                        found.lock().unwrap().push((name, address));
                    }
                }
            });
        }
    });
    let mut found = found.into_inner().unwrap();
    found.sort();
    found
}

/// Its name, the print of its certificate and its version. None of it is proven yet.
fn hello(address: SocketAddr, patience: Duration) -> Option<(String, String, u32)> {
    let (answer, print) = talk(address, None, patience, "GET /halo", 0, |_| Ok(())).ok()?;
    let (version, name) = greeting(&answer)?;
    Some((name, print, version))
}

/// "laci 1\nNAME", or nothing when it is not Laci.
fn greeting(answer: &str) -> Option<(u32, String)> {
    let (version, name) = answer.strip_prefix("laci ")?.split_once('\n')?;
    Some((version.parse().ok()?, name.chars().filter(|c| !c.is_control()).take(60).collect()))
}

fn same_version(theirs: u32) -> Outcome<()> {
    match theirs.cmp(&VERSION) {
        std::cmp::Ordering::Equal => Ok(()),
        std::cmp::Ordering::Less => Err("Laci di laptop itu versi lama. Perbarui dulu di sana.".into()),
        std::cmp::Ordering::Greater => Err("Laci di laptop ini versi lama. Perbarui dulu di sini.".into()),
    }
}

/// What the user types: "192.168.1.5:8765", or without the port.
pub fn parse_address(text: &str) -> Option<SocketAddr> {
    let text = text.trim().trim_start_matches("http://").trim_end_matches('/');
    text.parse().ok().or_else(|| Some(SocketAddr::new(text.parse().ok()?, PORT)))
}

/// With the code that is on its screen. From then on it knows this laptop.
pub fn meet(address: SocketAddr, code: &str) -> Outcome<(Laptop, String)> {
    // Twice, because busy Wi-Fi loses something now and then.
    let (name, print, version) = hello(address, KNOWN).or_else(|| hello(address, KNOWN)).ok_or(GONE)?;
    same_version(version)?;
    let (base, key) = prove(address, &print, code)?;
    Ok((Laptop { key: checked_key(&key)?, address, print, name }, checked_base(&base)?))
}

/// The other side of `phone::meet`. Fails when the laptop with this print does not know the code itself.
fn prove(address: SocketAddr, print: &str, code: &str) -> Outcome<(String, String)> {
    let digits: Vec<char> = code.chars().collect();
    if digits.len() != DIGITS {
        return Err("Kodenya 6 angka.".into());
    }
    let me = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Laptop".into());
    let (mut id, mut opens, mut theirs) = (String::new(), String::new(), String::new());
    for round in 0..=DIGITS {
        let mine = nonce()?;
        let next = digits.get(round).map_or(me.clone(), |digit| seal(&mine, "hp", round, *digit, print));
        let answer = post(address, print, "/kenal", format!("{id}\n{opens}\n{next}").as_bytes())?;
        let lines: Vec<&str> = answer.split('\n').collect();
        if round > 0 && seal(lines.get(1).ok_or(GONE)?, "laptop", round - 1, digits[round - 1], print) != theirs {
            return Err("Sambungan ini tidak aman, jadi dihentikan. Coba lagi dengan kode baru.".into());
        }
        if let [_, _, base, key] = lines[..] {
            return if round == DIGITS { Ok((base.into(), key.into())) } else { Err(GONE.into()) };
        }
        let [new_id, _, envelope] = lines[..] else { return Err(GONE.into()) };
        (id, opens, theirs) = (new_id.into(), mine, envelope.into());
    }
    Err(GONE.into())
}

/// The laptop may have another address than the last time.
pub fn meet_again(laptop: &Laptop) -> Outcome<(Laptop, String)> {
    let here = |address: SocketAddr| hello(address, KNOWN).filter(|(name, ..)| *name == laptop.name);
    let (address, (.., version)) = match here(laptop.address) {
        Some(there) => (laptop.address, there),
        None => {
            let address = find().into_iter().find(|(name, _)| *name == laptop.name).ok_or(GONE)?.1;
            (address, here(address).ok_or(GONE)?)
        }
    };
    same_version(version)?;
    // Only the laptop with the same certificate gets the key.
    let base = post(address, &laptop.print, "/masuk", laptop.key.as_bytes())?;
    Ok((Laptop { address, ..laptop.clone() }, checked_base(&base)?))
}

pub fn send(laptop: &Laptop, base: &str, files: &[PathBuf], progress: &Progress) -> Outcome<()> {
    let total: u64 = files.iter().filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum();
    let mut before = 0;
    for path in files {
        let mut file = File::open(path).map_err(|e| cannot_read(path, e))?;
        let size = file.metadata().map_err(|e| cannot_read(path, e))?.len();
        let name = path.file_name().unwrap_or(Path::new("file").as_os_str()).to_string_lossy();
        let line = format!("POST {base}kirim?nama={}", percent_encode(&name));
        talk(laptop.address, Some(&laptop.print), PATIENCE, &line, size, |stream| {
            let mut buffer = vec![0; 128 << 10];
            let mut left = size;
            while left > 0 {
                progress.at(before + size - left, total)?;
                let want = buffer.len().min(left as usize);
                let count = file.read(&mut buffer[..want]).map_err(|e| cannot_read(path, e))?;
                if count == 0 {
                    return Err(cannot_read(path, "ukurannya berubah"));
                }
                if stream.write_all(&buffer[..count]).is_err() {
                    return Ok(()); // it stopped listening, and its answer says why
                }
                left -= count as u64;
            }
            Ok(())
        })?;
        before += size;
    }
    Ok(())
}

fn post(address: SocketAddr, print: &str, path: &str, body: &[u8]) -> Outcome<String> {
    let write = |stream: &mut dyn Write| stream.write_all(body).map_err(|_| GONE.into());
    Ok(talk(address, Some(print), Duration::from_secs(8), &format!("POST {path}"), body.len() as u64, write)?.0)
}

/// One request to the laptop with this print, or to whoever is there. Gives the answer and the
/// print. Anything but a 200 is an error, with the text that came with it.
fn talk(
    address: SocketAddr,
    print: Option<&str>,
    patience: Duration,
    line: &str,
    size: u64,
    body: impl FnOnce(&mut dyn Write) -> Outcome<()>,
) -> Outcome<(String, String)> {
    let gone = |_: std::io::Error| GONE.to_owned();
    let stream = TcpStream::connect_timeout(&address, patience.min(Duration::from_secs(5))).map_err(gone)?;
    stream.set_read_timeout(Some(patience)).map_err(gone)?;
    stream.set_write_timeout(Some(patience)).map_err(gone)?;
    let (mut stream, print) = call(stream, print).map_err(gone)?;
    write!(stream, "{line} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\nContent-Length: {size}\r\n\r\n").map_err(gone)?;
    body(&mut stream)?;
    let _ = stream.flush();
    let mut answer = Vec::new();
    // A connection that ends rudely after its answer is fine.
    let _ = stream.take(LONGEST_ANSWER).read_to_end(&mut answer);
    let answer = String::from_utf8_lossy(&answer);
    let (head, text) = answer.split_once("\r\n\r\n").ok_or(GONE)?;
    match head.split(' ').nth(1) {
        Some("200") => Ok((text.to_owned(), print)),
        _ if text.is_empty() || text.len() > 200 => Err(GONE.into()),
        _ => Err(text.to_owned()),
    }
}

fn is_key(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// These go into requests and a file, so nothing else gets through.
fn checked_key(text: &str) -> Outcome<String> {
    if is_key(text) { Ok(text.into()) } else { Err(GONE.into()) }
}

fn checked_base(text: &str) -> Outcome<String> {
    let inner = text.strip_prefix('/').and_then(|t| t.strip_suffix('/'));
    if inner.is_some_and(is_key) { Ok(text.into()) } else { Err(GONE.into()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phone::{News, start};
    use crate::secure::Identity;
    use std::fs;
    use std::net::Ipv4Addr;

    #[test]
    fn versions() {
        assert_eq!(greeting("laci 12\nMEJA\t DEPAN"), Some((12, "MEJA DEPAN".into())));
        assert!(greeting("laci\nMEJA").is_none() && greeting("laci x\nMEJA").is_none() && greeting("<html>").is_none());
        assert!(same_version(VERSION).is_ok());
        assert!(same_version(VERSION + 1).unwrap_err().contains("di sini"));
        assert!(same_version(VERSION - 1).unwrap_err().contains("di sana"));
    }

    #[test]
    fn from_laptop_to_laptop() {
        let root = std::env::temp_dir().join(format!("laci-laptop-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let files = [root.join("Surat & é 100%.txt"), root.join("kosong.txt"), root.join("besar.bin")];
        fs::write(&files[0], "halo").unwrap();
        fs::write(&files[1], "").unwrap();
        fs::write(&files[2], vec![7u8; 3 << 20]).unwrap();
        let (tell, told) = std::sync::mpsc::channel();
        let there = start(Ipv4Addr::LOCALHOST.into(), Identity::new(), root.join("masuk"), vec![], move |n| drop(tell.send(n))).unwrap();
        let address = parse_address(&there.address).unwrap();
        let code = there.new_code().unwrap();
        let next = || match told.recv().unwrap() {
            News::Code(code) => code,
            _ => panic!("a new code was expected"),
        };
        // Right except for the last number.
        let wrong = format!("{}{}", &code[..5], if code.ends_with('0') { '1' } else { '0' });

        assert!(meet(address, &wrong).unwrap_err().contains("Kodenya salah"));
        let second = next().unwrap();
        assert!(second != code && meet(address, &code).unwrap_err().contains("Kodenya salah"), "a code is good for one try");
        // Someone in between shows another certificate, so the same code proves nothing.
        let third = next().unwrap();
        let there_print = hello(address, KNOWN).unwrap().1;
        assert!(prove(address, &"0".repeat(64), &third).is_err(), "nobody with that certificate");
        let mixed = |print: &str| post(address, &there_print, "/kenal", format!("\n\n{}", seal("ab", "hp", 0, third.chars().next().unwrap(), print)).as_bytes());
        let id = mixed(&"0".repeat(64)).unwrap().split('\n').next().unwrap().to_owned();
        assert!(post(address, &there_print, "/kenal", format!("{id}\nab\n{}", "0".repeat(64)).as_bytes()).is_err());
        let fourth = next().unwrap();
        let (laptop, base) = meet(address, &fourth).unwrap();
        assert!(next().is_some_and(|code| code != fourth));
        assert!(matches!(told.recv().unwrap(), News::Known(key, _) if key == laptop.key));
        there.end_code();
        assert_eq!(meet_again(&laptop).unwrap(), (laptop.clone(), base.clone()));
        assert!(meet_again(&Laptop { print: "0".repeat(64), ..laptop.clone() }).is_err(), "the key goes to no other laptop");
        send(&laptop, &base, &files, &Progress::default()).unwrap();
        for file in &files {
            assert_eq!(fs::read(root.join("masuk").join(file.file_name().unwrap())).unwrap(), fs::read(file).unwrap());
        }
        let stopped = Progress::default();
        stopped.stop();
        assert!(send(&laptop, &base, &files[2..], &stopped).is_err());
        assert!(send(&laptop, "/00000000000000000000000000000000/", &files[..1], &Progress::default()).is_err());
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(fs::read_dir(root.join("masuk")).unwrap().count(), 3, "nothing half finished stays");
        assert_eq!(parse_address(" http://192.168.1.5/ ").unwrap().to_string(), "192.168.1.5:8765");
        assert!(parse_address("laptop budi").is_none());
        fs::remove_dir_all(&root).unwrap();
    }
}
