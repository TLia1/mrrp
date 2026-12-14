//! greetd's protocol: JSON, and before it how long that is, as 32 bits in
//! the computer's own order.

use std::fmt;

use greetd_ipc::{Request, Response};
use mrrp_core::message::Zeroizing;

/// The longest request. The longest password and the longest command that
/// Mrrp passes on are shorter.
const LONGEST: usize = 16 << 10;

const HEAD: usize = size_of::<u32>();

/// What has arrived from one client. There may be passwords in it, so it
/// never grows, which would leave a copy behind, and is wiped.
pub struct Inbox(Zeroizing<Vec<u8>>);

impl Default for Inbox {
    fn default() -> Self {
        Self(Zeroizing::new(Vec::with_capacity(HEAD + LONGEST)))
    }
}

impl Inbox {
    /// How much may be added. Never nothing, after [`Self::next`].
    pub fn room(&self) -> usize {
        HEAD + LONGEST - self.0.len()
    }

    /// Adds what has arrived, which is no more than there is room for.
    pub fn push(&mut self, bytes: &[u8]) {
        let room = self.room();
        debug_assert!(bytes.len() <= room);
        self.0.extend_from_slice(&bytes[..bytes.len().min(room)]);
    }

    /// The next request that is complete. With an error, nothing else that
    /// this client says can be understood.
    #[expect(clippy::should_implement_trait, reason = "more can arrive after the last one")]
    pub fn next(&mut self) -> Result<Option<Request>, NoRequest> {
        let Some((head, rest)) = self.0.split_first_chunk::<HEAD>() else { return Ok(None) };
        let length = u32::from_ne_bytes(*head) as usize;
        if length > LONGEST {
            return Err(NoRequest::TooLong(length));
        }
        let Some(text) = rest.get(..length) else { return Ok(None) };
        // The error could quote a password.
        let request = serde_json::from_slice(text).map_err(|_| NoRequest::Malformed)?;
        self.0.drain(..HEAD + length);
        Ok(Some(request))
    }
}

impl fmt::Debug for Inbox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Inbox({} bytes)", self.0.len())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoRequest {
    TooLong(usize),
    Malformed,
}

impl fmt::Display for NoRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLong(length) => write!(f, "a request of {length} bytes is too long"),
            Self::Malformed => f.write_str("this is not one of greetd's requests"),
        }
    }
}

/// A response, as it goes out.
pub fn encode(response: &Response) -> Vec<u8> {
    let text = serde_json::to_vec(response).unwrap_or_default();
    let length = u32::try_from(text.len()).unwrap_or_default();
    [&length.to_ne_bytes()[..], &text].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn framed(text: &str) -> Vec<u8> {
        [&(text.len() as u32).to_ne_bytes()[..], text.as_bytes()].concat()
    }

    #[test]
    fn requests_arrive_in_any_pieces() {
        let create = r#"{"type":"create_session","username":"älice"}"#;
        let start = r#"{"type":"start_session","cmd":["sway","--debug"]}"#;
        let bytes = [framed(create), framed(start)].concat();
        for size in [1, 3, 40, bytes.len()] {
            let (mut inbox, mut requests) = (Inbox::default(), Vec::new());
            for piece in bytes.chunks(size) {
                inbox.push(piece);
                while let Some(request) = inbox.next().unwrap() {
                    requests.push(request);
                }
            }
            let [Request::CreateSession { username }, Request::StartSession { cmd, env }] = &requests[..] else {
                panic!("{requests:?}");
            };
            assert_eq!((username.as_str(), cmd.len(), env.len()), ("älice", 2, 0));
        }
    }

    #[test]
    fn nonsense_is_refused() {
        for text in ["", "{}", r#"{"type":"reboot"}"#, r#"{"type":"create_session"}"#, "\0", "[1,"] {
            let mut inbox = Inbox::default();
            inbox.push(&framed(text));
            assert_eq!(inbox.next().unwrap_err(), NoRequest::Malformed, "{text}");
        }
        let mut inbox = Inbox::default();
        inbox.push(&u32::MAX.to_ne_bytes());
        assert_eq!(inbox.next().unwrap_err(), NoRequest::TooLong(u32::MAX as usize));
    }

    #[test]
    fn there_is_always_room_for_the_rest_of_a_request() {
        let mut inbox = Inbox::default();
        inbox.push(&(LONGEST as u32).to_ne_bytes());
        inbox.push(&vec![b' '; LONGEST - 1]);
        assert!(inbox.next().unwrap().is_none());
        assert_eq!(inbox.room(), 1);
    }

    #[test]
    fn a_response_is_what_greeters_expect() {
        let bytes = encode(&Response::Success);
        assert_eq!(bytes, framed(r#"{"type":"success"}"#));
    }
}
