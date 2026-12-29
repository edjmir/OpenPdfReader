//! Work off the UI thread that a UI task waits for.
//!
//! Writing a document can take seconds, and a window that does not answer in
//! the meantime looks broken. [`run`] does the work on a thread of its own;
//! awaiting it inside `slint::spawn_local` leaves the window alive.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};

/// What the thread and the waiting task share.
struct Shared<T> {
    result: Option<T>,
    /// The thread is over, with or without a result.
    done: bool,
    waker: Option<Waker>,
}

fn lock<T>(shared: &Mutex<Shared<T>>) -> MutexGuard<'_, Shared<T>> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Wakes the task when the thread ends, however it ends.
struct Finish<T>(Arc<Mutex<Shared<T>>>);

impl<T> Drop for Finish<T> {
    fn drop(&mut self) {
        let waker = {
            let mut shared = lock(&self.0);
            shared.done = true;
            shared.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

/// A piece of work under way, see [`run`].
pub struct Work<T>(Arc<Mutex<Shared<T>>>);

impl<T> Future for Work<T> {
    type Output = Option<T>;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<T>> {
        let mut shared = lock(&self.0);
        if shared.done {
            return Poll::Ready(shared.result.take());
        }
        shared.waker = Some(context.waker().clone());
        Poll::Pending
    }
}

/// Starts `work` on a thread. The future gives its result, or `None` if the
/// thread could not start or stopped halfway.
pub fn run<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Work<T> {
    let shared = Arc::new(Mutex::new(Shared { result: None, done: false, waker: None }));
    let finish = Finish(shared.clone());
    let spawned = std::thread::Builder::new().name("background-work".to_owned()).spawn(move || {
        let result = work();
        lock(&finish.0).result = Some(result);
    });
    if let Err(error) = spawned {
        // The closure is gone and `finish` with it: the future is ready.
        eprintln!("could not start a thread: {error}");
    }
    Work(shared)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::mpsc;
    use std::task::Wake;
    use std::time::Duration;

    struct Signal(mpsc::SyncSender<()>);

    impl Wake for Signal {
        fn wake(self: Arc<Self>) {
            let _ = self.0.try_send(());
        }
    }

    /// Polls `work` whenever it is woken, until it is ready.
    fn wait<T>(mut work: Work<T>) -> Option<T> {
        let (sender, woken) = mpsc::sync_channel(1);
        let waker = Arc::new(Signal(sender)).into();
        loop {
            if let Poll::Ready(result) = Pin::new(&mut work).poll(&mut Context::from_waker(&waker)) {
                return result;
            }
            woken.recv_timeout(Duration::from_secs(10)).expect("the task is woken");
        }
    }

    #[test]
    fn the_result_arrives_from_another_thread() {
        let here = std::thread::current().id();
        let (go, gate) = mpsc::channel::<()>();
        let work = run(move || {
            gate.recv().unwrap();
            std::thread::current().id()
        });
        assert!(!lock(&work.0).done);
        go.send(()).unwrap();
        assert_ne!(wait(work).unwrap(), here);
    }

    #[test]
    fn work_that_stops_halfway_is_not_waited_for_for_ever() {
        assert_eq!(wait(run(|| -> u8 { panic!("on purpose") })), None);
    }
}
