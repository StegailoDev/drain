//! Work for several threads, of which only so much is under way that memory has its
//! limits.

use crate::error::{Result, err};
use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Mutex, PoisonError};

/// Does `work` with every item on so many threads, and passes the results on to `done`
/// in the order of the items. This thread has the next item ready for them. The first error
/// ends it.
pub fn in_order<T: Send, R: Send>(
    threads: u32,
    mut items: impl Iterator<Item = T>,
    work: impl Fn(T) -> Result<R> + Sync,
    mut done: impl FnMut(R) -> Result<()>,
) -> Result<()> {
    type Job<T, R> = (T, SyncSender<Result<R>>);
    let (give, take) = sync_channel::<Job<T, R>>(threads as usize);
    let take = Mutex::new(take);
    std::thread::scope(|scope| {
        // Dropped before the threads are waited for, which ends them.
        let give = give;
        for _ in 0..threads {
            let run = || {
                loop {
                    let job = take.lock().unwrap_or_else(PoisonError::into_inner).recv();
                    let Ok((item, reply)) = job else {
                        return;
                    };
                    let _ = reply.send(work(item));
                }
            };
            std::thread::Builder::new()
                .name("drain-pack".into())
                .spawn_scoped(scope, run)?;
        }
        let mut waiting: VecDeque<Receiver<Result<R>>> = VecDeque::new();
        loop {
            while waiting.len() <= threads as usize {
                let Some(item) = items.next() else {
                    break;
                };
                let (reply, result) = sync_channel(1);
                if give.send((item, reply)).is_err() {
                    return Err(err!(Other, "internal error"));
                }
                waiting.push_back(result);
            }
            let Some(first) = waiting.pop_front() else {
                return Ok(());
            };
            let result = first.recv();
            done(result.map_err(|_| err!(Other, "internal error"))??)?;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_order() {
        for threads in [1, 4] {
            let mut all = Vec::new();
            let slow = |n: u64| {
                std::thread::sleep(std::time::Duration::from_micros(n * 37 % 500));
                Ok(n * 2)
            };
            in_order(threads, 0..200, slow, |n| {
                all.push(n);
                Ok(())
            })
            .unwrap();
            assert!(all.iter().copied().eq((0..200).map(|n| n * 2)));
            let fails = |n| match n {
                50 => Err(err!(Other, "no")),
                n => Ok(n),
            };
            assert!(in_order(threads, 0.., fails, |_| Ok(())).is_err());
            assert!(in_order(threads, 0.., Ok, |_: u64| Err(err!(Other, "no"))).is_err());
        }
    }
}
