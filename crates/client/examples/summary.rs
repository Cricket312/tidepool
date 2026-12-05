//! What a macro pad's display needs: names and states as they change, and
//! the levels, for ten seconds.
//!
//! cargo run -p tidepool-client --example summary

use std::collections::HashMap;
use std::time::{Duration, Instant};

use tidepool_client::{Client, Event, Request, Summary};

fn db(linear: f32) -> f32 {
    if linear > 1e-7 {
        20.0 * linear.log10()
    } else {
        -140.0
    }
}

fn show(s: &Summary) {
    let channel = |c: &tidepool_client::ChannelSummary| format!("{} {:.1} dB{}", c.name, c.db, if c.mute { " (muted)" } else { "" });
    println!("inputs:  {}", s.inputs.iter().map(channel).collect::<Vec<_>>().join(", "));
    println!("outputs: {}", s.outputs.iter().map(channel).collect::<Vec<_>>().join(", "));
    if !s.macros.is_empty() {
        println!("macros:  {}", s.macros.iter().map(|m| format!("{}{}", m.name, if m.lit { " (lit)" } else { "" })).collect::<Vec<_>>().join(", "));
    }
    if !s.profiles.is_empty() {
        let active = |id| if s.profile == Some(id) { " (active)" } else { "" };
        println!("profiles: {}", s.profiles.iter().map(|p| format!("{}{}", p.name, active(p.id))).collect::<Vec<_>>().join(", "));
    }
    if s.recording {
        println!("recording");
    }
}

fn main() -> std::io::Result<()> {
    let mut client = Client::connect("Tidepool example (summary)")?;
    let subscribe = |c: &mut Client| -> std::io::Result<()> {
        c.send(&Request::SubscribeSummary { on: true })?;
        c.send(&Request::SubscribeMeters { hz: 2 })
    };
    match client.access() {
        None => println!("Tidepool is asking whether this example may use it: answer in Tidepool's window."),
        Some(a) => {
            println!("access: {a:?}");
            subscribe(&mut client)?;
        }
    }
    let mut names: HashMap<u32, String> = HashMap::new();
    let end = Instant::now() + Duration::from_secs(10);
    while let Ok(ev) = client.recv_timeout(end.saturating_duration_since(Instant::now())) {
        match ev {
            Event::Summary(s) => {
                names = s.inputs.iter().chain(&s.outputs).map(|c| (c.id, c.name.clone())).collect();
                show(&s);
            }
            Event::Meters(m) => {
                let levels: Vec<String> = m
                    .strips
                    .iter()
                    .chain(&m.buses)
                    .map(|c| format!("{} {:.1}", names.get(&c.id).map_or("?", |n| n.as_str()), db(c.peak[0].max(c.peak[1]))))
                    .collect();
                println!("levels (dB): {}", levels.join(", "));
            }
            Event::Access { access } => {
                println!("access now: {access:?}");
                if access.is_some() {
                    subscribe(&mut client)?;
                }
            }
            Event::Error { message } => println!("refused: {message}"),
            _ => {}
        }
    }
    Ok(())
}
