//! What whoever runs a server says of its players: who is there, who must
//! leave and who may come back. A dedicated server hears it as lines on its
//! standard input (`server::stop`).

use super::orders::Order;
use super::refused::{is_identity, RefusedPlayers};

/// The lines a server takes, besides `stop`.
pub(crate) const HELP: &str = "`players`, `remove NUMBER [REASON]`, `refuse NUMBER|IDENTITY \
    [REASON]`, `allow IDENTITY`, `refused` and `stop`";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    /// Say who plays.
    Players,
    /// This player leaves; they may join again.
    Remove {
        player: u32,
        reason: String,
    },
    /// This player leaves and is not let in again.
    Refuse {
        player: u32,
        reason: String,
    },
    /// Whoever this is is not let in, here or not.
    RefuseIdentity {
        identity: String,
        reason: String,
    },
    Allow {
        identity: String,
    },
    /// Say who is refused.
    Refused,
}

impl Command {
    pub fn read(line: &str) -> Result<Self, String> {
        let next = |text: &str| -> (String, String) {
            let (word, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
            (word.to_owned(), rest.trim().to_owned())
        };
        let (command, rest) = next(line.trim());
        let (who, reason) = next(&rest);
        let number = || {
            let number = who.parse::<u32>().ok().filter(|number| *number > 0);
            number.ok_or_else(|| format!("`{who}` is not the number of a player: see `players`"))
        };
        Ok(match &*command {
            "players" => Self::Players,
            "refused" => Self::Refused,
            "remove" => Self::Remove {
                player: number()?,
                reason,
            },
            "refuse" if is_identity(&who) => Self::RefuseIdentity {
                identity: who.to_lowercase(),
                reason,
            },
            "refuse" => Self::Refuse {
                player: number()?,
                reason,
            },
            "allow" if is_identity(&who) => Self::Allow {
                identity: who.to_lowercase(),
            },
            "allow" => return Err(format!("`{who}` is not an identity: see `refused`")),
            _ => return Err(format!("`{command}` is not known, only {HELP}")),
        })
    }
}

/// A side that players join.
pub(super) trait Door {
    /// Who plays, by number, each with who they are once they proved it.
    fn who(&self) -> Vec<(u32, Option<String>)>;
    fn refused(&self) -> &RefusedPlayers;
    /// Tell the thread that talks to the players.
    fn tell(&self, order: Order);

    /// Do as `command` says. Returns what to tell whoever said it.
    fn obey(&self, command: Command) -> Result<String, String> {
        let is_here = |player: u32| match self.who().iter().any(|(there, _)| *there == player) {
            true => Ok(()),
            false => Err(format!("There is no player {player}")),
        };
        Ok(match command {
            Command::Players => {
                let who = self.who();
                let one = |(number, identity): &(u32, Option<String>)| {
                    let identity = identity.as_deref().unwrap_or("not known yet");
                    format!("{number} {identity}")
                };
                let all: Vec<_> = who.iter().map(one).collect();
                format!("{} players: {}", who.len(), all.join(", "))
            }
            Command::Refused => {
                let refused = self.refused().all();
                let one = |(identity, reason): (&String, &String)| format!("{identity} ({reason})");
                let all: Vec<_> = refused.iter().map(one).collect();
                format!("{} refused: {}", refused.len(), all.join(", "))
            }
            Command::Remove { player, reason } => {
                is_here(player)?;
                self.tell(Order::Remove {
                    player,
                    reason,
                    for_good: false,
                });
                format!("Player {player} is removed")
            }
            Command::Refuse { player, reason } => {
                is_here(player)?;
                self.tell(Order::Remove {
                    player,
                    reason,
                    for_good: true,
                });
                format!("Player {player} is removed and refused")
            }
            Command::RefuseIdentity { identity, reason } => {
                self.refused().refuse(&identity, &reason)?;
                format!("{identity} is refused")
            }
            Command::Allow { identity } => match self.refused().allow(&identity)? {
                true => format!("{identity} may join again"),
                false => return Err(format!("{identity} was not refused")),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_read_or_said_to_be_wrong() {
        let ann = "0123456789ABCDEF0123456789abcdef";
        let read = |line: &str| Command::read(line);
        assert_eq!(read(" players \r"), Ok(Command::Players));
        let (player, reason) = (12, "Being  rude".to_owned());
        assert_eq!(
            read("remove 12   Being  rude"),
            Ok(Command::Remove { player, reason })
        );
        let reason = String::new();
        assert_eq!(read("refuse 12"), Ok(Command::Refuse { player, reason }));
        let (identity, reason) = (ann.to_lowercase(), "Cheating".to_owned());
        assert_eq!(
            read(&format!("refuse {ann} Cheating")),
            Ok(Command::RefuseIdentity {
                identity: identity.clone(),
                reason
            })
        );
        assert_eq!(
            read(&format!("allow {ann}")),
            Ok(Command::Allow { identity })
        );
        for wrong in [
            "",
            "remove",
            "remove 0",
            "remove Ann",
            "refuse",
            "allow 12",
            "kick 1",
        ] {
            assert!(read(wrong).is_err(), "{wrong}");
        }
    }
}
