//! libgit2's network timeouts. They are one setting for the whole process, so
//! they hold for package fetches and for the editor's Git panel alike.

/// How long to wait for a server to accept a connection.
pub const GIT_CONNECT_TIMEOUT_MS: i32 = 15_000;
/// How long a connected server may stay silent. Git servers send a keepalive
/// every few seconds while they work, so this is not a limit on a transfer.
pub const GIT_SERVER_TIMEOUT_MS: i32 = 60_000;

/// Without these libgit2 waits forever on a server that stops answering.
/// Windows HTTPS goes through WinHTTP, which does not read them.
///
/// Every program that reaches a remote through libgit2 calls this once, at the
/// top of `main`. A library must not call it on first use: other threads may
/// be inside libgit2 by then.
///
/// # Safety
///
/// libgit2 reads and writes these without synchronisation. Call it while no
/// other thread can be using libgit2.
pub unsafe fn set_git_network_timeouts() -> Result<(), git2::Error> {
    // SAFETY: the caller keeps every other thread out of libgit2.
    unsafe {
        git2::opts::set_server_connect_timeout_in_milliseconds(GIT_CONNECT_TIMEOUT_MS)?;
        git2::opts::set_server_timeout_in_milliseconds(GIT_SERVER_TIMEOUT_MS)
    }
}
