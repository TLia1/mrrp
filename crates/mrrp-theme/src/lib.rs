//! Loads a theme and shows Mrrp's state in it (docs/DESIGN.md, "Theme
//! engine").
//!
//! So far there is one theme, and it is built in. Those who show one bring
//! the window: a `slint::platform::Platform` of their own.

#![forbid(unsafe_code)]

mod fonts;
mod view;

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::path::Path;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use slint::{PlatformError, SharedString, Window};
use slint_interpreter::{Compiler, ComponentDefinition, ComponentHandle, ComponentInstance, DiagnosticLevel, Value};

pub use fonts::Fonts;
pub use view::{Choices, Layout, Phase, Session, User, View};

/// The global that every theme talks to.
const GLOBAL: &str = "Mrrp";

/// What `import ... from "@mrrp"` finds.
const INTERFACE: &str = include_str!("../ui/mrrp.slint");
const BUILT_IN: &str = include_str!("../ui/default.slint");

/// Where the two texts above claim to be. No such folder exists.
const BUILT_IN_FOLDER: &str = "/mrrp-built-in";

/// The edition of Slint's language that they are written in.
const EDITION: (u32, u32) = (1, 19);

/// Puts a theme and the interface together. To inherit from the theme's
/// component would hide its options.
const ROOT: &str = r#"export { Greeter } from "theme.slint";
export { Mrrp } from "@mrrp";"#;

/// A theme, ready to be shown on any number of monitors.
pub struct Theme {
    definition: ComponentDefinition,
}

/// Why a theme cannot be shown.
#[derive(Debug)]
pub struct Broken(String);

impl fmt::Display for Broken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Broken {}

/// What the person in front of the theme wants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    SelectUser(usize),
    Submit(SharedString),
    Cancel,
    NextLayout,
}

impl Theme {
    /// The theme that is part of the program.
    pub fn built_in() -> Result<Self, Broken> {
        let mut compiler = Compiler::new();
        compiler.set_edition(EDITION);
        let folder = Path::new(BUILT_IN_FOLDER);
        compiler.set_library_paths(HashMap::from([("mrrp".to_owned(), folder.join("mrrp.slint"))]));
        compiler.set_file_loader(|path| {
            let text = if path.starts_with(BUILT_IN_FOLDER) { built_in_file(path) } else { None };
            Box::pin(std::future::ready(text.map(|text| Ok(text.to_owned()))))
        });
        let result = at_once(compiler.build_from_source(ROOT.to_owned(), folder.join("root.slint")))
            .ok_or_else(|| Broken("the compiler waits for something".to_owned()))?;
        let error = result.diagnostics().find(|diagnostic| diagnostic.level() == DiagnosticLevel::Error);
        if let Some(error) = error {
            return Err(Broken(error.to_string()));
        }
        let definition = result.component("Greeter").ok_or_else(|| Broken("there is no Greeter in it".to_owned()))?;
        Ok(Self { definition })
    }

    /// Shows the theme in the next window of the platform. What is asked of
    /// it goes to `asks`.
    pub fn show(&self, primary: bool, asks: &Rc<dyn Fn(Request)>) -> Result<Screen, PlatformError> {
        let screen = Screen { instance: self.definition.create()?, shown: RefCell::new(None) };
        screen.set_primary(primary);
        screen.connect(asks);
        screen.instance.show()?;
        Ok(screen)
    }
}

impl fmt::Debug for Theme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Theme").field("name", &self.definition.name()).finish()
    }
}

fn built_in_file(path: &Path) -> Option<&'static str> {
    match path.file_name()?.to_str()? {
        "mrrp.slint" => Some(INTERFACE),
        "theme.slint" => Some(BUILT_IN),
        _ => None,
    }
}

/// The result of something that never waits: every file it asks for is there.
fn at_once<T>(future: impl Future<Output = T>) -> Option<T> {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => Some(result),
        Poll::Pending => None,
    }
}

/// A theme on one monitor.
pub struct Screen {
    instance: ComponentInstance,
    /// What it shows.
    shown: RefCell<Option<View>>,
}

impl Screen {
    pub fn window(&self) -> &Window {
        self.instance.window()
    }

    /// Whether this is the monitor with the login form.
    pub fn set_primary(&self, primary: bool) {
        // A theme may do without it.
        let _ = self.instance.set_property("primary", Value::Bool(primary));
    }

    /// Shows `view`, by changing only what is different.
    pub fn update(&self, view: &View) {
        let mut before = self.shown.replace(Some(view.clone()));
        if let Some(before) = &mut before {
            // The theme may have changed them since.
            before.choices = self.choices();
        }
        for (name, value) in view.changes(before.as_ref()) {
            self.instance.set_global_property(GLOBAL, name, value).expect("the interface has this property");
        }
    }

    /// What has been chosen on this monitor. It differs from the view after
    /// the theme has changed it.
    pub fn choices(&self) -> Choices {
        let get = |name| self.instance.get_global_property(GLOBAL, name).expect("the interface has this property");
        let index = |name| f64::try_from(get(name)).map_or(0, |number| number.max(0.0) as usize);
        Choices { user: index("user"), session: index("session"), clean: matches!(get("clean"), Value::Bool(true)) }
    }

    fn connect(&self, asks: &Rc<dyn Fn(Request)>) {
        let on = |name, request: fn(&[Value]) -> Option<Request>| {
            let asks = asks.clone();
            let answer = move |arguments: &[Value]| {
                if let Some(request) = request(arguments) {
                    asks(request);
                }
                Value::Void
            };
            self.instance.set_global_callback(GLOBAL, name, answer).expect("the interface has this callback");
        };
        on("select-user", |arguments| match arguments {
            [Value::Number(index)] if *index >= 0.0 => Some(Request::SelectUser(*index as usize)),
            _ => None,
        });
        on("submit", |arguments| match arguments {
            [Value::String(answer)] => Some(Request::Submit(answer.clone())),
            _ => None,
        });
        on("cancel", |_| Some(Request::Cancel));
        on("next-layout", |_| Some(Request::NextLayout));
    }
}

impl fmt::Debug for Screen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Screen").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType};
    use slint::platform::{Key, Platform, WindowAdapter, WindowEvent};

    use super::*;

    /// Gives every theme the same window.
    struct OneWindow(Rc<MinimalSoftwareWindow>);

    impl Platform for OneWindow {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
            Ok(self.0.clone())
        }
    }

    const SIZE: (u32, u32) = (1280, 800);

    struct Person {
        window: Rc<MinimalSoftwareWindow>,
        screen: Screen,
        asked: Rc<RefCell<Vec<Request>>>,
    }

    /// Each test has a thread of its own, and Slint a platform for each.
    fn in_front_of_the_built_in_theme(primary: bool) -> Person {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
        window.set_size(slint::PhysicalSize::new(SIZE.0, SIZE.1));
        Fonts::find().install().unwrap();
        slint::platform::set_platform(Box::new(OneWindow(window.clone()))).unwrap();
        let asked = Rc::new(RefCell::new(Vec::new()));
        let asks = asked.clone();
        let asks: Rc<dyn Fn(Request)> = Rc::new(move |request| asks.borrow_mut().push(request));
        let screen = Theme::built_in().unwrap().show(primary, &asks).unwrap();
        window.dispatch_event(WindowEvent::WindowActiveChanged(true));
        Person { window, screen, asked }
    }

    impl Person {
        fn press(&self, text: impl Into<SharedString>) {
            let text = text.into();
            self.window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            self.window.dispatch_event(WindowEvent::KeyReleased { text });
        }

        fn type_text(&self, text: &str) {
            text.chars().for_each(|c| self.press(c));
        }

        fn asked(&self) -> Vec<Request> {
            self.asked.take()
        }

        /// How many different colours there are to see: a blank picture has few.
        fn colours(&self) -> usize {
            let mut picture = vec![PremultipliedRgbaColor::default(); (SIZE.0 * SIZE.1) as usize];
            self.window.request_redraw();
            assert!(self.window.draw_if_needed(|renderer| {
                renderer.render(&mut picture, SIZE.0 as usize);
            }));
            let mut colours: Vec<_> = picture.iter().map(|p| (p.red, p.green, p.blue)).collect();
            colours.sort_unstable();
            colours.dedup();
            colours.len()
        }
    }

    fn user(name: &str) -> User {
        User { name: name.to_owned(), label: name.to_owned() }
    }

    fn view() -> View {
        View {
            users: vec![user("alice"), user("bob")],
            sessions: vec![Session { id: "mango".into(), label: "Mango".into(), kind: "wayland".into() }],
            phase: Phase::Prompt,
            prompt: "Password".into(),
            prompt_secret: true,
            time: "12:34".into(),
            ..View::default()
        }
    }

    #[test]
    fn the_built_in_theme_takes_a_password() {
        let person = in_front_of_the_built_in_theme(true);
        person.screen.update(&view());
        person.type_text("pÿê ☃");
        person.press(Key::Return);
        assert_eq!(person.asked(), [Request::Submit("pÿê ☃".into())]);
        // The next one starts with an empty field.
        person.press(Key::Return);
        assert_eq!(person.asked(), [Request::Submit("".into())]);
    }

    #[test]
    fn the_field_has_the_keyboard_again_after_a_session_that_failed() {
        let person = in_front_of_the_built_in_theme(true);
        for phase in [Phase::Prompt, Phase::Starting, Phase::Failed] {
            person.screen.update(&View { phase, ..view() });
            slint::platform::update_timers_and_animations();
            person.colours();
        }
        person.type_text("x");
        person.press(Key::Return);
        assert_eq!(person.asked(), [Request::Submit("x".into())]);
    }

    #[test]
    fn escape_empties_the_field_before_it_goes_back() {
        let person = in_front_of_the_built_in_theme(true);
        person.screen.update(&view());
        person.type_text("wrong");
        person.press(Key::Escape);
        assert_eq!(person.asked(), []);
        person.press(Key::Escape);
        assert_eq!(person.asked(), [Request::Cancel]);
    }

    #[test]
    fn users_and_sessions_are_chosen_with_the_keyboard() {
        let person = in_front_of_the_built_in_theme(true);
        let mut view = view();
        view.sessions.push(Session { id: "sway".into(), label: "Sway".into(), kind: "wayland".into() });
        view.can_start_clean = true;
        person.screen.update(&view);
        person.press(Key::DownArrow);
        assert_eq!(person.asked(), [Request::SelectUser(1)]);
        person.press(Key::Tab);
        person.press(Key::Return);
        assert_eq!(person.screen.choices(), Choices { user: 0, session: 1, clean: false });
        // That brings the keyboard back to the password.
        person.type_text("x");
        person.press(Key::Return);
        assert_eq!(person.asked(), [Request::Submit("x".into())]);
        (0..2).for_each(|_| person.press(Key::Tab));
        person.press(Key::Space);
        assert!(person.screen.choices().clean);
    }

    #[test]
    fn every_phase_can_be_seen() {
        let person = in_front_of_the_built_in_theme(true);
        // Also with nobody and nothing to choose from.
        let empty = View { users: Vec::new(), sessions: Vec::new(), ..view() };
        for view in [view(), empty, View::default()] {
            for phase in [Phase::Idle, Phase::Busy, Phase::Prompt, Phase::Starting, Phase::Failed] {
                person.screen.update(&View { phase, message: "a message".into(), ..view.clone() });
                assert!(person.colours() > 50, "{phase:?}");
            }
        }
    }

    #[test]
    fn the_other_monitors_show_no_login_form() {
        let person = in_front_of_the_built_in_theme(false);
        person.screen.update(&view());
        assert!(person.colours() > 50, "the clock is everywhere");
        person.type_text("x");
        person.press(Key::Return);
        assert_eq!(person.asked(), []);
        person.screen.set_primary(true);
        slint::platform::update_timers_and_animations();
        person.type_text("x");
        person.press(Key::Return);
        assert_eq!(person.asked(), [Request::Submit("x".into())]);
    }
}
