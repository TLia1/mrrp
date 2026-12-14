//! From keys to text: the layout, dead keys and Compose, held keys, and the
//! lights of the locks (docs/DESIGN.md, "Input and the event loop").

use std::ffi::OsStr;
use std::time::{Duration, Instant};

use input::Led;
use mrrp_core::config::Repeat;
use mrrp_sys::log;
use slint::SharedString;
use slint::platform::Key;
use xkbcommon::xkb::{self, KeyDirection, Keycode, Keysym, compose};

use crate::layouts::Names;

/// XKB counts keys as X11 does, which starts 8 later than the kernel.
const OFFSET: u32 = 8;

/// The sequences that are used if those of the system's language are not to
/// be had. X11 has the same for most languages.
const COMMON_SEQUENCES: &str = "en_US.UTF-8";

/// What a key leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Nothing,
    /// For the theme: what has been typed, or a key that Slint knows by a
    /// character of its own.
    Press(SharedString),
    Release(SharedString),
    /// Ctrl+Alt and a function key.
    SwitchVt(i32),
    /// Super+Space.
    NextLayout,
    /// Ctrl+Alt+Backspace.
    DefaultTheme,
}

/// All keyboards together, as if they were one.
pub struct Keyboard {
    state: xkb::State,
    keymap: xkb::Keymap,
    layouts: u32,
    /// None if the system has no such sequences.
    compose: Option<compose::State>,
    /// What the theme was told about keys that are still down.
    down: Vec<(Keycode, SharedString)>,
    repeat: Repeat,
    repeating: Option<Repeating>,
}

struct Repeating {
    key: Keycode,
    text: SharedString,
    next: Instant,
}

impl Keyboard {
    /// `language` is the locale that decides about Compose. An impossible
    /// layout becomes the one that every system has.
    pub fn new(names: &Names, language: Option<&str>, num_lock: bool, repeat: Repeat) -> Option<Self> {
        let context = xkb::Context::new(xkb::CONTEXT_NO_ENVIRONMENT_NAMES);
        let compile = |names: &Names| {
            let Names { model, layout, variant, options } = names;
            let flags = xkb::KEYMAP_COMPILE_NO_FLAGS;
            xkb::Keymap::new_from_names(&context, "", model, layout, variant, options.clone(), flags)
        };
        let keymap = compile(names).or_else(|| {
            log!("there is no keyboard layout {:?} with the variant {:?}", names.layout, names.variant);
            compile(&Names::default())
        })?;
        let locked = if num_lock { mask(&keymap, xkb::MOD_NAME_NUM) } else { 0 };
        Some(Self {
            state: state(&keymap, locked, 0),
            layouts: keymap.num_layouts(),
            keymap,
            compose: sequences(&context, language),
            down: Vec::new(),
            repeat,
            repeating: None,
        })
    }

    /// `key` is the kernel's number for it.
    pub fn press(&mut self, key: u32, now: Instant) -> Effect {
        let key = Keycode::new(key + OFFSET);
        // Before the update: a lock does not change the key that sets it.
        let symbol = self.state.key_get_one_sym(key);
        self.state.update_key(key, KeyDirection::Down);
        let first = Keysym::XF86_Switch_VT_1.raw();
        if (first..first + 12).contains(&symbol.raw()) {
            self.repeating = None;
            return Effect::SwitchVt((symbol.raw() - first) as i32 + 1);
        }
        // Once, and whatever the layout calls it: X11 used to end with it.
        let is_backspace = symbol == Keysym::BackSpace || symbol == Keysym::Terminate_Server;
        if is_backspace && self.is_active(xkb::MOD_NAME_CTRL) && self.is_active(xkb::MOD_NAME_ALT) {
            self.repeating = None;
            return Effect::DefaultTheme;
        }
        if symbol == Keysym::space && self.is_active(xkb::MOD_NAME_LOGO) {
            return Effect::NextLayout;
        }
        let (text, composed) = match self.composed(symbol) {
            Composed::Not => (text_of(symbol), false),
            Composed::Yes(text) => (Some(text.into()), true),
            Composed::Partly => (None, false),
        };
        // Others go on while a modifier is pressed.
        if !symbol.is_modifier_key() {
            self.repeating = None;
        }
        let Some(text) = text else { return Effect::Nothing };
        // Enter would answer the next question too.
        let acts = matches!(symbol, Keysym::Return | Keysym::KP_Enter | Keysym::Escape);
        if self.keymap.key_repeats(key) && !composed && !acts && self.repeat.rate > 0 {
            let next = now + Duration::from_millis(self.repeat.delay.into());
            self.repeating = Some(Repeating { key, text: text.clone(), next });
        }
        self.down.push((key, text.clone()));
        Effect::Press(text)
    }

    pub fn release(&mut self, key: u32) -> Effect {
        let key = Keycode::new(key + OFFSET);
        self.state.update_key(key, KeyDirection::Up);
        self.repeating.take_if(|repeating| repeating.key == key);
        match self.down.iter().position(|(down, _)| *down == key) {
            Some(index) => Effect::Release(self.down.swap_remove(index).1),
            None => Effect::Nothing,
        }
    }

    /// When the key that is held down types again.
    pub fn next_repeat(&self) -> Option<Instant> {
        self.repeating.as_ref().map(|repeating| repeating.next)
    }

    /// What it types, if it is time.
    pub fn repeated(&mut self, now: Instant) -> Option<SharedString> {
        let repeating = self.repeating.as_mut().filter(|repeating| repeating.next <= now)?;
        // Once, however long it took to get here.
        repeating.next = now + Duration::from_secs(1) / self.repeat.rate.max(1);
        Some(repeating.text.clone())
    }

    /// The key that is held down has had its effect.
    pub fn stop_repeating(&mut self) {
        self.repeating = None;
    }

    /// Nobody will say which keys are released from now on: the keyboards are
    /// gone, or belong to someone else. Returns what to tell the theme.
    pub fn release_all(&mut self) -> Vec<SharedString> {
        self.repeating = None;
        if let Some(compose) = &mut self.compose {
            compose.reset();
        }
        let locked = self.state.serialize_mods(xkb::STATE_MODS_LOCKED);
        self.state = state(&self.keymap, locked, self.state.serialize_layout(xkb::STATE_LAYOUT_LOCKED));
        self.down.drain(..).map(|(_, text)| text).collect()
    }

    /// Which of the layouts the keys have now.
    pub fn layout(&self) -> usize {
        self.state.serialize_layout(xkb::STATE_LAYOUT_EFFECTIVE) as usize
    }

    pub fn next_layout(&mut self) {
        let [depressed, latched, locked] = [xkb::STATE_MODS_DEPRESSED, xkb::STATE_MODS_LATCHED, xkb::STATE_MODS_LOCKED]
            .map(|part| self.state.serialize_mods(part));
        let next = (self.state.serialize_layout(xkb::STATE_LAYOUT_LOCKED) + 1) % self.layouts.max(1);
        self.state.update_mask(depressed, latched, locked, 0, 0, next);
    }

    pub fn caps_lock(&self) -> bool {
        self.state.mod_name_is_active(xkb::MOD_NAME_CAPS, xkb::STATE_MODS_LOCKED)
    }

    /// What every keyboard should have lit.
    pub fn lights(&self) -> Led {
        let lights = [
            (xkb::LED_NAME_CAPS, Led::CAPSLOCK),
            (xkb::LED_NAME_NUM, Led::NUMLOCK),
            (xkb::LED_NAME_SCROLL, Led::SCROLLLOCK),
        ];
        lights.into_iter().filter(|(name, _)| self.state.led_name_is_active(*name)).map(|(_, led)| led).collect()
    }

    fn is_active(&self, modifier: &str) -> bool {
        self.state.mod_name_is_active(modifier, xkb::STATE_MODS_EFFECTIVE)
    }

    /// Whether the key is part of a sequence such as a dead accent and its
    /// letter.
    fn composed(&mut self, symbol: Keysym) -> Composed {
        let Some(compose) = &mut self.compose else { return Composed::Not };
        if compose.feed(symbol) == compose::FeedResult::Ignored {
            return Composed::Not;
        }
        match compose.status() {
            compose::Status::Nothing => Composed::Not,
            compose::Status::Composing => Composed::Partly,
            compose::Status::Composed => Composed::Yes(compose.utf8().unwrap_or_default()),
            // No such sequence: the keys are lost, as they are elsewhere.
            compose::Status::Cancelled => Composed::Partly,
        }
    }
}

enum Composed {
    Not,
    Partly,
    Yes(String),
}

fn state(keymap: &xkb::Keymap, locked: xkb::ModMask, layout: xkb::LayoutIndex) -> xkb::State {
    let mut state = xkb::State::new(keymap);
    state.update_mask(0, 0, locked, 0, 0, layout);
    state
}

fn mask(keymap: &xkb::Keymap, modifier: &str) -> xkb::ModMask {
    1u32.checked_shl(keymap.mod_get_index(modifier)).unwrap_or(0)
}

fn sequences(context: &xkb::Context, language: Option<&str>) -> Option<compose::State> {
    // The theme takes nothing but UTF-8, and `C` has no sequences at all.
    let own = language.filter(|name| name.to_ascii_lowercase().replace('-', "").ends_with("utf8"));
    let load = |name| compose::Table::new_from_locale(context, OsStr::new(name), compose::COMPILE_NO_FLAGS).ok();
    let table = own.and_then(load).or_else(|| load(COMMON_SEQUENCES));
    if table.is_none() {
        log!("there are no Compose sequences, so dead keys do nothing");
    }
    table.map(|table| compose::State::new(&table, compose::STATE_NO_FLAGS))
}

/// Slint's name for the key, or the character.
fn text_of(symbol: Keysym) -> Option<SharedString> {
    let key = match symbol {
        Keysym::BackSpace => Key::Backspace,
        Keysym::Tab | Keysym::KP_Tab => Key::Tab,
        Keysym::ISO_Left_Tab => Key::Backtab,
        Keysym::Return | Keysym::KP_Enter | Keysym::ISO_Enter => Key::Return,
        Keysym::Escape => Key::Escape,
        Keysym::Delete | Keysym::KP_Delete => Key::Delete,
        Keysym::Insert | Keysym::KP_Insert => Key::Insert,
        Keysym::Home | Keysym::KP_Home => Key::Home,
        Keysym::End | Keysym::KP_End => Key::End,
        Keysym::Prior | Keysym::KP_Prior => Key::PageUp,
        Keysym::Next | Keysym::KP_Next => Key::PageDown,
        Keysym::Up | Keysym::KP_Up => Key::UpArrow,
        Keysym::Down | Keysym::KP_Down => Key::DownArrow,
        Keysym::Left | Keysym::KP_Left => Key::LeftArrow,
        Keysym::Right | Keysym::KP_Right => Key::RightArrow,
        Keysym::Shift_L => Key::Shift,
        Keysym::Shift_R => Key::ShiftR,
        Keysym::Control_L => Key::Control,
        Keysym::Control_R => Key::ControlR,
        Keysym::Alt_L | Keysym::Alt_R => Key::Alt,
        Keysym::Super_L | Keysym::Meta_L => Key::Meta,
        Keysym::Super_R | Keysym::Meta_R => Key::MetaR,
        Keysym::Menu => Key::Menu,
        // AltGr only chooses the character, and the character is all that
        // the theme has to know.
        symbol if symbol.is_modifier_key() => return None,
        symbol => return char::from_u32(xkb::keysym_to_utf32(symbol)).filter(|c| !c.is_control()).map(Into::into),
    };
    Some(key.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    // The kernel's numbers, named as on a keyboard of the United States.
    const ESC: u32 = 1;
    const BACKSPACE: u32 = 14;
    const TAB: u32 = 15;
    const Q: u32 = 16;
    const E: u32 = 18;
    const LEFT_BRACKET: u32 = 26;
    const ENTER: u32 = 28;
    const CTRL: u32 = 29;
    const A: u32 = 30;
    const SHIFT: u32 = 42;
    const ALT: u32 = 56;
    const SPACE: u32 = 57;
    const CAPS_LOCK: u32 = 58;
    const NUM_LOCK: u32 = 69;
    const KEYPAD_7: u32 = 71;
    const F3: u32 = 61;
    const ALT_GR: u32 = 100;
    const SUPER: u32 = 125;

    const REPEAT: Repeat = Repeat { delay: 400, rate: 25 };

    fn keyboard(layout: &str, variant: &str) -> Keyboard {
        let names = Names { layout: layout.to_owned(), variant: variant.to_owned(), ..Names::default() };
        Keyboard::new(&names, Some("fr_FR.UTF-8"), false, REPEAT).expect("the keymaps of xkeyboard-config")
    }

    fn press(text: impl Into<SharedString>) -> Effect {
        Effect::Press(text.into())
    }

    /// Presses and releases each key.
    fn tap(keyboard: &mut Keyboard, keys: &[u32]) -> Vec<Effect> {
        let now = Instant::now();
        let mut effects = Vec::new();
        for key in keys {
            effects.push(keyboard.press(*key, now));
            keyboard.release(*key);
        }
        effects
    }

    #[test]
    fn letters_follow_the_layout() {
        assert_eq!(tap(&mut keyboard("us", ""), &[Q, A]), [press("q"), press("a")]);
        assert_eq!(tap(&mut keyboard("fr", "latin9"), &[Q, A, 3]), [press("a"), press("q"), press("é")]);
        // There is always some layout.
        assert_eq!(tap(&mut keyboard("no-such", ""), &[Q]), [press("q")]);
    }

    #[test]
    fn an_accent_waits_for_its_letter() {
        let mut french = keyboard("fr", "latin9");
        assert_eq!(tap(&mut french, &[LEFT_BRACKET, E]), [Effect::Nothing, press("ê")]);
        assert_eq!(tap(&mut french, &[LEFT_BRACKET, SPACE]), [Effect::Nothing, press("^")]);
        // There is no such letter.
        assert_eq!(tap(&mut french, &[LEFT_BRACKET, ENTER, E]), [Effect::Nothing, Effect::Nothing, press("e")]);
        // Also with a shift in between, for the diaeresis.
        french.press(SHIFT, Instant::now());
        assert_eq!(french.press(LEFT_BRACKET, Instant::now()), Effect::Nothing);
        french.release(LEFT_BRACKET);
        french.release(SHIFT);
        assert_eq!(tap(&mut french, &[E]), [press("ë")]);
        // Also where the system's language is none.
        for language in [None, Some("C"), Some("xx_XX.UTF-8")] {
            let names = Names { layout: "fr".to_owned(), ..Names::default() };
            let mut keyboard = Keyboard::new(&names, language, false, REPEAT).unwrap();
            assert_eq!(tap(&mut keyboard, &[LEFT_BRACKET, E])[1], press("ê"));
        }
    }

    #[test]
    fn the_theme_hears_of_keys_that_are_no_letters() {
        let mut keyboard = keyboard("us", "");
        let keys = tap(&mut keyboard, &[ENTER, ESC, TAB, BACKSPACE]);
        assert_eq!(keys, [press(Key::Return), press(Key::Escape), press(Key::Tab), press(Key::Backspace)]);
        let now = Instant::now();
        assert_eq!(keyboard.press(SHIFT, now), press(Key::Shift));
        assert_eq!(keyboard.press(TAB, now), press(Key::Backtab));
        assert_eq!(keyboard.press(A, now), press("A"));
        assert_eq!(keyboard.release(SHIFT), Effect::Release(Key::Shift.into()));
        // What was pressed is released, whatever the key means now.
        assert_eq!(keyboard.release(A), Effect::Release("A".into()));
        assert_eq!(keyboard.release(A), Effect::Nothing);
        // Not what a terminal would make of it: Slint has the same character
        // for another key.
        keyboard.press(CTRL, now);
        assert_eq!(keyboard.press(Q, now), press("q"));
        assert_eq!(tap(&mut self::keyboard("fr", ""), &[ALT_GR]), [Effect::Nothing]);
    }

    #[test]
    fn some_keys_are_not_for_the_theme() {
        let now = Instant::now();
        let mut keyboard = keyboard("us,fr", ",latin9");
        keyboard.press(CTRL, now);
        keyboard.press(ALT, now);
        assert_eq!(keyboard.press(F3, now), Effect::SwitchVt(3));
        // The other VT gets to see that they are released.
        assert_eq!(keyboard.release_all(), [SharedString::from(Key::Control), Key::Alt.into()]);
        assert_eq!(tap(&mut keyboard, &[F3]), [Effect::Nothing]);
        keyboard.press(SUPER, now);
        assert_eq!(keyboard.press(SPACE, now), Effect::NextLayout);
        assert_eq!(keyboard.release(SPACE), Effect::Nothing);
    }

    #[test]
    fn the_layouts_take_turns() {
        let mut keyboard = keyboard("us,fr", "");
        assert_eq!((keyboard.layout(), tap(&mut keyboard, &[Q])), (0, vec![press("q")]));
        keyboard.press(SUPER, Instant::now());
        keyboard.next_layout();
        assert_eq!(keyboard.release(SUPER), Effect::Release(Key::Meta.into()));
        assert_eq!((keyboard.layout(), tap(&mut keyboard, &[Q])), (1, vec![press("a")]));
        keyboard.release_all();
        assert_eq!(keyboard.layout(), 1);
        keyboard.next_layout();
        assert_eq!(keyboard.layout(), 0);
    }

    #[test]
    fn the_lights_follow_the_locks() {
        let mut keyboard = keyboard("us", "");
        assert_eq!((keyboard.lights(), keyboard.caps_lock()), (Led::empty(), false));
        tap(&mut keyboard, &[CAPS_LOCK]);
        assert_eq!((keyboard.lights(), keyboard.caps_lock()), (Led::CAPSLOCK, true));
        assert_eq!(tap(&mut keyboard, &[A]), [press("A")]);
        tap(&mut keyboard, &[NUM_LOCK]);
        assert_eq!(keyboard.lights(), Led::CAPSLOCK | Led::NUMLOCK);
        assert_eq!(tap(&mut keyboard, &[KEYPAD_7]), [press("7")]);
        keyboard.release_all();
        assert_eq!(keyboard.lights(), Led::CAPSLOCK | Led::NUMLOCK);
        tap(&mut keyboard, &[CAPS_LOCK, NUM_LOCK]);
        assert_eq!(keyboard.lights(), Led::empty());
        assert_eq!(tap(&mut keyboard, &[KEYPAD_7]), [press(Key::Home)]);

        let mut keyboard = Keyboard::new(&Names::default(), None, true, REPEAT).unwrap();
        assert_eq!(keyboard.lights(), Led::NUMLOCK);
        assert_eq!(tap(&mut keyboard, &[KEYPAD_7]), [press("7")]);
    }

    #[test]
    fn a_key_that_is_held_types_again() {
        let mut keyboard = keyboard("fr", "latin9");
        let start = Instant::now();
        let ms = Duration::from_millis;
        assert_eq!(keyboard.next_repeat(), None);
        keyboard.press(E, start);
        assert_eq!(keyboard.next_repeat(), Some(start + ms(400)));
        assert_eq!(keyboard.repeated(start + ms(399)), None);
        assert_eq!(keyboard.repeated(start + ms(400)), Some("e".into()));
        assert_eq!(keyboard.next_repeat(), Some(start + ms(440)));
        // Late, but not twice.
        assert_eq!(keyboard.repeated(start + ms(900)), Some("e".into()));
        assert_eq!(keyboard.repeated(start + ms(901)), None);
        // The last key counts, and a modifier is none.
        keyboard.press(A, start);
        keyboard.press(SHIFT, start);
        keyboard.release(E);
        assert_eq!(keyboard.repeated(start + ms(400)), Some("q".into()));
        keyboard.release(A);
        assert_eq!(keyboard.next_repeat(), None);
        keyboard.press(A, start);
        keyboard.release_all();
        assert_eq!(keyboard.next_repeat(), None);
        keyboard.press(BACKSPACE, start);
        assert!(keyboard.next_repeat().is_some());
        keyboard.press(ENTER, start);
        assert_eq!(keyboard.next_repeat(), None, "it would also answer the next question");

        let mut keyboard = Keyboard::new(&Names::default(), None, false, Repeat { delay: 400, rate: 0 }).unwrap();
        keyboard.press(E, start);
        assert_eq!(keyboard.next_repeat(), None);
    }
}
