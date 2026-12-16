//! An in-memory bridge for desktop state and accessibility tests. No daemon,
//! operator credentials, saved preferences, or provider traffic are involved.
use super::*;

pub(crate) struct Peer {
    notices: SyncSender<Notice>,
    requests: mpsc::Receiver<Request>,
}

pub(crate) fn pair() -> (Bridge, Peer) {
    let (requests, queue) = mpsc::channel(MAX_PENDING);
    let (notices, inbox) = sync_channel(256);
    let bridge = Bridge {
        next: Cell::new(1),
        requests,
        inbox: Some(inbox),
        offline: Cell::new(false),
        stop: None,
        worker: None,
    };
    (
        bridge,
        Peer {
            notices,
            requests: queue,
        },
    )
}

impl Peer {
    pub fn next(&mut self) -> Option<(u64, String, Value)> {
        self.requests
            .try_recv()
            .ok()
            .map(|request| (request.id, request.method, request.params))
    }

    pub fn push(&self, notice: Notice) {
        assert!(self.notices.try_send(notice).is_ok());
    }

    pub fn reply(&self, id: u64, method: &str, result: Result<Value, String>) {
        self.push(Notice::Response {
            id,
            method: method.to_owned(),
            result,
        });
    }
}
