//! Wallet requests handled by the existing title-thread hook.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};

use super::PENDING;

/// The stock story wallet limit on the supported 1.0.2.1 build.
pub const WALLET_LIMIT: u32 = 20_000;

pub fn grant_that_fits(balance: u32, requested: u32) -> u32 {
    requested.min(WALLET_LIMIT.saturating_sub(balance))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Command {
    Read,
    Grant(u32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reply {
    Balance(u32),
    Full(u32),
    Submitted { previous: u32, amount: u32, transaction: u32 },
}

type Outcome = Result<Reply, String>;
static SUPPORTED: AtomicBool = AtomicBool::new(false);

pub fn set_supported(supported: bool) {
    SUPPORTED.store(supported, Ordering::Release);
}

pub fn supported() -> bool {
    SUPPORTED.load(Ordering::Acquire) && super::is_hooked()
}

pub struct Request {
    pub command: Command,
    reply: Sender<Outcome>,
}

impl Request {
    pub fn finish(self, outcome: Outcome) {
        PENDING.lock().unwrap_or_else(|e| e.into_inner()).handling_cash = false;
        let _ = self.reply.send(outcome);
    }
}

/// A requested grant never replaces a queued or executing request.
pub fn queue(command: Command) -> Result<Receiver<Outcome>, String> {
    if !supported() {
        return Err("Wallet controls require the supported build and the game-thread hook.".into());
    }
    enqueue(command)
}

fn enqueue(command: Command) -> Result<Receiver<Outcome>, String> {
    if let Command::Grant(amount) = command
        && !(1..=i32::MAX as u32).contains(&amount)
    {
        return Err("Enter a positive whole-dollar amount that fits in the wallet counter.".into());
    }
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    if pending.cash.is_some() || pending.handling_cash {
        return Err("A wallet request is already pending.".into());
    }
    let (reply, result) = mpsc::channel();
    pending.cash = Some(Request { command, reply });
    pending.publish();
    Ok(result)
}

pub fn take() -> Option<Request> {
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    let request = pending.cash.take()?;
    pending.handling_cash = true;
    pending.publish();
    Some(request)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grants_fit_the_remaining_wallet_capacity() {
        assert_eq!(grant_that_fits(0, 10_000), 10_000);
        assert_eq!(grant_that_fits(19_800, 10_000), 200);
        assert_eq!(grant_that_fits(WALLET_LIMIT, 1_000), 0);
        assert_eq!(grant_that_fits(WALLET_LIMIT + 1, 1_000), 0);
    }

    #[test]
    fn dispatch_is_one_shot_and_independent_of_a_held_teleport() {
        let _g = super::super::tests::TEST_LOCK.lock().unwrap();
        super::super::cancel_pending();
        assert!(enqueue(Command::Grant(0)).is_err());
        assert!(enqueue(Command::Grant(u32::MAX)).is_err());

        let receiver = enqueue(Command::Grant(1_000)).unwrap();
        assert!(enqueue(Command::Read).is_err());
        super::super::submit(1.0, 2.0, Some(3.0), 0.0, 1);
        assert!(super::super::step_pending().is_some());
        let request = take().unwrap();
        assert_eq!(request.command, Command::Grant(1_000));
        assert!(take().is_none());
        assert!(enqueue(Command::Read).is_err());
        let reply = Reply::Submitted { previous: 123, amount: 1_000, transaction: 4 };
        request.finish(Ok(reply));
        assert_eq!(receiver.try_recv(), Ok(Ok(reply)));

        assert!(super::super::has_pending(), "the held teleport still needs a tick");
        assert!(super::super::step_pending().is_some());
        assert!(!super::super::has_pending());

        let receiver = enqueue(Command::Read).unwrap();
        take().unwrap().finish(Err("no local player".into()));
        assert_eq!(receiver.try_recv(), Ok(Err("no local player".into())));
    }
}
