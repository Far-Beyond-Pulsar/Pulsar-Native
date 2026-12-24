//! The page, over HTTP on this machine: enough for one browser.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::seen::Seen;
use crate::world::{Server, PASSWORD};
use crate::{Options, Result};

const INDEX: &str = include_str!("index.html");
/// Largest request.
const MOST: usize = 256 * 1024;
const PATIENCE: Duration = Duration::from_secs(2);

/// Answers browsers between two steps of the game.
pub struct Site {
    listener: TcpListener,
    files: PathBuf,
    /// What a page is told to join.
    join: String,
    /// The page is told to leave.
    pub leave: bool,
    /// What a page said last that it sees.
    pub seen: Option<Seen>,
}

impl Site {
    /// `join` is the address players in a page go to.
    pub fn open(port: u16, files: &Path, join: &str) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", port))?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            files: files.to_owned(),
            join: serde_json::json!({ "address": join, "password": PASSWORD }).to_string(),
            leave: false,
            seen: None,
        })
    }

    pub fn address(&self) -> Result<SocketAddr> {
        Ok(self.listener.local_addr()?)
    }

    /// Answer who waits.
    pub fn turn(&mut self) {
        while let Ok((guest, _)) = self.listener.accept() {
            // One that breaks off is no reason to stop.
            let _ = self.answer(guest);
        }
    }

    fn answer(&mut self, mut guest: TcpStream) -> Result<()> {
        guest.set_nonblocking(false)?;
        guest.set_read_timeout(Some(PATIENCE))?;
        let (path, body) = read(&mut guest)?;
        let (kind, answer) = match path.as_str() {
            "/" => ("text/html", INDEX.as_bytes().to_vec()),
            "/join" => ("application/json", self.join.clone().into_bytes()),
            "/seen" => {
                self.seen = serde_json::from_slice(&body).ok();
                let word = if self.leave { "leave" } else { "" };
                ("text/plain", word.into())
            }
            "/page_player.js" => ("text/javascript", self.file("page_player.js")?),
            "/page_player_bg.wasm" => ("application/wasm", self.file("page_player_bg.wasm")?),
            _ => {
                guest.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")?;
                return Ok(());
            }
        };
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
             Cache-Control: no-store\r\nConnection: close\r\n\r\n",
            answer.len()
        );
        guest.write_all(head.as_bytes())?;
        guest.write_all(&answer)?;
        Ok(())
    }

    fn file(&self, name: &str) -> Result<Vec<u8>> {
        Ok(engine_fs::virtual_fs::read_file(&self.files.join(name))?)
    }
}

/// The path and the body of a request.
fn read(guest: &mut TcpStream) -> Result<(String, Vec<u8>)> {
    let (mut bytes, mut buffer) = (Vec::new(), [0; 16 * 1024]);
    let (path, begins, length) = loop {
        let end = bytes.windows(4).position(|four| four == b"\r\n\r\n");
        if let Some(end) = end {
            let head = String::from_utf8_lossy(&bytes[..end]).into_owned();
            let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
            let length = head.lines().find_map(|line| {
                let (name, value) = line.split_once(':')?;
                let is = name.eq_ignore_ascii_case("content-length");
                is.then(|| value.trim().parse::<usize>().ok()).flatten()
            });
            break (path, end + 4, length.unwrap_or(0));
        }
        more(guest, &mut bytes, &mut buffer)?;
    };
    while bytes.len() < begins + length {
        more(guest, &mut bytes, &mut buffer)?;
    }
    Ok((path, bytes.split_off(begins)))
}

fn more(guest: &mut TcpStream, bytes: &mut Vec<u8>, buffer: &mut [u8]) -> Result<()> {
    let read = guest.read(buffer)?;
    if read == 0 || bytes.len() + read > MOST {
        return Err("no whole request".into());
    }
    bytes.extend_from_slice(&buffer[..read]);
    Ok(())
}

/// Serve the world and the page until the program is ended.
pub fn serve(options: &Options, page: &Path) -> Result<()> {
    let mut server = Server::open(options.port)?;
    let join = format!("{}#{}", server.address, server.hash);
    let mut site = Site::open(options.http, page, &join)?;
    println!("Open http://{} in a browser", site.address()?);
    println!("Players join at {join}");
    loop {
        site.turn();
        server.go_on();
        server.game.tick_once();
        std::thread::sleep(Duration::from_millis(16));
    }
}
