use super::{Online, View};
use kepik_updates::{Release, ReleaseChannel};
use std::sync::mpsc::{self, Receiver, TryRecvError};

type Reply = std::io::Result<Option<Release>>;

fn channel_slot(channel: ReleaseChannel) -> usize {
    match channel {
        ReleaseChannel::Stable => 0,
        ReleaseChannel::Preview => 1,
        ReleaseChannel::Nightly => 2,
    }
}

#[derive(Default)]
pub struct Lookup {
    requested: Option<ReleaseChannel>,
    waiting: Option<Receiver<Reply>>,
    cache: [Option<Reply>; 3],
}

impl Lookup {
    pub fn refresh(&mut self, ctx: &egui::Context, v: &mut View) {
        let channel = v.channel;
        let slot = channel_slot(channel);
        if self.requested != Some(channel) {
            self.requested = Some(channel);
            self.waiting = None;
            if self.cache[slot].is_none() {
                let (tx, rx) = mpsc::channel();
                self.waiting = Some(rx);
                let wake = ctx.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(kepik_updates::check_channel(channel));
                    wake.request_repaint();
                });
            }
        }
        if let Some(rx) = &self.waiting {
            match rx.try_recv() {
                Ok(reply) => self.cache[slot] = Some(reply),
                Err(TryRecvError::Disconnected) => {
                    self.cache[slot] = Some(Err(std::io::ErrorKind::Interrupted.into()))
                }
                Err(TryRecvError::Empty) => {
                    v.online = Online::Checking;
                    return;
                }
            }
            self.waiting = None;
        }
        v.online = match &self.cache[slot] {
            None => Online::Checking,
            Some(Err(e)) if e.kind() == std::io::ErrorKind::InvalidData => Online::Unknown,
            Some(Err(_)) => Online::Offline,
            Some(Ok(None)) => Online::Missing,
            Some(Ok(Some(r))) => match r.ordering() {
                std::cmp::Ordering::Equal => Online::Latest(r.tag()),
                std::cmp::Ordering::Greater => Online::Newer(r.tag()),
                std::cmp::Ordering::Less => Online::Ahead(r.tag()),
            },
        };
    }

    pub fn release(&self) -> Option<Release> {
        self.cache[channel_slot(self.requested?)]
            .as_ref()?
            .as_ref()
            .ok()?
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_slots_are_distinct_and_within_cache() {
        let slots = [
            channel_slot(ReleaseChannel::Stable),
            channel_slot(ReleaseChannel::Preview),
            channel_slot(ReleaseChannel::Nightly),
        ];
        assert_eq!(slots, [0, 1, 2]);
    }
}
