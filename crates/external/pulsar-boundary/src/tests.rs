//! Every receiver and lifetime form the macros take, filled by installing a
//! table directly, as a static build does.

mod api {
    pub mod boundary {
        crate::load! {
            library: "pulsar_boundary_test_never_loaded",
            entry: never_loaded,
            pub struct Api {
                pub counter: super::counter::CounterApi,
                pub borrowed: super::counter::BorrowedApi,
                pub free: super::counter::FreeApi,
                pub unchecked: super::counter::UncheckedApi,
            }
        }
    }

    pub mod counter {
        use super::boundary::api;

        pub struct Counter {
            pub names: Vec<String>,
            pub total: u32,
        }

        crate::boundary! {
            /// Methods.
            pub struct CounterApi via (api().counter);
            impl Counter {
                pub fn with_total(total: u32) -> Counter;
                /// Shared receiver.
                pub fn total(&self) -> u32;
                pub fn add(&mut self, amount: u32,);
                pub fn first(&self) -> Option<&str>;
                pub fn find<'a>(&'a self, prefix: &str) -> Option<&'a str>;
                pub fn push<'a>(&'a mut self, name: String) -> &'a mut String;
                pub fn into_names(self) -> Vec<String>;
                #[cfg(any())]
                pub fn compiled_out(&self);
            }
        }

        pub struct Borrowed<'a> {
            pub name: &'a str,
        }

        crate::boundary! {
            pub struct BorrowedApi via (api().borrowed);
            impl<'a> Borrowed<'a> {
                pub fn name<'s>(&'s self) -> &'s str;
                pub fn into_name(self) -> &'a str;
                pub fn pick<'b>(&'b self, other: &'b str) -> &'b str;
            }
        }

        crate::boundary! {
            pub struct UncheckedApi via (api().unchecked);
            unsafe free {
                pub unsafe fn read_at<'a>(values: &'a [u32], index: usize) -> &'a u32;
            }
        }

        crate::boundary! {
            pub struct FreeApi via (api().free);
            free {
                pub fn sum(values: &[u32]) -> u32;
                pub fn longest<'a>(left: &'a str, right: &'a str) -> &'a str;
                pub fn apply(value: u32, step: &mut dyn FnMut(u32) -> u32) -> u32;
            }
        }
    }
}

mod implementation {
    use super::api::counter::{Borrowed, BorrowedApi, Counter, CounterApi, FreeApi, UncheckedApi};

    unsafe fn read_at(values: &[u32], index: usize) -> &u32 {
        // SAFETY: the caller keeps `index` in bounds.
        unsafe { values.get_unchecked(index) }
    }

    fn name<'x>(this: &'x Borrowed<'_>) -> &'x str {
        this.name
    }
    fn into_name(this: Borrowed<'_>) -> &str {
        this.name
    }
    fn pick<'b>(_: &'b Borrowed<'_>, other: &'b str) -> &'b str {
        other
    }

    fn with_total(total: u32) -> Counter {
        Counter {
            names: Vec::new(),
            total,
        }
    }
    fn total(this: &Counter) -> u32 {
        this.total
    }
    fn add(this: &mut Counter, amount: u32) {
        this.total += amount;
    }
    fn first(this: &Counter) -> Option<&str> {
        this.names.first().map(String::as_str)
    }
    fn find<'a>(this: &'a Counter, prefix: &str) -> Option<&'a str> {
        this.names
            .iter()
            .map(String::as_str)
            .find(|name| name.starts_with(prefix))
    }
    fn push(this: &mut Counter, name: String) -> &mut String {
        this.names.push(name);
        this.names.last_mut().expect("just pushed")
    }
    fn into_names(this: Counter) -> Vec<String> {
        this.names
    }
    fn sum(values: &[u32]) -> u32 {
        values.iter().sum()
    }
    fn longest<'a>(left: &'a str, right: &'a str) -> &'a str {
        if left.len() >= right.len() {
            left
        } else {
            right
        }
    }
    fn apply(value: u32, step: &mut dyn FnMut(u32) -> u32) -> u32 {
        step(value)
    }

    pub static API: super::api::boundary::Api = super::api::boundary::Api {
        counter: CounterApi {
            with_total,
            total,
            add,
            first,
            find,
            push,
            into_names,
        },
        borrowed: BorrowedApi {
            name,
            into_name,
            pick,
        },
        unchecked: UncheckedApi { read_at },
        free: FreeApi {
            sum,
            longest,
            apply,
        },
    };
}

#[test]
fn every_form_calls_its_implementation_through_the_installed_table() {
    use api::counter::{apply, longest, sum, Borrowed, Counter};

    api::boundary::install(&implementation::API);
    let mut counter = Counter::with_total(3);
    counter.add(4);
    assert_eq!(counter.total(), 7);
    assert_eq!(counter.first(), None);
    counter.push("alpha".to_owned()).push('!');
    counter.push("beta".to_owned());
    assert_eq!(counter.first(), Some("alpha!"));
    let found = {
        let prefix = String::from("be");
        counter.find(&prefix)
    };
    assert_eq!(found, Some("beta"));
    assert_eq!(counter.into_names(), ["alpha!", "beta"]);
    assert_eq!(sum(&[1, 2, 3]), 6);
    // SAFETY: index 1 of two.
    assert_eq!(unsafe { api::counter::read_at(&[1, 2], 1) }, &2);
    let word = String::from("word");
    let borrowed = Borrowed { name: &word };
    assert_eq!(borrowed.name(), "word");
    assert_eq!(borrowed.pick("other"), "other");
    assert_eq!(borrowed.into_name(), "word");
    assert_eq!(longest("ab", "a"), "ab");
    let mut seen = 0;
    assert_eq!(
        apply(5, &mut |value| {
            seen = value;
            value * 2
        }),
        10
    );
    assert_eq!(seen, 5);

    let again = std::panic::catch_unwind(|| api::boundary::install(&implementation::API));
    assert!(again.is_err(), "a second table must be refused");
}

#[test]
fn a_load_is_reported_once_whether_the_report_is_registered_before_or_after() {
    use crate::{LoadNotice, LoadedLibrary};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static CALLS: AtomicUsize = AtomicUsize::new(0);
    fn count(library: &LoadedLibrary) {
        assert_eq!(library.name, "example_impl");
        CALLS.fetch_add(1, Ordering::SeqCst);
    }
    let library = || LoadedLibrary {
        name: "example_impl",
        path: std::path::PathBuf::from("example_impl"),
        took: std::time::Duration::ZERO,
    };

    let before = LoadNotice::new();
    before.on_load(count);
    assert_eq!(CALLS.load(Ordering::SeqCst), 0, "nothing is loaded yet");
    before.loaded(library());
    assert_eq!(CALLS.load(Ordering::SeqCst), 1);

    let after = LoadNotice::new();
    after.loaded(library());
    assert_eq!(CALLS.load(Ordering::SeqCst), 1, "nobody is listening yet");
    after.on_load(count);
    assert_eq!(CALLS.load(Ordering::SeqCst), 2);
}
