//! Crash as asked and print what was caught: `crash read|overflow|abort`,
//! on Linux also `ill|fpe|trap`, a signal that is sent and not a fault,
//! `unwatched` for a crash that nobody waits for, and on Windows write a dump
//! to a second argument. What `tests/caught.rs` runs, and a way to look at
//! another system by hand.

#![allow(clippy::print_stdout, reason = "what it prints is what it is for")]
#![cfg_attr(
    windows,
    expect(clippy::disallowed_methods, reason = "a file outside any project")
)]

fn main() {
    let how = std::env::args().nth(1).unwrap_or_default();
    println!("on: {}", pulsar_crash::system_name());
    let watch = pulsar_crash::watch().expect("this system is watched");
    let report = move || {
        let crash = watch.wait();
        println!("what: {}", crash.what);
        println!("thread: {}", crash.thread.as_deref().unwrap_or("-"));
        println!("{}", crash.stack);
        #[cfg(windows)]
        if let Some(path) = std::env::args_os().nth(2) {
            let written = std::fs::File::create(path).and_then(|file| crash.write_dump(&file));
            println!("dump: {written:?}");
        }
        println!("told");
    };
    if how != "unwatched" {
        std::thread::spawn(report);
        // The watcher has to be waiting.
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let crashed = std::thread::Builder::new()
        .name("wheel".into())
        .spawn(move || outer(&how))
        .expect("the thread starts")
        .join();
    println!("still here: {}", crashed.is_ok());
}

#[inline(never)]
fn outer(how: &str) {
    match how {
        "read" | "unwatched" => println!("{}", read(std::hint::black_box(16))),
        "overflow" => println!("{}", overflow(std::hint::black_box(1))),
        "abort" => std::process::abort(),
        #[cfg(target_os = "linux")]
        "ill" => send(libc::SIGILL),
        #[cfg(target_os = "linux")]
        "fpe" => send(libc::SIGFPE),
        #[cfg(target_os = "linux")]
        "trap" => send(libc::SIGTRAP),
        other => println!("not a way to crash: {other}"),
    }
}

#[inline(never)]
fn read(address: usize) -> u32 {
    // SAFETY: none: the address is no memory, which is the point.
    unsafe { (address as *const u32).read_volatile() }
}

#[inline(never)]
fn overflow(depth: u64) -> u64 {
    let room = std::hint::black_box([depth; 64]);
    if depth == 0 {
        return 0;
    }
    overflow(depth + 1) + room[1]
}

#[cfg(target_os = "linux")]
#[inline(never)]
fn send(signal: i32) {
    // SAFETY: sends this thread a signal, which is the point.
    unsafe { libc::raise(signal) };
}
