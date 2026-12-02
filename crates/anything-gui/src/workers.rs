//! Small background-thread helpers for the user interface.
//!
//! The interface must never wait for the index, so every lookup that can
//! take more than a few microseconds runs on one of these workers and the
//! result is picked up on a later frame.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};

struct LatestState<J> {
    job: Option<J>,
    stop: bool,
}

/// A worker thread for which only the most recently submitted job matters:
/// submitting replaces a job that has not started yet.
pub struct Latest<J: Send + 'static> {
    shared: Arc<(Mutex<LatestState<J>>, Condvar)>,
}

impl<J: Send + 'static> Latest<J> {
    pub fn spawn(name: &str, mut run: impl FnMut(J) + Send + 'static) -> Latest<J> {
        let shared = Arc::new((
            Mutex::new(LatestState {
                job: None,
                stop: false,
            }),
            Condvar::new(),
        ));
        let thread_shared = shared.clone();
        std::thread::Builder::new()
            .name(name.to_string())
            .spawn(move || {
                let (lock, wake) = &*thread_shared;
                loop {
                    let job = {
                        let mut state = lock.lock().unwrap();
                        loop {
                            if state.stop {
                                return;
                            }
                            if let Some(job) = state.job.take() {
                                break job;
                            }
                            state = wake.wait(state).unwrap();
                        }
                    };
                    run(job);
                }
            })
            .expect("cannot start a worker thread");
        Latest { shared }
    }

    pub fn submit(&self, job: J) {
        let (lock, wake) = &*self.shared;
        lock.lock().unwrap().job = Some(job);
        wake.notify_one();
    }
}

impl<J: Send + 'static> Drop for Latest<J> {
    fn drop(&mut self) {
        let (lock, wake) = &*self.shared;
        let mut state = lock.lock().unwrap();
        state.stop = true;
        state.job = None;
        wake.notify_all();
    }
}

struct StackState<J> {
    jobs: VecDeque<J>,
    stop: bool,
}

/// A small pool that runs the most recently pushed job first, so what the
/// user is looking at right now is loaded before what scrolled past. Old
/// jobs beyond `capacity` are dropped.
pub struct Stack<J: Send + 'static> {
    shared: Arc<(Mutex<StackState<J>>, Condvar)>,
    capacity: usize,
}

impl<J: Send + 'static> Stack<J> {
    pub fn spawn(
        name: &str,
        threads: usize,
        capacity: usize,
        run: impl Fn(J) + Send + Sync + 'static,
    ) -> Stack<J> {
        let shared = Arc::new((
            Mutex::new(StackState {
                jobs: VecDeque::new(),
                stop: false,
            }),
            Condvar::new(),
        ));
        let run = Arc::new(run);
        for n in 0..threads.max(1) {
            let thread_shared = shared.clone();
            let run = run.clone();
            std::thread::Builder::new()
                .name(format!("{name}-{n}"))
                .spawn(move || {
                    let (lock, wake) = &*thread_shared;
                    loop {
                        let job = {
                            let mut state = lock.lock().unwrap();
                            loop {
                                if state.stop {
                                    return;
                                }
                                if let Some(job) = state.jobs.pop_back() {
                                    break job;
                                }
                                state = wake.wait(state).unwrap();
                            }
                        };
                        run(job);
                    }
                })
                .expect("cannot start a worker thread");
        }
        Stack { shared, capacity }
    }

    /// Queue a job. Returns a job that was dropped to make room, if any.
    pub fn push(&self, job: J) -> Option<J> {
        let (lock, wake) = &*self.shared;
        let mut state = lock.lock().unwrap();
        state.jobs.push_back(job);
        let dropped = if state.jobs.len() > self.capacity {
            state.jobs.pop_front()
        } else {
            None
        };
        wake.notify_one();
        dropped
    }

    /// Forget all jobs that have not started.
    pub fn clear(&self) {
        self.shared.0.lock().unwrap().jobs.clear();
    }
}

impl<J: Send + 'static> Drop for Stack<J> {
    fn drop(&mut self) {
        let (lock, wake) = &*self.shared;
        let mut state = lock.lock().unwrap();
        state.stop = true;
        state.jobs.clear();
        wake.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn latest_runs_the_newest_job() {
        let (tx, rx) = mpsc::channel();
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        let worker = Latest::spawn("test-latest", move |job: u32| {
            if job == 0 {
                // Hold the worker so that later jobs pile up.
                let _ = gate_rx.recv();
            }
            let _ = tx.send(job);
        });
        worker.submit(0);
        std::thread::sleep(Duration::from_millis(50));
        for job in 1..=5 {
            worker.submit(job);
        }
        gate_tx.send(()).unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), 0);
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), 5);
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
    }

    #[test]
    fn stack_prefers_recent_jobs_and_drops_old_ones() {
        let (tx, rx) = mpsc::channel();
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        let gate_rx = Mutex::new(gate_rx);
        let tx = Mutex::new(tx);
        let pool = Stack::spawn("test-stack", 1, 3, move |job: u32| {
            if job == 0 {
                let _ = gate_rx.lock().unwrap().recv();
            }
            let _ = tx.lock().unwrap().send(job);
        });
        assert_eq!(pool.push(0), None);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(pool.push(1), None);
        assert_eq!(pool.push(2), None);
        assert_eq!(pool.push(3), None);
        assert_eq!(pool.push(4), Some(1));
        gate_tx.send(()).unwrap();
        let order: Vec<u32> = (0..4)
            .map(|_| rx.recv_timeout(Duration::from_secs(5)).unwrap())
            .collect();
        assert_eq!(order, [0, 4, 3, 2]);
        pool.clear();
    }
}
