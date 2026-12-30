use std::collections::HashSet;
use std::net::UdpSocket;
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::*;

/// How the two services stand; each test sets it, one test at a time.
static STAND: Mutex<[Readiness; 2]> = Mutex::new([Readiness::Off, Readiness::Off]);
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Service(usize, &'static str);

impl SessionService for Service {
    fn readiness(&self) -> Readiness {
        STAND.lock().unwrap()[self.0].clone()
    }

    fn host(&self, socket: UdpSocket, _: &Hosting) -> Result<End, HostError> {
        let why = "not in this test".to_owned();
        Err(HostError { why, socket })
    }

    fn takes(&self, address: &str) -> bool {
        address.starts_with(self.1)
    }

    fn join(&self, _: &str) -> Result<(End, SocketAddr), String> {
        Err("not in this test".to_owned())
    }
}

macro_rules! service {
    ($number:literal, $name:literal, $label:literal) => {
        inventory::submit! {
            SessionServiceRegistration {
                origin: pulsar_plugins::engine_origin!(),
                name: $name,
                label: $label,
                service: &Service($number, concat!($name, ":")),
            }
        }
    };
}
// Not in the order of their names.
service!(1, "second", "The Second");
service!(0, "first", "The First");

fn stand(first: Readiness, second: Readiness) -> MutexGuard<'static, ()> {
    let turn = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    *STAND.lock().unwrap() = [first, second];
    turn
}

fn name(wanted: &str) -> Result<Option<&'static str>, String> {
    Ok(chosen(wanted)?.map(|service| service.name))
}

#[test]
fn a_game_that_names_none_has_the_first_that_is_ready() {
    let _turn = stand(Readiness::Off, Readiness::Off);
    assert_eq!(name(""), Ok(None));
    drop(_turn);
    let _turn = stand(Readiness::Ready, Readiness::Ready);
    assert_eq!(name(""), Ok(Some("first")));
    assert_eq!(name(" none "), Ok(None));
    drop(_turn);
    let _turn = stand(Readiness::Failed("is not running".into()), Readiness::Ready);
    assert_eq!(name(""), Ok(Some("second")));
}

#[test]
fn a_service_that_is_wanted_and_cannot_be_had_says_why() {
    let down = Readiness::Failed("is not running".into());
    let _turn = stand(down, Readiness::Off);
    let why = Err("The First: is not running".to_owned());
    assert_eq!(name(""), why);
    assert_eq!(name("First"), why);
    assert_eq!(name("second"), Err("The Second is not set up".to_owned()));
    let error = name("third").unwrap_err();
    assert!(error.contains("`third`"), "{error}");
}

#[test]
fn an_address_is_for_the_service_that_takes_it() {
    let of = |address| service_of(address).map(|service| service.name);
    assert_eq!(of("second:12"), Some("second"));
    assert_eq!(of("127.0.0.1:7777"), None);
}

#[test]
fn every_peer_has_a_home_of_its_own() {
    let homes = [0, 1, 0xffff, 0x1_0000, 0xffff_ffff_ffff];
    let homes = homes.map(|number| pulsar_net::guard::customer(peer_address(number)));
    assert_eq!(HashSet::from(homes).len(), homes.len());
}
