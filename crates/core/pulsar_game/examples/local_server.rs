//! The dedicated server without a game's own code: the server of any content
//! folder, for trying out how servers are deployed (`scripts/local-zones.sh`).
//! A game's server is `pulsar package --server`.

fn main() {
    std::process::exit(pulsar_game::server::run(|_| Ok(())));
}
