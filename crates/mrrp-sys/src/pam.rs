//! Linux-PAM: the 13 functions Mrrp needs, and one type around them.
//!
//! Two rules from docs/design/authentication.md, "Three rules that are easy to
//! get wrong":
//!
//! - To abandon a login, end the process. An error from the conversation
//!   counts as a failed attempt in `pam_faillock`, and takes PAM's delay.
//! - The delay after a wrong password is the caller's to apply. With
//!   `PAM_FAIL_DELAY` set, libpam does not sleep, and
//!   [`Transaction::fail_delay`] says how long to wait.

use std::ffi::{CStr, CString, OsString, c_char, c_int, c_uint, c_void};
use std::fmt;
use std::os::unix::ffi::OsStringExt;
use std::ptr::{self, NonNull};
use std::time::Duration;

use zeroize::{Zeroize, Zeroizing};

// security/_pam_types.h.
const PAM_SUCCESS: c_int = 0;
const PAM_BUF_ERR: c_int = 5;
const PAM_AUTH_ERR: c_int = 7;
const PAM_CRED_INSUFFICIENT: c_int = 8;
const PAM_USER_UNKNOWN: c_int = 10;
const PAM_MAXTRIES: c_int = 11;
const PAM_NEW_AUTHTOK_REQD: c_int = 12;
const PAM_CONV_ERR: c_int = 19;

const PAM_PROMPT_ECHO_OFF: c_int = 1;
const PAM_PROMPT_ECHO_ON: c_int = 2;
const PAM_ERROR_MSG: c_int = 3;
const PAM_TEXT_INFO: c_int = 4;
const PAM_MAX_NUM_MSG: usize = 32;

const PAM_USER: c_int = 2;
const PAM_TTY: c_int = 3;
const PAM_FAIL_DELAY: c_int = 10;

const PAM_SILENT: c_int = 0x8000;
const PAM_ESTABLISH_CRED: c_int = 0x2;
const PAM_DELETE_CRED: c_int = 0x4;
const PAM_CHANGE_EXPIRED_AUTHTOK: c_int = 0x20;

/// `pam_handle_t`, which only libpam looks into.
#[repr(C)]
struct Handle {
    _opaque: [u8; 0],
}

/// `struct pam_message`.
#[repr(C)]
struct Message {
    style: c_int,
    text: *const c_char,
}

/// `struct pam_response`.
#[repr(C)]
struct Response {
    text: *mut c_char,
    code: c_int,
}

/// `struct pam_conv`.
#[repr(C)]
struct Conversation {
    converse: extern "C" fn(c_int, *const *const Message, *mut *mut Response, *mut c_void) -> c_int,
    data: *mut c_void,
}

#[link(name = "pam")]
unsafe extern "C" {
    fn pam_start(
        service: *const c_char,
        user: *const c_char,
        conversation: *const Conversation,
        handle: *mut *mut Handle,
    ) -> c_int;
    fn pam_end(handle: *mut Handle, status: c_int) -> c_int;
    fn pam_authenticate(handle: *mut Handle, flags: c_int) -> c_int;
    fn pam_acct_mgmt(handle: *mut Handle, flags: c_int) -> c_int;
    fn pam_chauthtok(handle: *mut Handle, flags: c_int) -> c_int;
    fn pam_setcred(handle: *mut Handle, flags: c_int) -> c_int;
    fn pam_open_session(handle: *mut Handle, flags: c_int) -> c_int;
    fn pam_close_session(handle: *mut Handle, flags: c_int) -> c_int;
    fn pam_set_item(handle: *mut Handle, item: c_int, value: *const c_void) -> c_int;
    fn pam_get_item(handle: *const Handle, item: c_int, value: *mut *const c_void) -> c_int;
    fn pam_putenv(handle: *mut Handle, name_value: *const c_char) -> c_int;
    fn pam_getenvlist(handle: *mut Handle) -> *mut *mut c_char;
    fn pam_strerror(handle: *mut Handle, status: c_int) -> *const c_char;
}

/// What a PAM module wants from the person at the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Question<'a> {
    /// Asks, and the answer must not be shown while it is typed.
    Secret(&'a str),
    /// Asks, and the answer may be shown.
    Visible(&'a str),
    /// Only says something. The answer is ignored.
    Info(&'a str),
    /// Only says something that went wrong. The answer is ignored.
    Error(&'a str),
}

/// Answers a module's question. `None` is an error to PAM, and so a failed
/// attempt: whoever gives up ends the process instead.
pub type Converse = Box<dyn FnMut(Question<'_>) -> Option<Zeroizing<String>>>;

/// What an operation of PAM failed with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    status: c_int,
    text: String,
}

impl Error {
    /// The name or the password was wrong, as opposed to: something else is
    /// wrong, and the person should be told what.
    pub fn is_rejection(&self) -> bool {
        matches!(self.status, PAM_AUTH_ERR | PAM_USER_UNKNOWN | PAM_MAXTRIES | PAM_CRED_INSUFFICIENT)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for Error {}

/// What [`Transaction::check_account`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Account {
    Valid,
    /// Valid after [`Transaction::change_expired_password`].
    PasswordExpired,
}

/// What the callbacks use. libpam has a pointer to it.
struct Shared {
    converse: Converse,
    fail_delay: Option<Duration>,
}

/// One PAM transaction, from the first question to the end of the session.
pub struct Transaction {
    handle: NonNull<Handle>,
    /// From `Box::into_raw`. Only the callbacks touch it while a function of
    /// libpam runs, and only `&mut self` while none does.
    shared: NonNull<Shared>,
    /// What the last operation returned, for `pam_end`.
    status: c_int,
}

impl Transaction {
    /// Begins a transaction with the rules in `/etc/pam.d/<service>`.
    pub fn start(service: &str, user: Option<&str>, converse: Converse) -> Result<Self, Error> {
        Self::start_with(service, user, converse, |service, user, conversation, handle| {
            // SAFETY: the strings end in NUL, `user` may be null, and both
            // structures live until the call returns. libpam copies them.
            unsafe { pam_start(service, user, conversation, handle) }
        })
    }

    fn start_with(
        service: &str,
        user: Option<&str>,
        converse: Converse,
        start: impl FnOnce(*const c_char, *const c_char, *const Conversation, *mut *mut Handle) -> c_int,
    ) -> Result<Self, Error> {
        let service = c_string(service)?;
        let user = user.map(c_string).transpose()?;
        let shared = NonNull::from(Box::leak(Box::new(Shared { converse, fail_delay: None })));
        let conversation = Conversation { converse: on_messages, data: shared.as_ptr().cast() };
        let mut handle = ptr::null_mut();
        let status = start(
            service.as_ptr(),
            user.as_ref().map_or(ptr::null(), |user| user.as_ptr()),
            &raw const conversation,
            &raw mut handle,
        );
        let Some(handle) = NonNull::new(handle).filter(|_| status == PAM_SUCCESS) else {
            // SAFETY: it came from a box, and no transaction has the pointer.
            drop(unsafe { Box::from_raw(shared.as_ptr()) });
            return Err(Error { status, text: "PAM could not be started".to_owned() });
        };
        let mut transaction = Self { handle, shared, status };
        let callback: extern "C" fn(c_int, c_uint, *mut c_void) = on_fail_delay;
        // SAFETY: the item is a pointer to a function of exactly this type.
        let status = unsafe { pam_set_item(handle.as_ptr(), PAM_FAIL_DELAY, callback as *const c_void) };
        transaction.check(status)?;
        Ok(transaction)
    }

    /// Asks for whatever the rules want to know, and checks it.
    pub fn authenticate(&mut self) -> Result<(), Error> {
        // SAFETY: the handle is valid until `drop`.
        let status = unsafe { pam_authenticate(self.handle.as_ptr(), 0) };
        self.check(status)
    }

    /// Whether the account may be used now, after [`Self::authenticate`].
    pub fn check_account(&mut self) -> Result<Account, Error> {
        // SAFETY: the handle is valid until `drop`.
        let status = unsafe { pam_acct_mgmt(self.handle.as_ptr(), 0) };
        if status == PAM_NEW_AUTHTOK_REQD {
            return Ok(Account::PasswordExpired);
        }
        self.check(status).map(|()| Account::Valid)
    }

    /// Asks for a new password and stores it.
    pub fn change_expired_password(&mut self) -> Result<(), Error> {
        // SAFETY: the handle is valid until `drop`.
        let status = unsafe { pam_chauthtok(self.handle.as_ptr(), PAM_CHANGE_EXPIRED_AUTHTOK) };
        self.check(status)
    }

    /// Who logged in. Modules may change the name that was typed.
    pub fn user(&mut self) -> Result<String, Error> {
        let mut user: *const c_void = ptr::null();
        // SAFETY: the handle is valid, and `user` has room for the pointer.
        let status = unsafe { pam_get_item(self.handle.as_ptr(), PAM_USER, &raw mut user) };
        self.check(status)?;
        if user.is_null() {
            return Err(Error { status: PAM_USER_UNKNOWN, text: "PAM names no user".to_owned() });
        }
        // SAFETY: this item is a C string. It belongs to libpam, and is
        // copied before anything can change it.
        let user = unsafe { CStr::from_ptr(user.cast()) };
        let unreadable = |_| Error { status: PAM_USER_UNKNOWN, text: "the user's name is not UTF-8".to_owned() };
        user.to_str().map(str::to_owned).map_err(unreadable)
    }

    /// How long to wait before the next attempt, if one has failed.
    pub fn fail_delay(&self) -> Duration {
        // SAFETY: valid until `drop`, and no function of libpam is running.
        unsafe { self.shared.as_ref() }.fail_delay.unwrap_or_default()
    }

    /// Forgets how to ask, with everything the conversation holds. Modules
    /// that ask from here on get an error.
    pub fn end_conversation(&mut self) {
        // SAFETY: valid until `drop`, and no function of libpam is running.
        unsafe { self.shared.as_mut() }.converse = Box::new(|_| None);
    }

    /// Names the terminal, such as `tty2`.
    pub fn set_terminal(&mut self, name: &str) -> Result<(), Error> {
        let name = c_string(name)?;
        // SAFETY: this item is a C string, which libpam copies.
        let status = unsafe { pam_set_item(self.handle.as_ptr(), PAM_TTY, name.as_ptr().cast()) };
        self.check(status)
    }

    /// Sets a variable that modules read and the session gets.
    pub fn set_variable(&mut self, name: &str, value: &str) -> Result<(), Error> {
        let pair = c_string(&format!("{name}={value}"))?;
        // SAFETY: the handle is valid, and libpam copies the string.
        let status = unsafe { pam_putenv(self.handle.as_ptr(), pair.as_ptr()) };
        self.check(status)
    }

    /// The session's variables: what was set here, and what modules added.
    pub fn variables(&mut self) -> Vec<(OsString, OsString)> {
        // SAFETY: the handle is valid. The result belongs to the caller.
        let list = unsafe { pam_getenvlist(self.handle.as_ptr()) };
        let mut variables = Vec::new();
        if list.is_null() {
            return variables;
        }
        for i in 0.. {
            // SAFETY: the list ends with a null pointer, where this loop does.
            let entry = unsafe { list.add(i) };
            // SAFETY: as above, so it is inside the list.
            let entry = unsafe { *entry };
            if entry.is_null() {
                break;
            }
            // SAFETY: every entry is a C string.
            let bytes = unsafe { CStr::from_ptr(entry) }.to_bytes();
            if let Some(at) = bytes.iter().position(|&b| b == b'=') {
                let string = |bytes: &[u8]| OsString::from_vec(bytes.to_vec());
                variables.push((string(&bytes[..at]), string(&bytes[at + 1..])));
            }
            // SAFETY: it came from `malloc`, and is not used any more.
            unsafe { libc::free(entry.cast()) };
        }
        // SAFETY: as for the entries.
        unsafe { libc::free(list.cast()) };
        variables
    }

    /// Gives this process the user's credentials, such as groups. The
    /// groups from the user database must be set already.
    pub fn establish_credentials(&mut self) -> Result<(), Error> {
        // SAFETY: the handle is valid until `drop`.
        let status = unsafe { pam_setcred(self.handle.as_ptr(), PAM_ESTABLISH_CRED | PAM_SILENT) };
        self.check(status)
    }

    /// Opens the session. This is where logind learns of it.
    pub fn open_session(&mut self) -> Result<(), Error> {
        // SAFETY: the handle is valid until `drop`.
        let status = unsafe { pam_open_session(self.handle.as_ptr(), PAM_SILENT) };
        self.check(status)
    }

    /// Closes the session, and takes the credentials back even if that fails.
    pub fn close_session(&mut self) -> Result<(), Error> {
        // SAFETY: the handle is valid until `drop`.
        let closed = unsafe { pam_close_session(self.handle.as_ptr(), PAM_SILENT) };
        // SAFETY: as above.
        let deleted = unsafe { pam_setcred(self.handle.as_ptr(), PAM_DELETE_CRED | PAM_SILENT) };
        self.check(deleted).and(self.check(closed))
    }

    fn check(&mut self, status: c_int) -> Result<(), Error> {
        self.status = status;
        if status == PAM_SUCCESS {
            return Ok(());
        }
        // SAFETY: the handle is valid until `drop`.
        let text = unsafe { pam_strerror(self.handle.as_ptr(), status) };
        let text = if text.is_null() {
            format!("PAM error {status}")
        } else {
            // SAFETY: if it is not null, it is a C string that stays valid.
            unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned()
        };
        Err(Error { status, text })
    }
}

impl Drop for Transaction {
    fn drop(&mut self) {
        // SAFETY: the handle is valid, and nothing uses it afterwards.
        unsafe { pam_end(self.handle.as_ptr(), self.status) };
        // SAFETY: it came from a box, and libpam has just let go of it.
        drop(unsafe { Box::from_raw(self.shared.as_ptr()) });
    }
}

impl fmt::Debug for Transaction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Transaction").field("status", &self.status).finish_non_exhaustive()
    }
}

/// The conversation function. A panic in here ends the process, as it does
/// in any `extern "C"` function: it never reaches libpam's frames.
extern "C" fn on_messages(
    count: c_int,
    messages: *const *const Message,
    responses: *mut *mut Response,
    data: *mut c_void,
) -> c_int {
    let Some(count) = usize::try_from(count).ok().filter(|n| (1..=PAM_MAX_NUM_MSG).contains(n)) else {
        return PAM_CONV_ERR;
    };
    // SAFETY: `data` is what `start_with` gave to libpam, and nothing else
    // uses it while a function of libpam runs.
    let shared = unsafe { &mut *data.cast::<Shared>() };

    // SAFETY: Linux-PAM passes an array of `count` pointers.
    let messages = unsafe { std::slice::from_raw_parts(messages, count) };

    // libpam frees the array and every text in it, so they come from its allocator.
    // SAFETY: any size is fine, and the result is checked.
    let array: *mut Response = unsafe { libc::calloc(count, size_of::<Response>()) }.cast();
    if array.is_null() {
        return PAM_BUF_ERR;
    }
    // SAFETY: that many were just allocated, and zeroed, which is a valid
    // value for them. Nothing else refers to the array yet.
    let answers = unsafe { std::slice::from_raw_parts_mut(array, count) };
    for (&message, response) in messages.iter().zip(answers.iter_mut()) {
        // SAFETY: each points to a message, valid until this function returns.
        let message = unsafe { &*message };
        let answer = match answer(&mut shared.converse, message) {
            Ok(Some(text)) => copy_for_c(&text),
            Ok(None) => continue,
            Err(Refused) => ptr::null_mut(),
        };
        if answer.is_null() {
            answers.iter_mut().for_each(discard);
            // SAFETY: it came from `calloc`, and is not used afterwards.
            unsafe { libc::free(array.cast()) };
            return PAM_CONV_ERR;
        }
        response.text = answer;
    }
    // SAFETY: libpam passes a place for one pointer.
    unsafe { *responses = array };
    PAM_SUCCESS
}

struct Refused;

/// `None` for a message that only says something.
fn answer(converse: &mut Converse, message: &Message) -> Result<Option<Zeroizing<String>>, Refused> {
    let text = if message.text.is_null() {
        "".into()
    } else {
        // SAFETY: a message's text is a C string, valid as long as the message.
        unsafe { CStr::from_ptr(message.text) }.to_string_lossy()
    };
    match message.style {
        PAM_PROMPT_ECHO_OFF => converse(Question::Secret(&text)).map(Some).ok_or(Refused),
        PAM_PROMPT_ECHO_ON => converse(Question::Visible(&text)).map(Some).ok_or(Refused),
        PAM_ERROR_MSG => {
            converse(Question::Error(&text));
            Ok(None)
        }
        PAM_TEXT_INFO => {
            converse(Question::Info(&text));
            Ok(None)
        }
        _ => Err(Refused),
    }
}

/// A C string from `malloc`, or null. C sees nothing after a NUL, so a text
/// that has one ends there.
fn copy_for_c(text: &str) -> *mut c_char {
    let bytes = text.as_bytes();
    let bytes = &bytes[..bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len())];
    // Zeroed, so the NUL at the end is there already.
    // SAFETY: any size is fine, and the result is checked.
    let copy: *mut u8 = unsafe { libc::calloc(bytes.len() + 1, 1) }.cast();
    if !copy.is_null() {
        // SAFETY: the new allocation is longer than `bytes`, and apart from it.
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), copy, bytes.len()) };
    }
    copy.cast()
}

/// Wipes and frees the text of an answer that PAM will not get.
fn discard(response: &mut Response) {
    let text = std::mem::replace(&mut response.text, ptr::null_mut());
    if text.is_null() {
        return;
    }
    // SAFETY: what is not null is a string from `copy_for_c`.
    let len = unsafe { libc::strlen(text) };
    // SAFETY: as above, and nothing else refers to it.
    unsafe { std::slice::from_raw_parts_mut(text.cast::<u8>(), len) }.zeroize();
    // SAFETY: as above, and it is not used afterwards.
    unsafe { libc::free(text.cast()) };
}

/// What libpam calls instead of sleeping, after a successful attempt too.
extern "C" fn on_fail_delay(status: c_int, microseconds: c_uint, data: *mut c_void) {
    if status != PAM_SUCCESS && !data.is_null() {
        // SAFETY: `data` is the conversation's, as in `on_messages`.
        let shared = unsafe { &mut *data.cast::<Shared>() };
        shared.fail_delay = Some(Duration::from_micros(microseconds.into()));
    }
}

fn c_string(text: &str) -> Result<CString, Error> {
    CString::new(text).map_err(|_| Error { status: PAM_BUF_ERR, text: "a text for PAM contains a NUL".to_owned() })
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;

    use super::*;

    unsafe extern "C" {
        fn pam_start_confdir(
            service: *const c_char,
            user: *const c_char,
            conversation: *const Conversation,
            directory: *const c_char,
            handle: *mut *mut Handle,
        ) -> c_int;
    }

    /// Rules from a folder of the test's own, so that it needs neither root
    /// nor the computer's `/etc/pam.d`.
    struct Rules(PathBuf);

    impl Rules {
        fn new(name: &str, rules: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("mrrp-pam-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("test"), rules).unwrap();
            Self(dir)
        }

        fn start(&self, user: &str, converse: Converse) -> Transaction {
            let dir = CString::new(self.0.to_str().unwrap()).unwrap();
            Transaction::start_with("test", Some(user), converse, |service, user, conversation, handle| {
                // SAFETY: as for `pam_start`.
                unsafe { pam_start_confdir(service, user, conversation, dir.as_ptr(), handle) }
            })
            .unwrap()
        }
    }

    impl Drop for Rules {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const NOBODY: &str = "mrrp-no-such-user";

    #[test]
    fn a_question_is_answered_and_the_delay_is_reported() {
        let rules = Rules::new("question", "auth required pam_unix.so\n");
        let asked = Rc::new(RefCell::new(Vec::new()));
        let log = asked.clone();
        let mut pam = rules.start(
            NOBODY,
            Box::new(move |question| {
                log.borrow_mut().push(format!("{question:?}"));
                Some(Zeroizing::new("wrong".to_owned()))
            }),
        );
        let start = std::time::Instant::now();
        let error = pam.authenticate().unwrap_err();
        assert!(error.is_rejection(), "{error:?}");
        assert!(asked.borrow()[0].starts_with("Secret("), "{:?}", asked.borrow());
        // pam_unix asks for 2 s, which libpam varies, and must not wait for.
        assert!(pam.fail_delay() >= Duration::from_millis(500), "{:?}", pam.fail_delay());
        assert!(start.elapsed() < Duration::from_millis(500), "libpam slept");
    }

    #[test]
    fn a_refused_question_fails() {
        let rules = Rules::new("refused", "auth required pam_unix.so nodelay\n");
        let mut pam = rules.start(NOBODY, Box::new(|_| None));
        assert!(pam.authenticate().is_err());
    }

    #[test]
    fn variables_and_user_come_back() {
        let rules = Rules::new("variables", "auth required pam_permit.so\naccount required pam_permit.so\n");
        let mut pam = rules.start("someone", Box::new(|_| None));
        pam.authenticate().unwrap();
        assert_eq!(pam.check_account().unwrap(), Account::Valid);
        assert_eq!(pam.user().unwrap(), "someone");
        pam.set_variable("XDG_SEAT", "seat0").unwrap();
        pam.set_variable("EQUALS", "a=b").unwrap();
        let mut variables = pam.variables();
        variables.sort();
        assert_eq!(variables, [("EQUALS".into(), "a=b".into()), ("XDG_SEAT".into(), "seat0".into())]);
        assert!(pam.set_variable("NUL", "a\0b").is_err());
    }

    #[test]
    fn a_failure_that_is_no_rejection_says_so() {
        let rules =
            Rules::new("expired", "auth required pam_permit.so\naccount required pam_debug.so acct=acct_expired\n");
        let mut pam = rules.start("someone", Box::new(|_| None));
        pam.authenticate().unwrap();
        let error = pam.check_account().unwrap_err();
        assert!(!error.is_rejection());
        assert!(!error.to_string().is_empty());
    }

    #[test]
    fn an_expired_password_is_told_apart() {
        let rules = Rules::new("renew", "account required pam_debug.so acct=new_authtok_reqd\n");
        let mut pam = rules.start("someone", Box::new(|_| None));
        assert_eq!(pam.check_account().unwrap(), Account::PasswordExpired);
    }

    #[test]
    fn answers_for_c_end_at_a_nul() {
        for (text, expected) in [("", ""), ("pässword", "pässword"), ("ab\0cd", "ab")] {
            let copy = copy_for_c(text);
            // SAFETY: `copy_for_c` returns a C string.
            assert_eq!(unsafe { CStr::from_ptr(copy) }.to_str().unwrap(), expected);
            // SAFETY: it came from `calloc`, and is not used afterwards.
            unsafe { libc::free(copy.cast()) };
        }
    }
}
