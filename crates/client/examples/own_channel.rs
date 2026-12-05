//! What a music player such as Aqua Glass does with its own channel: finds
//! the channel Tidepool lets it change, sets its level and switches its EQ
//! on. With full control it uses the input named on the command line.
//!
//! cargo run -p tidepool-client --example own_channel -- -12 [input name]

use std::time::Duration;

use tidepool_client::{ApiAccess, Client, Command, Event, Mirror, Request, Target};

fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    let db: f32 = args.next().and_then(|a| a.parse().ok()).unwrap_or(-12.0);
    let name = args.next();
    let mut client = Client::connect("Tidepool example (own channel)")?;
    let target = match client.access().cloned() {
        None => {
            println!("Tidepool is asking whether this example may use it: answer in Tidepool's window, then run it again.");
            return Ok(());
        }
        Some(ApiAccess::Channels { targets }) => targets[0],
        Some(ApiAccess::Full) => {
            // Find the input by name in a copy of the mix.
            let Some(name) = name else {
                println!("This example has full control: name the input to change after the level.");
                return Ok(());
            };
            let mut mix = Mirror::new();
            client.send(&Request::GetState)?;
            client.wait_for(Duration::from_secs(2), |ev| {
                mix.update(&ev);
                mix.is_synced().then_some(())
            });
            match mix.target_named(&name) {
                Some(t) => t,
                None => {
                    println!("No input or output is named {name:?}.");
                    return Ok(());
                }
            }
        }
        Some(other) => {
            println!("This example may not change a channel ({other:?}).");
            return Ok(());
        }
    };
    println!("its channel: {target:?}");
    client.command(match target {
        Target::Strip(strip) => Command::SetFader { strip, db },
        Target::Bus(bus) => Command::SetBusFader { bus, db },
    })?;
    client.command(Command::SetEqEnabled { target, on: true })?;
    // The engine's answers.
    while let Ok(ev) = client.recv_timeout(Duration::from_millis(500)) {
        match ev {
            Event::Applied { command, .. } => println!("applied: {command:?}"),
            Event::Error { message } => println!("refused: {message}"),
            _ => {}
        }
    }
    Ok(())
}
