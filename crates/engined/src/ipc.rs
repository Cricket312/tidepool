//! Named-pipe server: one reader and one writer thread per client. Readers
//! forward requests to the control loop; writers drain a bounded queue so a
//! slow client can never block the engine.
//!
//! Other apps (anything but Tidepool's own window, told apart by its program
//! file) are turned away while Settings → Features → "Other apps" is off.
//! Otherwise the control loop decides what each may do, by its program file
//! (`tidepool_proto::access`).

use std::collections::HashMap;
use std::io::BufReader;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tidepool_proto::ipc::{pipe_name, read_msg, write_msg, Event, Request};
use tidepool_proto::pipe::{Pipe, PipeServer, PipeStream};

use crate::server::{ClientId, Ctl};
use crate::{costs, info, warn};

/// Whether other apps may connect (Settings → Features), kept up to date
/// by the control loop.
pub static OTHER_APPS: AtomicBool = AtomicBool::new(true);

/// Open connections, so the control loop can end one.
static PIPES: Mutex<Option<HashMap<ClientId, Arc<Pipe>>>> = Mutex::new(None);

pub const REFUSED: &str = "Tidepool doesn't accept other apps right now (Settings → Features → Other apps)";

/// End a client's connection (its reader then reports it gone). Waits a
/// moment first, so a last message (why) can reach it.
pub fn disconnect(id: ClientId) {
    std::thread::sleep(Duration::from_millis(150));
    if let Some(p) = PIPES.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(&id)) {
        p.disconnect();
    }
}

fn track(id: ClientId, pipe: Option<Arc<Pipe>>) {
    let mut g = PIPES.lock().unwrap_or_else(|e| e.into_inner());
    let m = g.get_or_insert_with(HashMap::new);
    match pipe {
        Some(p) => {
            m.insert(id, p);
        }
        None => {
            m.remove(&id);
        }
    }
}

pub fn serve(tx: Sender<Ctl>) {
    let mut server = match PipeServer::new(&pipe_name()) {
        Ok(s) => s,
        Err(e) => {
            warn!("can't create pipe server: {e}");
            return;
        }
    };
    let mut next_id: ClientId = 1;
    loop {
        let pipe = match server.accept() {
            Ok(p) => Arc::new(p),
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                warn!("{e}; exiting");
                std::process::exit(3);
            }
            Err(e) => {
                warn!("pipe accept failed: {e}");
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
        };
        let pid = pipe.client_pid();
        let program = pid.and_then(costs::process_path).map(|p| p.to_string_lossy().into_owned());
        let own = program.as_deref().is_some_and(costs::is_own_window_path);
        if !own && !OTHER_APPS.load(Ordering::Relaxed) {
            info!("turned away an app (process {}): other apps are switched off", pid.unwrap_or(0));
            let mut w = PipeStream(pipe.clone());
            let _ = write_msg(&mut w, &Event::Error { message: REFUSED.into() });
            // Closing (not disconnecting) lets the app read why first.
            drop(w);
            drop(pipe);
            continue;
        }
        let id = next_id;
        next_id += 1;
        let (ev_tx, ev_rx) = mpsc::sync_channel::<Event>(256);
        if tx.send(Ctl::Connected { id, tx: ev_tx, own, program }).is_err() {
            return;
        }
        track(id, Some(pipe.clone()));
        let w = PipeStream(pipe.clone());
        std::thread::Builder::new()
            .name(format!("tp-client{id}-w"))
            .spawn(move || {
                let mut w = w;
                for ev in ev_rx {
                    if write_msg(&mut w, &ev).is_err() {
                        break;
                    }
                }
            })
            .ok();
        let tx2 = tx.clone();
        std::thread::Builder::new()
            .name(format!("tp-client{id}-r"))
            .spawn(move || {
                let mut r = BufReader::new(PipeStream(pipe));
                let mut line = String::new();
                loop {
                    match read_msg::<_, Request>(&mut r, &mut line) {
                        Ok(Some(req)) => {
                            if tx2.send(Ctl::Request { id, req }).is_err() {
                                break;
                            }
                        }
                        Ok(None) => break,
                        // A malformed line doesn't end the connection.
                        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                            warn!("client {id} sent an invalid message: {e}");
                        }
                        Err(_) => break,
                    }
                }
                track(id, None);
                let _ = tx2.send(Ctl::Gone(id));
            })
            .ok();
    }
}

/// The part a pipe thread belongs to: its client's id (`tp-client7-r`).
pub fn client_of_thread(name: &str) -> Option<ClientId> {
    let rest = name.strip_prefix("tp-client")?;
    let (id, side) = rest.split_once('-')?;
    matches!(side, "r" | "w").then(|| id.parse().ok()).flatten()
}

#[cfg(test)]
mod tests {
    #[test]
    fn pipe_threads_are_told_apart_by_client() {
        assert_eq!(super::client_of_thread("tp-client7-r"), Some(7));
        assert_eq!(super::client_of_thread("tp-client12-w"), Some(12));
        assert_eq!(super::client_of_thread("tp-clock"), None);
        assert_eq!(super::client_of_thread("tp-client-x"), None);
    }
}
