//! Reads terminal input on its own thread, and can pause cleanly so an external program
//! (the editor) gets the terminal to itself.
//!
//! crossterm's EventStream can't be paused: it keeps a background poller that reads stdin,
//! and dropping it leaves a wake-up pending that breaks the cursor query terminal setup
//! makes. A short-poll loop we control avoids both.

use ratatui::crossterm::event::{self, Event};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

#[derive(Default)]
struct State {
    paused: bool,
    polling: bool,
}

pub struct Input {
    shared: Arc<(Mutex<State>, Condvar)>,
    pub events: UnboundedReceiver<std::io::Result<Event>>,
}

impl Input {
    pub fn start() -> Self {
        let shared = Arc::new((Mutex::new(State::default()), Condvar::new()));
        let (tx, events) = unbounded_channel();
        let s = shared.clone();
        thread::spawn(move || run(s, tx));
        Self { shared, events }
    }

    /// Stops reading the terminal; returns once the reader is guaranteed idle.
    pub fn pause(&self) {
        let (lock, cond) = &*self.shared;
        let mut st = lock.lock().unwrap();
        st.paused = true;
        while st.polling {
            st = cond.wait(st).unwrap();
        }
    }

    pub fn resume(&self) {
        let (lock, cond) = &*self.shared;
        lock.lock().unwrap().paused = false;
        cond.notify_all();
    }
}

fn run(shared: Arc<(Mutex<State>, Condvar)>, tx: UnboundedSender<std::io::Result<Event>>) {
    let (lock, cond) = &*shared;
    loop {
        {
            let mut st = lock.lock().unwrap();
            while st.paused {
                st = cond.wait(st).unwrap();
            }
            st.polling = true;
        }
        let result = match event::poll(Duration::from_millis(50)) {
            Ok(true) => Some(event::read()),
            Ok(false) => None,
            Err(e) => Some(Err(e)),
        };
        {
            let mut st = lock.lock().unwrap();
            st.polling = false;
            cond.notify_all();
        }
        if let Some(r) = result
            && tx.send(r).is_err()
        {
            return; // the app has exited
        }
    }
}
