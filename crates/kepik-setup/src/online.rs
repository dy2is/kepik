use super::{Online, View};
use kepik_updates::Release;
use std::sync::mpsc::{self, Receiver, TryRecvError};

type Reply = std::io::Result<Option<Release>>;

#[derive(Default)]
pub struct Lookup {
    requested: Option<bool>,
    waiting: Option<Receiver<Reply>>,
    cache: [Option<Reply>; 2],
}
impl Lookup {
    pub fn refresh(&mut self, ctx: &egui::Context, v: &mut View) {
        let nightly = v.nightly;
        let slot = usize::from(nightly);
        if self.requested != Some(nightly) {
            self.requested = Some(nightly);
            self.waiting = None;
            if self.cache[slot].is_none() {
                let (tx, rx) = mpsc::channel();
                self.waiting = Some(rx);
                let wake = ctx.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(kepik_updates::check(nightly));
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
        self.cache[usize::from(self.requested?)]
            .as_ref()?
            .as_ref()
            .ok()?
            .clone()
    }
}
