//! What a greeter that was taken over could send, and everything else that
//! arrives on a socket: it is either refused, or a message like any other.

#![no_main]

use std::fmt::Debug;

use libfuzzer_sys::fuzz_target;
use mrrp_core::control;
use mrrp_core::message::{
    Answer, DeserializeOwned, FromGreeter, FromWorker, Prompt, Serialize, ToGreeter, ToWorker, buffer, decode, encode,
};

fuzz_target!(|bytes: &[u8]| {
    there_and_back::<FromGreeter>(bytes);
    there_and_back::<ToGreeter>(bytes);
    there_and_back::<Prompt>(bytes);
    there_and_back::<Answer>(bytes);
    there_and_back::<ToWorker>(bytes);
    there_and_back::<FromWorker>(bytes);
    there_and_back::<control::Request>(bytes);
    there_and_back::<control::Answer>(bytes);
});

fn there_and_back<T: Serialize + DeserializeOwned + PartialEq + Debug>(bytes: &[u8]) {
    let Ok(message) = decode::<T>(bytes) else { return };
    let mut buffer = buffer();
    // One that is too long never arrives in one piece.
    let Ok(again) = encode(&message, &mut buffer) else { return };
    assert_eq!(decode::<T>(again).as_ref(), Ok(&message));
}
