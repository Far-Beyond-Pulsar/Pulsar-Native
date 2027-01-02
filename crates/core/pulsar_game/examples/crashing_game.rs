//! A game that ends the way `CRASH` says: what `tests/crash_reports.rs` runs.
//! Its command line is any game's.

use pulsar_game::prelude::TickLoop;

fn main() {
    let log = pulsar_game::log::start();
    pulsar_game::standalone::set_game_version("4.5.6");
    pulsar_game::standalone::set_engine_version("1.2.3 (abcdef)");
    let code = pulsar_game::standalone::run(setup);
    drop(log);
    std::process::exit(code);
}

fn setup(_game: &mut TickLoop) -> Result<(), String> {
    let home = std::env::home_dir().unwrap_or_default();
    tracing::info!("a line of the log, about {}", home.join("notes").display());
    pulsar_std::print_string("a line a script printed");
    match std::env::var("CRASH").unwrap_or_default().as_str() {
        "panic" => std::thread::Builder::new()
            .name("wheels".into())
            .spawn(|| panic!("the left wheel came off"))
            .map_err(|error| error.to_string())?
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
        "caught" => drop(std::panic::catch_unwind(|| panic!("nothing much"))),
        "job" => {
            let (send, lost) = std::sync::mpsc::channel::<()>();
            rayon::spawn(move || {
                let _send = send;
                panic!("a wheel of the job came off");
            });
            assert!(lost.recv().is_err());
            let (send, done) = std::sync::mpsc::channel();
            rayon::spawn(move || send.send(()).expect("`done` is received below"));
            done.recv().map_err(|error| error.to_string())?;
        }
        "error" => return Err("there are no wheels".to_owned()),
        "native" => bad_read(std::hint::black_box(16)),
        _ => {}
    }
    Ok(())
}

#[inline(never)]
fn bad_read(address: usize) {
    // SAFETY: none: the address is no memory, which is the point.
    unsafe { (address as *const u32).read_volatile() };
}
