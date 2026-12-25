//! Files to and from a phone on the same network, with only a browser on the phone.
//! Or another laptop. The address holds a random key; a code of six numbers leads to it.
//! A browser gets plain HTTP, and only what the user offers. Laci and its app use TLS
//! (`secure`), and only they can be remembered or look into the laptop.
//! The server lives as long as its window, unless the user wants it always ready.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};

use image::DynamicImage;
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};

use crate::archive::free_space;
use crate::http::{Answer, Request, Server, serve};
use crate::laptop::VERSION;
use crate::look::{self, Desk};
use crate::ops::{free_path, name_problem};
use crate::secure::{DIGITS, Identity, is_print, nonce, seal};
use crate::system::format_size;
use crate::task::{Outcome, Progress, cannot_write, write_file};
use crate::{pdf, pictures, scan};

const PAGE: &str = include_str!("../ui/hp.html");
const CODE_PAGE: &str = include_str!("../ui/kode.html");
/// Always the same when it is free, so the address can be typed and the app finds it.
pub const PORT: u16 = 8765;
/// A code of six numbers is only safe when nobody can try them all.
const TRIES: u32 = 5;
const LONGEST_TEXT: usize = 1 << 20;
const LARGEST_PHOTO: usize = 30 << 20;
/// Pages wait on the disk until the PDF is made.
const MOST_PAGES: usize = 200;

/// What another device brought.
pub enum News {
    File(PathBuf),
    Text(String),
    /// A device that may come back without a code: its key and its name.
    Known(String, String),
    /// The code that counts from now on. `None` after too many wrong ones.
    Code(Option<String>),
}

/// Runs until it is dropped.
pub struct Phone {
    /// With the key in it, for the QR code.
    pub url: String,
    /// Without the key: "192.168.1.5:8765". Needs the code.
    pub address: String,
    share: Arc<Share>,
    _server: Server,
}

impl Drop for Phone {
    fn drop(&mut self) {
        self.share.stop.store(true, Ordering::Relaxed);
        let scans = std::mem::take(&mut self.share.now.lock().unwrap().scans);
        scans.into_values().for_each(discard);
    }
}

fn discard(pages: Vec<PathBuf>) {
    pages.iter().for_each(|page| drop(fs::remove_file(page)));
}

impl Phone {
    /// What can be fetched from now on.
    pub fn offer(&self, files: Vec<PathBuf>) {
        self.share.now.lock().unwrap().files = files;
    }

    pub fn offer_text(&self, text: String) {
        self.share.now.lock().unwrap().text = text;
    }

    /// A new code, for as long as it is on screen.
    pub fn new_code(&self) -> Outcome<String> {
        let code = random_code()?;
        self.share.now.lock().unwrap().code = Some((code.clone(), TRIES));
        Ok(code)
    }

    pub fn end_code(&self) {
        self.share.now.lock().unwrap().code = None;
    }

    pub fn forget_devices(&self) {
        let mut now = self.share.now.lock().unwrap();
        now.known.clear();
        now.looking.clear();
    }

    /// These keys may look into the laptop from now on, and no others.
    pub fn let_look(&self, keys: Vec<String>, desk: Desk) {
        let mut now = self.share.now.lock().unwrap();
        now.looking = keys;
        now.desk = Some(Arc::new(desk));
    }
}

#[derive(Default)]
struct Now {
    files: Vec<PathBuf>,
    text: String,
    /// And how many wrong tries are left.
    code: Option<(String, u32)>,
    meeting: Option<Meeting>,
    known: Vec<String>,
    /// Those of them that may look into the laptop.
    looking: Vec<String>,
    desk: Option<Arc<Desk>>,
    /// Pages of the document that each device is photographing.
    scans: HashMap<IpAddr, Vec<PathBuf>>,
}

/// A device that is proving that it has the code, number by number.
struct Meeting {
    id: String,
    round: usize,
    /// What it handed over, still closed.
    theirs: String,
    /// Opens ours.
    nonce: String,
}

struct Share {
    print: String,
    /// "/key/", the start of every valid address.
    base: String,
    inbox: PathBuf,
    stop: AtomicBool,
    now: Mutex<Now>,
    news: Box<dyn Fn(News) + Send + Sync>,
}

/// What other devices send lands in `inbox`. The `known` keys get in without a code.
/// Windows asks once whether this program may be reached from the network.
pub fn start(address: IpAddr, identity: Identity, inbox: PathBuf, known: Vec<String>, news: impl Fn(News) + Send + Sync + 'static) -> Outcome<Phone> {
    let base = format!("/{}/", random_key()?);
    let now = Mutex::new(Now { known, ..Default::default() });
    let share = Arc::new(Share { print: identity.print, base, inbox, stop: AtomicBool::new(false), now, news: Box::new(news) });
    let open = |port| {
        let share = share.clone();
        serve(SocketAddr::new(address, port), identity.config.clone(), move |request| answer(request, &share))
    };
    let server = open(PORT).or_else(|_| open(0)).map_err(|e| format!("Sambungan tidak bisa dibuka. ({e})"))?;
    let address = server.address.to_string();
    let url = format!("http://{address}{}", share.base);
    Ok(Phone { url, address, share, _server: server })
}

/// The address other devices see. Nothing is sent: choosing a route is enough.
pub fn own_address() -> Outcome<IpAddr> {
    // For trying the window without opening a port to the network.
    if std::env::var_os("LACI_HP_LOKAL").is_some() {
        return Ok(IpAddr::V4(Ipv4Addr::LOCALHOST));
    }
    let find = || {
        let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
        socket.connect("192.0.2.1:9").ok()?;
        let address = socket.local_addr().ok()?.ip();
        (!address.is_unspecified() && !address.is_loopback()).then_some(address)
    };
    find().ok_or("Laptop ini tidak tersambung ke jaringan. Sambungkan ke Wi-Fi yang sama dengan HP.".into())
}

fn random_code() -> Outcome<String> {
    let mut bytes = [0u8; 4];
    random(&mut bytes)?;
    Ok(format!("{:06}", u32::from_le_bytes(bytes) % 1_000_000))
}

fn random_key() -> Outcome<String> {
    let mut bytes = [0u8; 16];
    random(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn random(bytes: &mut [u8]) -> Outcome<()> {
    unsafe { BCryptGenRandom(None, bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }
        .ok()
        .map_err(|e| format!("Sambungan tidak bisa dibuka. ({e})"))
}

fn answer(request: &mut Request, share: &Share) -> Answer {
    let url = request.url.clone();
    match (url.as_str(), request.post) {
        ("/", false) => page(CODE_PAGE),
        // The app asks every address in the network, and knows a laptop by this (`laptop::greeting`).
        ("/halo", false) => plain(200, format!("laci {VERSION}\n{}", std::env::var("COMPUTERNAME").unwrap_or_default())),
        ("/kenal", true) if request.safe => meet(request, share).map_or_else(|error| plain(403, error), |text| plain(200, text)),
        ("/masuk", true) => let_in(request, share).map_or_else(|error| plain(403, error), |text| plain(200, text)),
        // A wrong key gets the same answer as a wrong page.
        (url, post) => match (url.strip_prefix(&share.base), post) {
            (None, _) => plain(404, "Tidak ada".into()),
            (Some(""), false) => page(PAGE),
            (Some("isi"), false) => plain(200, offered(share)),
            // The address is the same for everyone, so these ask for the key of the phone each time.
            (Some("lihat"), true) if request.safe => look_in(request, share, false).unwrap_or_else(|error| plain(403, error)),
            (Some("lihat-ambil"), true) if request.safe => look_in(request, share, true).unwrap_or_else(|error| plain(403, error)),
            (Some(rest), true) => take(request, rest, share).map_or_else(|error| plain(400, error), |text| plain(200, text)),
            (Some(rest), false) => give(rest, share),
        },
    }
}

const NO_CODE: &str = "Buka \"Kirim lewat HP\" di laptop dulu, lalu coba lagi.";

/// The body is the code, or the key of a device that was here before. The answer is the address.
fn let_in(request: &mut Request, share: &Share) -> Outcome<String> {
    let given = text_of(request, 100)?.replace([' ', '\n', '\r'], "");
    let now = share.now.lock().unwrap();
    // An old key is no guess of the code.
    if given.len() == 32 {
        return if request.safe && now.known.contains(&given) { Ok(share.base.clone()) } else { Err(NO_CODE.into()) };
    }
    let right = now.code.as_ref().ok_or(NO_CODE)?.0 == given;
    drop(now);
    // In a browser it went over the air for all to read.
    let left = next_code(share, right)?;
    if right { Ok(share.base.clone()) } else { Err(wrong_code(left)) }
}

/// Each code is good for one try, right or wrong. Gives how many wrong tries are left.
fn next_code(share: &Share, right: bool) -> Outcome<u32> {
    let fresh = random_code()?;
    let mut now = share.now.lock().unwrap();
    now.meeting = None;
    let left = now.code.take().map_or(0, |(_, left)| if right { left } else { left - 1 });
    now.code = (left > 0).then_some((fresh, left));
    let code = now.code.as_ref().map(|c| c.0.clone());
    drop(now);
    (share.news)(News::Code(code));
    Ok(left)
}

fn wrong_code(left: u32) -> String {
    if left == 0 {
        return "Terlalu banyak salah. Tutup dan buka lagi jendelanya di laptop.".into();
    }
    "Kodenya salah. Ketik kode baru yang sekarang tampil di laptop.".into()
}

/// One step of `secure::seal`. Three lines come in: the id of this meeting (empty at first), what opens
/// the last envelope, and the next envelope, or in the end the name of the device.
/// Back go the id, what opens ours, and our next envelope, or in the end the address and a key.
fn meet(request: &mut Request, share: &Share) -> Outcome<String> {
    let body = text_of(request, 500)?;
    let mut lines = body.split('\n').map(str::trim);
    let mut line = || lines.next().unwrap_or_default().to_owned();
    let (id, opens, next) = (line(), line(), line());
    let mut now = share.now.lock().unwrap();
    let code = now.code.as_ref().ok_or(NO_CODE)?.0.clone();
    let digit = |round: usize| code.chars().nth(round).unwrap_or_default();
    let mut round = 0;
    let mut ours = String::new();
    if !id.is_empty() {
        let meeting = now.meeting.take_if(|m| m.id == id).ok_or("Ada perangkat lain yang sedang menyambung. Coba lagi.")?;
        if seal(&opens, "hp", meeting.round, digit(meeting.round), &share.print) != meeting.theirs {
            drop(now);
            return Err(wrong_code(next_code(share, false)?));
        }
        (round, ours) = (meeting.round + 1, meeting.nonce);
    }
    if round < DIGITS {
        if !is_print(&next) {
            return Err("Permintaan ini tidak dikenal. Perbarui Laci di kedua sisi.".into());
        }
        let id = if id.is_empty() { random_key()? } else { id };
        let nonce = nonce()?;
        let envelope = seal(&nonce, "laptop", round, digit(round), &share.print);
        now.meeting = Some(Meeting { id: id.clone(), round, theirs: next, nonce });
        return Ok(format!("{id}\n{ours}\n{envelope}"));
    }
    let name: String = next.chars().filter(|c| !c.is_control()).take(60).collect();
    let name = if name.is_empty() { "Perangkat".into() } else { name };
    let key = random_key()?;
    now.known.push(key.clone());
    drop(now);
    next_code(share, true)?;
    (share.news)(News::Known(key.clone(), name));
    Ok(format!("{id}\n{ours}\n{}\n{key}", share.base))
}

fn page(page: &str) -> Answer {
    let Ok(nonce) = random_key() else { return plain(500, String::new()) };
    let policy = format!(
        "default-src 'none'; style-src 'nonce-{nonce}'; script-src 'nonce-{nonce}'; img-src blob:; \
         connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
    );
    let mut answer = Answer::text(200, "text/html", page.replace("@NONCE@", &nonce));
    answer.headers.push(("Content-Security-Policy", policy));
    answer
}

/// {"files": [{"name", "size"}], "text"}
fn offered(share: &Share) -> String {
    let now = share.now.lock().unwrap();
    let files = now.files.iter().map(|path| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let size = format_size(path.metadata().map_or(0, |m| m.len()));
        format!("{{\"name\":{},\"size\":{}}}", quoted(&name), quoted(&size))
    });
    let files: Vec<String> = files.collect();
    format!("{{\"files\":[{}],\"text\":{}}}", files.join(","), quoted(&now.text))
}

/// As a string in JSON.
fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out + "\""
}

/// The address ends in the number and the name, because the list may have changed.
fn give(rest: &str, share: &Share) -> Answer {
    let find = || {
        let (number, name) = rest.strip_prefix("ambil/")?.split_once("?nama=")?;
        let path = share.now.lock().unwrap().files.get(number.parse::<usize>().ok()?)?.clone();
        let real = path.file_name()?.to_string_lossy().into_owned();
        let file = File::open(&path).ok().filter(|_| percent_decode(name) == real)?;
        whole(file, &real)
    };
    find().unwrap_or_else(|| plain(404, "File ini tidak ada lagi di laptop".into()))
}

fn whole(file: File, name: &str) -> Option<Answer> {
    let size = file.metadata().ok()?.len();
    let headers = vec![("Content-Type", "application/octet-stream".into()), ("Content-Disposition", disposition(name))];
    Some(Answer { status: 200, headers, size, body: Box::new(file) })
}

/// The body is the key, a path and perhaps what to search for, each on its own line.
/// An error here means not allowed; anything else that goes wrong is answered with 404.
fn look_in(request: &mut Request, share: &Share, fetch: bool) -> Outcome<Answer> {
    let body = text_of(request, 70_000)?;
    let mut lines = body.split('\n');
    let mut line = || lines.next().unwrap_or_default();
    let (key, path, query) = (line(), line(), line());
    let desk = {
        let now = share.now.lock().unwrap();
        let allowed = |keys: &[String]| keys.iter().any(|k| k == key);
        let desk = now.desk.clone().filter(|_| allowed(&now.known) && allowed(&now.looking));
        desk.ok_or("HP ini belum boleh melihat file. Di laptop buka Laci, Pengaturan, HP dan laptop yang kenal, lalu nyalakan HP ini.")?
    };
    let made = if fetch {
        look::open(&desk, path).and_then(|(file, name)| whole(file, &name).ok_or("File ini tidak bisa dibuka.".into()))
    } else {
        let found = if query.trim().is_empty() { look::list(&desk, path).map(|l| (l, false)) } else { look::search(&desk, path, query) };
        found.map(|(items, more)| {
            let item = |i: look::Item| {
                let (name, path, about) = (quoted(&i.name), quoted(&i.path), quoted(&i.about));
                format!("{{\"name\":{name},\"path\":{path},\"about\":{about},\"folder\":{}}}", i.folder)
            };
            let json = |items: Vec<look::Item>| items.into_iter().map(item).collect::<Vec<_>>().join(",");
            let mut text = format!("{{\"items\":[{}],\"more\":{more}", json(items));
            // An older app does not look at these.
            if path.is_empty() && query.trim().is_empty() {
                let (recent, pins) = look::shortcuts(&desk);
                text += &format!(",\"recent\":[{}],\"pins\":[{}]", json(recent), json(pins));
            }
            plain(200, text + "}")
        })
    };
    Ok(made.unwrap_or_else(|error| plain(404, error)))
}

/// Something that a device sends.
fn take(request: &mut Request, rest: &str, share: &Share) -> Outcome<String> {
    if let Some(name) = rest.strip_prefix("kirim?nama=") {
        let path = receive(request, &percent_decode(name), share)?;
        (share.news)(News::File(path));
        return Ok("Sampai".into());
    }
    if let Some(corners) = rest.strip_prefix("pindai?sudut=") {
        return add_scan(request, corners, share);
    }
    match rest {
        "teks" => {
            (share.news)(News::Text(text_of(request, LONGEST_TEXT)?));
            Ok("Sampai".into())
        }
        // A new document: what is left of one that was never finished goes away.
        "pindai-baru" => {
            discard(share.now.lock().unwrap().scans.remove(&request.from).unwrap_or_default());
            Ok("Siap".into())
        }
        "jadi-pdf" => {
            let pages = share.now.lock().unwrap().scans.remove(&request.from).unwrap_or_default();
            if pages.is_empty() {
                return Err("Belum ada halaman".into());
            }
            let target = free_path(&share.inbox, "Pindaian", "pdf");
            let made = pdf::pictures_into(&pages, &target, &Progress::default());
            discard(pages);
            let path = made?;
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            (share.news)(News::File(path));
            Ok(name)
        }
        _ => Err("Tidak bisa".into()),
    }
}

/// Answers with the number of pages so far.
fn add_scan(request: &mut Request, corners: &str, share: &Share) -> Outcome<String> {
    let numbers: Vec<f32> = corners.split(',').filter_map(|n| n.parse().ok()).collect();
    let [x1, y1, x2, y2, x3, y3, x4, y4] = numbers[..] else { return Err("Sudut kertas tidak jelas".into()) };
    if share.now.lock().unwrap().scans.get(&request.from).is_some_and(|pages| pages.len() >= MOST_PAGES) {
        return Err(format!("Paling banyak {MOST_PAGES} halaman. Jadikan PDF dulu."));
    }
    let photo = bytes_of(request, LARGEST_PHOTO)?;
    let photo = pictures::from_bytes(&photo).ok_or("Foto ini tidak bisa dibuka")?;
    let page = DynamicImage::ImageRgb8(scan::page(&photo, [(x1, y1), (x2, y2), (x3, y3), (x4, y4)]));
    let bytes = pictures::to_jpeg(&page, 82).map_err(|e| e.to_string())?;
    fs::create_dir_all(&share.inbox).map_err(cannot_write)?;
    let path = std::env::temp_dir().join(format!("laci-pindai-{}.jpg", random_key()?));
    fs::write(&path, bytes).map_err(cannot_write)?;
    let mut now = share.now.lock().unwrap();
    let pages = now.scans.entry(request.from).or_default();
    pages.push(path);
    Ok(pages.len().to_string())
}

fn bytes_of(request: &mut Request, limit: usize) -> Outcome<Vec<u8>> {
    let mut bytes = Vec::new();
    let read = request.take(limit as u64 + 1).read_to_end(&mut bytes);
    read.map_err(|_| "Sambungan terputus")?;
    if bytes.len() > limit { Err("Terlalu besar".into()) } else { Ok(bytes) }
}

fn text_of(request: &mut Request, limit: usize) -> Outcome<String> {
    Ok(String::from_utf8_lossy(&bytes_of(request, limit)?).into_owned())
}

fn receive(request: &mut Request, name: &str, share: &Share) -> Outcome<PathBuf> {
    let size = request.size.ok_or("Ukuran file tidak diketahui")?;
    fs::create_dir_all(&share.inbox).map_err(cannot_write)?;
    // Leave some space, a full system drive makes Windows unstable.
    if free_space(&share.inbox).is_some_and(|free| size.saturating_add(500 << 20) > free) {
        return Err("Penyimpanan laptop tidak cukup".into());
    }
    let name = safe_name(name);
    let name = Path::new(&name);
    let stem = name.file_stem().unwrap_or_default().to_string_lossy();
    let extension = name.extension().unwrap_or_default().to_string_lossy();
    // ponytail: two phones sending the same name in the same instant collide; the rename then fails and says so.
    let target = free_path(&share.inbox, &stem, &extension);
    write_file(&target, |out| {
        let mut left = size;
        let mut buffer = vec![0; 128 << 10];
        while left > 0 {
            if share.stop.load(Ordering::Relaxed) {
                return Err("Jendela di laptop sudah ditutup".into());
            }
            let count = request.read(&mut buffer).map_err(|_| "Sambungan terputus")?;
            if count == 0 {
                return Err("Sambungan terputus".into());
            }
            out.write_all(&buffer[..count]).map_err(cannot_write)?;
            left = left.saturating_sub(count as u64);
        }
        Ok(())
    })
}

/// The name comes from another device, so only a plain file name gets through.
fn safe_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String =
        last.chars().filter(|c| !c.is_control()).map(|c| if ":*?\"<>|".contains(c) { '_' } else { c }).take(150).collect();
    let clean = clean.trim().trim_end_matches(['.', ' ']);
    if name_problem(clean).is_some() { format!("file {clean}").trim().to_owned() } else { clean.to_owned() }
}

fn disposition(name: &str) -> String {
    let ascii: String =
        name.chars().map(|c| if c.is_ascii_graphic() && !"\"\\%;".contains(c) || c == ' ' { c } else { '_' }).collect();
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{}", percent_encode(name))
}

pub fn percent_encode(name: &str) -> String {
    name.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-._".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let hex = bytes.get(at + 1..at + 3).and_then(|h| std::str::from_utf8(h).ok());
        match hex.filter(|_| bytes[at] == b'%').and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(byte) => {
                out.push(byte);
                at += 3;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn plain(status: u16, text: String) -> Answer {
    Answer::text(status, "text/plain", text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::{Duration, Instant};
    use std::net::TcpStream;

    /// Only this computer, so the tests never open a port to the network.
    const HERE: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

    fn ask(url: &str, method: &str, path: &str, body: &[u8]) -> String {
        let host = url.trim_start_matches("http://").split('/').next().unwrap();
        let mut stream = TcpStream::connect(host).unwrap();
        write!(stream, "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: {}\r\n\r\n", body.len()).unwrap();
        stream.write_all(body).unwrap();
        let mut out = Vec::new();
        let _ = stream.read_to_end(&mut out);
        String::from_utf8_lossy(&out).into_owned()
    }

    fn ask_safely(url: &str, path: &str, body: &[u8]) -> String {
        let host = url.trim_start_matches("http://").split('/').next().unwrap();
        let (mut stream, _) = crate::secure::call(TcpStream::connect(host).unwrap(), None).unwrap();
        write!(stream, "POST {path} HTTP/1.1\r\nContent-Length: {}\r\n\r\n", body.len()).unwrap();
        stream.write_all(body).unwrap();
        stream.flush().unwrap();
        let mut out = Vec::new();
        let _ = stream.read_to_end(&mut out);
        String::from_utf8_lossy(&out).into_owned()
    }

    #[test]
    fn send_fetch_and_refuse() {
        let root = std::env::temp_dir().join(format!("laci-hp-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let offered = root.join("Laporan & é.txt");
        fs::write(&offered, "isi laporan").unwrap();
        let (tell, told) = std::sync::mpsc::channel();
        let known = "0123456789abcdef0123456789abcdef".to_owned();
        let phone = start(HERE, Identity::new(), root.join("masuk"), vec![known.clone()], move |news| drop(tell.send(news))).unwrap();
        phone.offer(vec![offered]);
        phone.offer_text("baris \"satu\"\n\\dua".into());
        let base = phone.url.splitn(4, '/').nth(3).map(|p| format!("/{p}")).unwrap();
        let body = |answer: String| answer.split_once("\r\n\r\n").map(|p| p.1.to_owned()).unwrap();

        assert!(ask(&phone.url, "GET", &base, b"").contains("nosniff"));
        let list = body(ask(&phone.url, "GET", &format!("{base}isi"), b""));
        assert_eq!(list, r#"{"files":[{"name":"Laporan & é.txt","size":"11 B"}],"text":"baris \"satu\"\u000a\\dua"}"#);
        assert!(ask(&phone.url, "GET", &format!("{base}ambil/0?nama=Laporan%20%26%20%C3%A9.txt"), b"").ends_with("isi laporan"));
        for path in ["/isi", "/salah/", "/salah/ambil/0"] {
            assert!(ask(&phone.url, "GET", path, b"").starts_with("HTTP/1.1 404"), "{path}");
        }
        for path in ["ambil/0", "ambil/0?nama=lain.txt", "ambil/1?nama=x", "ambil/-1", "ambil/..%2f..%2fx", "../x"] {
            assert!(ask(&phone.url, "GET", &format!("{base}{path}"), b"").starts_with("HTTP/1.1 404"), "{path}");
        }

        // Getting in: a known device always, but never in the open, and others with the code while it is shown.
        let enter = |text: &str| ask(&phone.url, "POST", "/masuk", text.as_bytes());
        let safely = |path: &str, text: &str| ask_safely(&phone.url, path, text.as_bytes());
        assert!(!ask(&phone.url, "GET", "/", b"").contains(base.trim_matches('/')), "the key must not leak");
        assert_eq!(body(safely("/masuk", &known)), base);
        assert!(enter(&known).contains("403"), "no key in the open");
        assert!(ask(&phone.url, "POST", "/kenal", format!("\n\n{}", "0".repeat(64)).as_bytes()).contains("404"));
        assert!(enter("000000").contains("403"), "no code is shown yet");
        let next = || match told.recv().unwrap() {
            News::Code(code) => code,
            _ => panic!("a new code was expected"),
        };
        let code = phone.new_code().unwrap();
        assert_eq!(body(enter(&code)), base);
        let mut code = next().unwrap();
        for _ in 0..TRIES * 2 {
            assert!(enter(&"f".repeat(32)).contains("403"), "an old key costs no tries");
        }
        for left in (0..TRIES).rev() {
            assert!(enter("salah").contains("403"));
            let fresh = next();
            assert_eq!(fresh.is_some(), left > 0);
            code = fresh.unwrap_or(code);
        }
        assert!(enter(&code).contains("403"), "no code is left after too many tries");
        let key = "e".repeat(32);
        let key = key.as_str();

        // Looking into the folders: only with a key that may, and only while it may.
        let look = |what: &str, key: &str, path: &str| safely(&format!("{base}{what}"), &format!("{key}\n{path}"));
        fs::create_dir(root.join("Sematan")).unwrap();
        let desk = || {
            let (file, pin) = (root.join("Laporan & é.txt"), root.join("Sematan"));
            look::Desk { recent: Box::new(move || vec![file.clone()]), pins: Box::new(move || vec![pin.clone()]), ..look::desk_of(vec![("Documents", root.clone())]) }
        };
        assert!(look("lihat", key, "").contains("403"), "off until the user allows it");
        phone.let_look(vec![known.clone()], desk());
        for stranger in [key, "", "salah"] {
            let refused = look("lihat", stranger, "");
            assert!(refused.contains("403") && !refused.contains("recent") && !refused.contains("Laporan"));
            assert!(look("lihat-ambil", stranger, "Documents/Laporan & é.txt").contains("403"));
        }
        let first = body(look("lihat", &known, ""));
        assert!(first.starts_with(r#"{"items":[{"name":"Documents","path":"Documents","about":"","folder":true}],"more":false,"#), "an older app reads this");
        assert!(first.contains(r#""recent":[{"name":"Laporan & é.txt","path":"Documents/Laporan & é.txt","about":"11 B, "#));
        assert!(first.ends_with(r#""pins":[{"name":"Sematan","path":"Documents/Sematan","about":"","folder":true}]}"#));
        assert!(!look("lihat", &known, "Documents").contains("recent") && !look("lihat", &known, "\nlaporan").contains("recent"));
        assert!(look("lihat", &known, "Documents").contains(r#""path":"Documents/Laporan & é.txt""#));
        assert!(look("lihat", &known, "\nlaporan").contains(r#""about":"Di Documents""#));
        assert!(look("lihat-ambil", &known, "Documents/Laporan & é.txt").ends_with("isi laporan"));
        assert!(look("lihat-ambil", &known, "Documents/../x").contains("404"));
        for change in ["hapus", "ganti", "lihat-hapus", "lihat-kirim?nama=x"] {
            assert!(look(change, &known, "Documents/Laporan & é.txt").contains("400"), "{change}");
        }
        assert_eq!(fs::read(root.join("Laporan & é.txt")).unwrap(), b"isi laporan");
        let open = ask(&phone.url, "POST", &format!("{base}lihat"), known.as_bytes());
        assert!(open.contains("400"), "nobody looks in the open");
        phone.let_look(Vec::new(), desk());
        assert!(look("lihat", &known, "").contains("403"));

        phone.forget_devices();
        assert!(safely("/masuk", &known).contains("403"));

        assert!(ask(&phone.url, "POST", &format!("{base}teks"), "halo é".as_bytes()).contains("Sampai"));
        assert!(matches!(told.recv().unwrap(), News::Text(t) if t == "halo é"));
        let photo = pictures::to_jpeg(&DynamicImage::new_rgb8(300, 400), 80).unwrap();
        let scan = |corners: &str| ask(&phone.url, "POST", &format!("{base}pindai?sudut={corners}"), &photo);
        assert!(scan("0,0,1,0").contains("400"));
        assert_eq!(body(scan("0,0,1,0,1,1,0,1")), "1");
        ask(&phone.url, "POST", &format!("{base}pindai-baru"), b"");
        assert_eq!(body(scan("0,0,1,0,1,1,0,1")), "1");
        assert_eq!(body(scan("0,0,1,0,1,1,0,1")), "2");
        assert_eq!(body(ask(&phone.url, "POST", &format!("{base}jadi-pdf"), b"")), "Pindaian.pdf");
        assert_eq!(pdf::page_count(&root.join("masuk/Pindaian.pdf")).unwrap(), 2);
        fs::remove_file(root.join("masuk/Pindaian.pdf")).unwrap();

        let send = |name: &str| ask(&phone.url, "POST", &format!("{base}kirim?nama={name}"), b"dari hp");
        assert!(send("foto%20%C3%A9.jpg").starts_with("HTTP/1.1 200"));
        assert!(send("foto%20%C3%A9.jpg").starts_with("HTTP/1.1 200"));
        assert!(send("..%2F..%5Ckeluar.txt").starts_with("HTTP/1.1 200"));
        let mut names: Vec<_> =
            fs::read_dir(root.join("masuk")).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(names, ["foto é (2).jpg", "foto é.jpg", "keluar.txt"]);
        assert_eq!(fs::read(root.join("masuk/keluar.txt")).unwrap(), b"dari hp");
        fs::remove_dir_all(root).unwrap();
    }

    /// For trying a real phone over a cable: `adb reverse tcp:PORT tcp:PORT`, then open the address.
    /// LACI_HP is a folder: its files are offered, and "masuk" in it receives.
    #[test]
    #[ignore]
    fn serve_for_a_phone() {
        let root = PathBuf::from(std::env::var("LACI_HP").unwrap());
        let offered = fs::read_dir(&root).unwrap().map(|f| f.unwrap().path()).filter(|p| p.is_file()).collect();
        // Coba.java knows this key. "laptop" in the folder is what a phone may look into.
        let key = "0123456789abcdef0123456789abcdef".to_owned();
        let (tell, told) = std::sync::mpsc::channel();
        let phone = start(HERE, Identity::new(), root.join("masuk"), vec![key.clone()], move |news| match news {
            News::File(path) => println!("diterima {}", path.display()),
            News::Text(text) => println!("teks {text}"),
            News::Code(code) => println!("kode baru {}", code.unwrap_or_default()),
            News::Known(key, name) => {
                println!("kenal {name}");
                let _ = tell.send(key);
            }
        })
        .unwrap();
        let (mut keys, laptop) = (vec![key], root.join("laptop"));
        let desk = || {
            let (documents, pinned) = (laptop.join("Documents"), laptop.join("D/Kantor"));
            let recent = move || fs::read_dir(&documents).into_iter().flatten().flatten().map(|f| f.path()).collect();
            let places = ["Desktop", "Documents", "Downloads", "Pictures", "D:"].map(|f| (f, laptop.join(f.trim_end_matches(':'))));
            look::Desk { recent: Box::new(recent), pins: Box::new(move || vec![pinned.clone()]), ..look::desk_of(places.to_vec()) }
        };
        phone.let_look(keys.clone(), desk());
        phone.offer(offered);
        phone.offer_text("Teks dari laptop".into());
        println!("{} kode {}", phone.url, phone.new_code().unwrap());
        let _ = std::io::stdout().flush();
        let end = Instant::now() + Duration::from_secs(std::env::var("LACI_LAMA").ok().and_then(|n| n.parse().ok()).unwrap_or(75));
        // A new phone is refused at first, as if somebody still has to allow it.
        while let Ok(key) = told.recv_timeout(end.saturating_duration_since(Instant::now())) {
            thread::sleep(Duration::from_secs(15));
            keys.push(key);
            phone.let_look(keys.clone(), desk());
            println!("boleh lihat");
        }
    }

    #[test]
    fn names_from_outside() {
        for (given, expected) in [("a.txt", "a.txt"), ("C:\\x\\con", "file con"), ("", "file"), ("a:b?.txt", "a_b_.txt"), ("...", "file")] {
            assert_eq!(safe_name(given), expected);
        }
    }
}
