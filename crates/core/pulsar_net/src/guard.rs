//! What a server needs whom strangers send datagrams to: whether who asks is
//! where they say ([`Cookies`]), and how often they may ([`Admission`],
//! [`Allowance`]). A [`game::Host`](crate::game::Host) guards itself with these.

pub use crate::game::door::{customer, Admission, Allowance, Cookies, COOKIE};
pub use crate::game::{drain, MAX_READ};
