//! Places the helper beside this executable and says what happened: run it twice.

#![expect(
    clippy::print_stdout,
    reason = "an example run from a terminal: what it prints is its report"
)]

fn main() {
    println!("embedded: {}", pulsar_dialog_embed::is_embedded());
    println!("{:?}", pulsar_dialog_embed::ensure_helper());
}
