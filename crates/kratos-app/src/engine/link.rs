use std::{
    collections::HashMap,
    sync::{Arc, OnceLock},
    thread,
    time::Duration,
};

use async_channel::{Receiver, Sender};
use kratos_api_client::{Client, ClientError, EventSocket, Followed};
use kratos_protocol::{Seq, ServerMessage, ThreadId};

const LISTEN: Duration = Duration::from_millis(250);
const RECONNECT_PAUSE: Duration = Duration::from_millis(100);
const ENGINE_GONE_POLL: Duration = Duration::from_secs(3);

pub(super) struct Follow {
    pub(super) thread: ThreadId,
    pub(super) heard: Seq,
    pub(super) listener: Sender<Followed>,
}

impl Follow {
    fn hear(&mut self, followed: Followed) {
        if let Followed::Event(event) = &followed {
            if event.seq <= self.heard {
                return;
            }
            self.heard = event.seq;
        }
        self.listener.try_send(followed).ok();
    }
}

#[derive(Clone, Default)]
pub(super) struct Link(Arc<OnceLock<Sender<Follow>>>);

impl Link {
    pub(super) fn follow(&self, client: &Client, follow: Follow) {
        let line = self.0.get_or_init(|| {
            let (sender, asked) = async_channel::unbounded();
            let line = Line {
                client: client.clone(),
                asked,
                follows: HashMap::new(),
                socket: None,
            };
            thread::spawn(move || line.run());
            sender
        });
        line.try_send(follow).ok();
    }
}

struct Line {
    client: Client,
    asked: Receiver<Follow>,
    follows: HashMap<ThreadId, Follow>,
    socket: Option<EventSocket>,
}

impl Line {
    fn run(mut self) {
        while self.wait_for_a_chat() {
            while let Ok(follow) = self.asked.try_recv() {
                self.take_on(follow);
            }
            self.drop_unheard();
            if let Err(pause) = self.listen() {
                self.socket = None;
                thread::sleep(pause);
            }
        }
    }

    fn wait_for_a_chat(&mut self) -> bool {
        if !self.follows.is_empty() {
            return true;
        }
        self.socket = None;
        match self.asked.recv_blocking() {
            Ok(follow) => {
                self.take_on(follow);
                true
            }
            Err(_) => false,
        }
    }

    fn take_on(&mut self, follow: Follow) {
        if let Some(socket) = &mut self.socket
            && socket.subscribe(&follow.thread, follow.heard).is_err()
        {
            self.socket = None;
        }
        self.follows.insert(follow.thread.clone(), follow);
    }

    fn drop_unheard(&mut self) {
        let left = self
            .follows
            .extract_if(|_, follow| follow.listener.is_closed());
        for (thread, _) in left {
            if let Some(socket) = &mut self.socket
                && socket.unsubscribe(&thread).is_err()
            {
                self.socket = None;
            }
        }
    }

    fn connect(&self) -> Result<EventSocket, ClientError> {
        let mut socket = self.client.connect_events(&[])?;
        for follow in self.follows.values() {
            socket.subscribe(&follow.thread, follow.heard)?;
        }
        Ok(socket)
    }

    fn listen(&mut self) -> Result<(), Duration> {
        if self.follows.is_empty() {
            return Ok(());
        }
        let socket = match &mut self.socket {
            Some(socket) => socket,
            None => {
                let connected = self.connect().map_err(|_| ENGINE_GONE_POLL)?;
                self.socket.insert(connected)
            }
        };
        match socket.read_server_message(LISTEN) {
            Ok(Some(message)) => self.pass_on(message),
            Ok(None) | Err(ClientError::Json { .. }) => {}
            Err(_) => return Err(RECONNECT_PAUSE),
        }
        Ok(())
    }

    fn pass_on(&mut self, message: ServerMessage) {
        let (thread, followed) = match message {
            ServerMessage::Event { event } => (event.thread_id.clone(), Followed::Event(event)),
            ServerMessage::Live { thread_id, update } => (thread_id, Followed::Live(update)),
            ServerMessage::Error { message } => {
                eprintln!("kratos: the engine could not follow a chat: {message}");
                return;
            }
            ServerMessage::Usage { .. } => return,
        };
        if let Some(follow) = self.follows.get_mut(&thread) {
            follow.hear(followed);
        }
    }
}

#[cfg(test)]
mod tests {
    use kratos_protocol::{ClientMessage, LiveUpdate, ThreadEvent, ThreadEventBody, Timestamp};

    use super::*;
    use crate::engine::{
        Engine,
        fake::{FakeEngine, FakeSockets},
    };

    fn chat(id: &str) -> ThreadId {
        ThreadId::new(id.into())
    }

    fn follow(engine: &Engine, id: &str, heard: u64) -> Receiver<Followed> {
        let (listener, followed) = async_channel::unbounded();
        engine.follow(chat(id), Seq::new(heard), listener);
        followed
    }

    fn event(id: &str, seq: u64) -> ThreadEvent {
        ThreadEvent {
            thread_id: chat(id),
            seq: Seq::new(seq),
            at: Timestamp::now().expect("the clock reads"),
            event: ThreadEventBody::ThreadResumed,
        }
    }

    fn say(sockets: &FakeSockets, id: &str, seq: u64) {
        sockets.say(&ServerMessage::Event {
            event: event(id, seq),
        });
    }

    fn next(followed: &Receiver<Followed>) -> Followed {
        for _ in 0..1000 {
            if let Ok(followed) = followed.try_recv() {
                return followed;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("nothing was heard");
    }

    fn next_seq(followed: &Receiver<Followed>) -> u64 {
        match next(followed) {
            Followed::Event(event) => event.seq.get(),
            Followed::Live(update) => panic!("{update:?} is not an event"),
        }
    }

    fn subscribe(id: &str, after: u64) -> ClientMessage {
        ClientMessage::Subscribe {
            thread_id: chat(id),
            after: Seq::new(after),
        }
    }

    #[test]
    fn every_chat_shares_one_socket_and_hears_only_its_own_news() {
        let fake = FakeEngine::with_sockets();
        let engine = fake.engine();
        let (one, two) = (follow(&engine, "one", 0), follow(&engine, "two", 4));
        let sockets = fake.sockets();
        let heard = sockets.wait_to_hear(2);
        assert!(heard.contains(&subscribe("one", 0)));
        assert!(heard.contains(&subscribe("two", 4)));
        say(sockets, "two", 4);
        say(sockets, "two", 5);
        say(sockets, "one", 1);
        sockets.say(&ServerMessage::Live {
            thread_id: chat("one"),
            update: LiveUpdate::Waiting {
                reason: "tests".into(),
            },
        });
        assert_eq!(next_seq(&one), 1);
        assert!(matches!(next(&one), Followed::Live(_)));
        assert_eq!(next_seq(&two), 5, "4 was heard before");
        assert!(one.is_empty() && two.is_empty());
        assert_eq!(sockets.opened(), 1);
    }

    #[test]
    fn a_chat_no_one_listens_to_is_let_go() {
        let fake = FakeEngine::with_sockets();
        let engine = fake.engine();
        let (one, two) = (follow(&engine, "one", 0), follow(&engine, "two", 0));
        fake.sockets().wait_to_hear(2);
        drop(two);
        let heard = fake.sockets().wait_to_hear(3);
        let thread_id = chat("two");
        assert_eq!(heard[2], ClientMessage::Unsubscribe { thread_id });
        say(fake.sockets(), "one", 1);
        assert_eq!(next_seq(&one), 1);
    }

    #[test]
    fn a_lost_socket_is_opened_again_from_the_last_event() {
        let fake = FakeEngine::with_sockets();
        let engine = fake.engine();
        let one = follow(&engine, "one", 0);
        let sockets = fake.sockets();
        sockets.wait_to_hear(1);
        say(sockets, "one", 7);
        assert_eq!(next_seq(&one), 7);
        sockets.hang_up();
        assert_eq!(sockets.wait_to_hear(2)[1], subscribe("one", 7));
        assert_eq!(sockets.opened(), 2);
    }

    #[test]
    fn what_was_said_before_comes_in_pages_and_the_socket_carries_on_from_there() {
        let fake = FakeEngine::with_sockets();
        let page = |events: &[ThreadEvent]| serde_json::to_value(events).expect("JSON");
        let path = "/api/threads/one/events?after=";
        let first = [event("one", 1), event("one", 2)];
        fake.answer(&format!("{path}0"), 200, &page(&first));
        fake.answer(&format!("{path}2"), 200, &page(&[event("one", 3)]));
        fake.answer(&format!("{path}3"), 200, &page(&[]));
        let one = follow(&fake.engine(), "one", 0);
        assert_eq!([(); 3].map(|()| next_seq(&one)), [1, 2, 3]);
        let heard = fake.sockets().wait_to_hear(1);
        assert_eq!(heard, [subscribe("one", 3)]);
    }
}
