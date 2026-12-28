use std::{
    io::{Read, Write},
    net::TcpStream,
    sync::{Arc, Mutex},
    time::Duration,
};

use kratos_protocol::{ClientMessage, ServerMessage};

const ACCEPT_SUFFIX: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const TEXT: u8 = 0x81;
const MASKED: u8 = 0x80;
const LONG: u8 = 126;

type Shared<T> = Arc<Mutex<Vec<T>>>;

#[derive(Clone, Default)]
pub(crate) struct FakeSockets {
    open: Shared<TcpStream>,
    heard: Shared<ClientMessage>,
}

impl FakeSockets {
    pub(super) fn serve(&self, mut stream: &TcpStream, key: &str) {
        let accept = base64(&sha1(format!("{key}{ACCEPT_SUFFIX}").as_bytes()));
        let reply = format!(
            "HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\nconnection: Upgrade\r\nsec-websocket-accept: {accept}\r\n\r\n"
        );
        let kept = stream.try_clone().expect("a second handle");
        self.open.lock().expect("the sockets").push(kept);
        stream.write_all(reply.as_bytes()).ok();
        while let Some(message) = read_message(&mut stream) {
            self.heard.lock().expect("the messages").push(message);
        }
    }

    pub(crate) fn opened(&self) -> usize {
        self.open.lock().expect("the sockets").len()
    }

    pub(crate) fn heard(&self) -> Vec<ClientMessage> {
        self.heard.lock().expect("the messages").clone()
    }

    pub(crate) fn wait_to_hear(&self, count: usize) -> Vec<ClientMessage> {
        for _ in 0..1000 {
            if self.heard().len() >= count {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let heard = self.heard();
        assert!(heard.len() >= count, "only heard {heard:?}");
        heard
    }

    pub(crate) fn say(&self, message: &ServerMessage) {
        let text = serde_json::to_string(message).expect("JSON");
        let length = u16::try_from(text.len()).expect("a short message");
        let mut frame = vec![TEXT, LONG];
        frame.extend(length.to_be_bytes());
        frame.extend(text.as_bytes());
        let open = self.open.lock().expect("the sockets");
        let mut last = open.last().expect("an open socket");
        last.write_all(&frame).expect("the frame is sent");
    }

    pub(crate) fn hang_up(&self) {
        let open = self.open.lock().expect("the sockets");
        let last = open.last().expect("an open socket");
        last.shutdown(std::net::Shutdown::Both).expect("it closes");
    }
}

fn read_message(stream: &mut impl Read) -> Option<ClientMessage> {
    let mut head = [0; 2];
    stream.read_exact(&mut head).ok()?;
    let mut length = usize::from(head[1] & !MASKED);
    if length == usize::from(LONG) {
        let mut long = [0; 2];
        stream.read_exact(&mut long).ok()?;
        length = usize::from(u16::from_be_bytes(long));
    }
    let mut mask = [0; 4];
    stream.read_exact(&mut mask).ok()?;
    let mut body = vec![0; length];
    stream.read_exact(&mut body).ok()?;
    for (at, byte) in body.iter_mut().enumerate() {
        *byte ^= mask[at % mask.len()];
    }
    serde_json::from_slice(&body).ok()
}

fn sha1(message: &[u8]) -> [u8; 20] {
    let mut state: [u32; 5] = [
        0x6745_2301,
        0xefcd_ab89,
        0x98ba_dcfe,
        0x1032_5476,
        0xc3d2_e1f0,
    ];
    let mut padded = message.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend((message.len() as u64 * 8).to_be_bytes());
    for block in padded.as_chunks::<64>().0 {
        let mut words: Vec<u32> = block
            .as_chunks()
            .0
            .iter()
            .map(|word| u32::from_be_bytes(*word))
            .collect();
        for at in 16..80 {
            let word = words[at - 3] ^ words[at - 8] ^ words[at - 14] ^ words[at - 16];
            words.push(word.rotate_left(1));
        }
        let [mut a, mut b, mut c, mut d, mut e] = state;
        for (at, word) in words.into_iter().enumerate() {
            let (mix, constant) = match at / 20 {
                0 => ((b & c) | (!b & d), 0x5a82_7999),
                1 => (b ^ c ^ d, 0x6ed9_eba1),
                2 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
                _ => (b ^ c ^ d, 0xca62_c1d6_u32),
            };
            let next = a
                .rotate_left(5)
                .wrapping_add(mix)
                .wrapping_add(e)
                .wrapping_add(constant)
                .wrapping_add(word);
            (e, d, c, b, a) = (d, c, b.rotate_left(30), a, next);
        }
        for (kept, new) in state.iter_mut().zip([a, b, c, d, e]) {
            *kept = kept.wrapping_add(new);
        }
    }
    let mut hash = [0; 20];
    for (bytes, word) in hash.as_chunks_mut().0.iter_mut().zip(state) {
        *bytes = word.to_be_bytes();
    }
    hash
}

fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for three in bytes.chunks(3) {
        let bits = (0..3).fold(0_usize, |bits, at| {
            bits << 8 | usize::from(three.get(at).copied().unwrap_or(0))
        });
        for at in 0..4 {
            if at <= three.len() {
                text.push(char::from(LETTERS[bits >> (18 - 6 * at) & 63]));
            } else {
                text.push('=');
            }
        }
    }
    text
}
