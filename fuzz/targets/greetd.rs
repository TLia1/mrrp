//! What a program in `greeter.command` could write into greetd's socket, in
//! whatever pieces: it is refused, or leads to messages that Mrrp's own
//! processes understand.

#![no_main]

use libfuzzer_sys::fuzz_target;
use mrrp_core::message::{FromGreeter, MAX_LEN, Program, Prompt, buffer, decode, encode};
use mrrp_greetd::bridge::{Bridge, Effect};
use mrrp_greetd::protocol::{Inbox, encode as reply};

fuzz_target!(|bytes: &[u8]| {
    let Some((size, bytes)) = bytes.split_first() else { return };
    let (mut inbox, mut bridge) = (Inbox::default(), Bridge::default());
    for piece in bytes.chunks(usize::from(*size) + 1) {
        assert!(piece.len() <= inbox.room(), "there is no room for more, and nothing to take out");
        inbox.push(piece);
        loop {
            let request = match inbox.next() {
                Ok(Some(request)) => request,
                Ok(None) => break,
                Err(_) => return,
            };
            // Whatever it answers is right.
            let mut effects = bridge.request(1, request);
            effects.extend(bridge.prompt(Prompt::Program));
            effects.into_iter().for_each(check);
        }
    }
});

fn check(effect: Effect) {
    match effect {
        Effect::Reply(_, response) => assert!(reply(&response).len() > 4),
        Effect::Tell(message) => {
            let mut buffer = buffer();
            let bytes = encode(&message, &mut buffer).expect("it is too long");
            assert_eq!(decode::<FromGreeter>(bytes), Ok(message));
        }
        Effect::Answer(text) => {
            assert!(text.len() < MAX_LEN && Program::from_text(&text).is_some());
        }
        Effect::Leave { .. } => {}
    }
}
