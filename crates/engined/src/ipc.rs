//! Named-pipe server: one reader and one writer thread per client. Readers
//! forward requests to the control loop; writers drain a bounded queue so a
//! slow client can never block the engine.

use std::io::BufReader;
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::time::Duration;

use tidepool_proto::ipc::{pipe_name, read_msg, write_msg, Event, Request};
use tidepool_proto::pipe::{PipeServer, PipeStream};

use crate::server::{ClientId, Ctl};
use crate::warn;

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
        let id = next_id;
        next_id += 1;
        let (ev_tx, ev_rx) = mpsc::sync_channel::<Event>(256);
        if tx.send(Ctl::Connected { id, tx: ev_tx }).is_err() {
            return;
        }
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
                let _ = tx2.send(Ctl::Gone(id));
            })
            .ok();
    }
}
