//! Loads a theme and shows Mrrp's state in it (docs/themes.md).
//!
//! The login screen, `mrrp-preview` and `mrrp check` all do it with this, so
//! they agree about what a theme is and what it looks like.

#![forbid(unsafe_code)]

mod fonts;
mod images;
mod options;
mod source;
mod view;
mod window;
mod words;

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

use mrrp_core::config::{Loose, Options, PowerAction, Problem, Recipe, Setting};
use slint::platform::software_renderer::MinimalSoftwareWindow;
use slint::{Image, PlatformError, Rgb8Pixel, SharedPixelBuffer, SharedString};
use slint_interpreter::{ComponentDefinition, ComponentHandle, ComponentInstance, Value};

pub use fonts::Fonts;
pub use images::{Images, Outside, Picture};
pub use options::Described;
pub use source::{DEFAULT, Source, installed};
pub use view::{Choices, Layout, Phase, Session, User, View};
pub use window::Windows;
pub use words::Words;

use options::Refused;

/// The global that every theme talks to.
const GLOBAL: &str = "Mrrp";

/// What `[images]` calls the users' pictures, and how large they are if the
/// theme does not say.
const AVATAR: &str = "avatar";
const AVATAR_SIZE: u32 = 96;

/// A theme, ready to be shown on any number of monitors.
pub struct Theme {
    source: Source,
    definition: ComponentDefinition,
    /// What is set, by `mrrp.toml` or by the theme's own file.
    options: Options,
    images: Rc<RefCell<Images>>,
    avatar: Recipe,
    problems: RefCell<Vec<Problem>>,
}

/// Where a theme is shown: the size in pixels, and how many of them are one
/// of the theme's own.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Monitor {
    pub width: u32,
    pub height: u32,
    pub scale: f32,
}

/// What the person in front of the theme wants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    SelectUser(usize),
    Submit(SharedString),
    Cancel,
    NextLayout,
    Power(PowerAction),
}

impl Theme {
    /// Compiles a theme. `given` are the options from `mrrp.toml`. If it is
    /// broken, the first of the problems says why.
    pub fn load(source: Source, given: &Options, images: Images) -> Result<Self, Vec<Problem>> {
        let (definition, warnings) = source.compile()?;
        let mut options = source.file().defaults.clone();
        options.extend(given.iter().map(|(name, setting)| (name.clone(), setting.clone())));
        let avatar = source.file().images.get(AVATAR).cloned().unwrap_or_default();
        let avatar = Recipe { size: avatar.size.or(Some(AVATAR_SIZE)), ..avatar };
        let problems = source.problems().iter().cloned().chain(warnings).collect();
        Ok(Self {
            source,
            definition,
            options,
            images: Rc::new(RefCell::new(images)),
            avatar,
            problems: RefCell::new(problems),
        })
    }

    /// The theme that is part of the program, with nothing set.
    pub fn built_in() -> Result<Self, Vec<Problem>> {
        Self::load(Source::built_in(), &Options::new(), Images::default())
    }

    pub fn source(&self) -> &Source {
        &self.source
    }

    /// What is wrong with it. Which options do not fit is only known when it
    /// has been shown.
    pub fn problems(&self) -> Vec<Problem> {
        self.problems.borrow().clone()
    }

    /// Shows the theme in a window of its own. What is asked of it goes to
    /// `asks`.
    pub fn show(
        &self,
        windows: &Windows,
        monitor: Monitor,
        primary: bool,
        asks: &Rc<dyn Fn(Request)>,
    ) -> Result<Screen, PlatformError> {
        let (window, instance) = self.create(windows, monitor)?;
        let screen = Screen {
            window,
            instance,
            images: self.images.clone(),
            avatar: self.avatar.clone(),
            monitor,
            shown: RefCell::new(None),
        };
        screen.set_primary(primary);
        screen.connect(asks);
        screen.instance.show()?;
        screen.window.dispatch_event(slint::platform::WindowEvent::WindowActiveChanged(true));
        Ok(screen)
    }

    /// Every option it has, with what it is set to.
    pub fn options(&self, windows: &Windows) -> Result<Vec<Described>, PlatformError> {
        let (_, instance) = self.create(windows, Monitor { width: 1920, height: 1080, scale: 1.0 })?;
        let mut described = options::describe(&self.definition, &instance);
        // What has been made of a picture does not say where it was.
        for option in &mut described {
            if let Some(Setting { value: Loose::Text(text), .. }) = self.options.get(&option.name)
                && option.value == "\"\""
            {
                option.value = mrrp_core::config::quoted(text);
            }
        }
        Ok(described)
    }

    /// Creates it with its options. Nothing has been drawn yet, so nobody
    /// sees what they were before.
    fn create(
        &self,
        windows: &Windows,
        monitor: Monitor,
    ) -> Result<(Rc<MinimalSoftwareWindow>, ComponentInstance), PlatformError> {
        let window = windows.prepare(monitor);
        let instance = self.definition.create()?;
        let mut images = self.images.borrow_mut();
        let recipes = &self.source.file().images;
        // Without those that do not fit.
        let mut used = self.options.clone();
        for (name, setting) in &self.options {
            // It is made from another one, and that may say so.
            let recipe = recipes.get(name).filter(|recipe| recipe.from.is_none());
            let mut fits = |setting: &Setting| {
                let mut load =
                    |path: &str| images.file(&self.source.path(path), recipe.map(|recipe| (recipe, monitor)));
                match options::set((&self.definition, &instance), name, &setting.value, &mut load) {
                    Ok(()) => return true,
                    Err(Refused::Unknown(why)) => self.report(setting.unknown(why)),
                    Err(Refused::Wrong(why)) => self.report(setting.wrong(format!("{name}: {why}"))),
                }
                false
            };
            if fits(setting) {
                continue;
            }
            // What it is if `mrrp.toml` says nothing.
            let default = self.source.file().defaults.get(name).filter(|default| *default != setting);
            match default.filter(|default| fits(default)) {
                Some(default) => used.insert(name.clone(), default.clone()),
                None => used.remove(name),
            };
        }
        for (name, recipe) in recipes.iter().filter(|(name, _)| *name != AVATAR) {
            let from = recipe.from.as_ref().unwrap_or(name);
            let path = match used.get(from).map(|setting| &setting.value) {
                // Done above.
                Some(_) if recipe.from.is_none() => continue,
                Some(Loose::Text(path)) if path.is_empty() => continue,
                Some(Loose::Text(path)) => self.source.path(path),
                // It may be in the `.slint` file.
                _ => match instance.get_property(from) {
                    Ok(Value::Image(image)) => match image.path() {
                        Some(path) => path.to_owned(),
                        None => continue,
                    },
                    _ => {
                        self.report(
                            self.about(format!("[images] speaks of {from}, which is no picture of the theme's")),
                        );
                        continue;
                    }
                },
            };
            match images.file(&path, Some((recipe, monitor))) {
                Ok(image) => {
                    if instance.set_property(name, Value::Image(image)).is_err() {
                        let message = format!("[images] is to make {name}, which is no picture of the theme's");
                        self.report(self.about(message));
                    }
                }
                Err(e) => self.report(self.about(e)),
            }
        }
        images.settle();
        Ok((window, instance))
    }

    fn about(&self, message: String) -> Problem {
        let file = self.source.path(mrrp_core::config::THEME_FILE);
        Problem { file, place: None, severity: mrrp_core::config::Severity::Error, message }
    }

    /// Once, however many monitors there are.
    fn report(&self, problem: Problem) {
        let mut problems = self.problems.borrow_mut();
        if !problems.contains(&problem) {
            problems.push(problem);
        }
    }
}

impl fmt::Debug for Theme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Theme").field("name", &self.source.name()).finish()
    }
}

/// A picture of raw `XRGB8888`, four bytes a pixel with blue first, as the
/// boot splash leaves it. None if there are not that many bytes.
pub fn picture_from_xrgb(bytes: &[u8], width: u32, height: u32) -> Option<Image> {
    let pixels = usize::try_from(u64::from(width) * u64::from(height)).ok()?;
    if bytes.len() != pixels.checked_mul(4)? {
        return None;
    }
    let mut buffer = SharedPixelBuffer::<Rgb8Pixel>::new(width, height);
    for (to, &[blue, green, red, _]) in buffer.make_mut_slice().iter_mut().zip(bytes.as_chunks::<4>().0) {
        *to = Rgb8Pixel { r: red, g: green, b: blue };
    }
    Some(Image::from_rgb8(buffer))
}

/// A theme on one monitor.
pub struct Screen {
    window: Rc<MinimalSoftwareWindow>,
    instance: ComponentInstance,
    images: Rc<RefCell<Images>>,
    avatar: Recipe,
    monitor: Monitor,
    /// What it shows.
    shown: RefCell<Option<View>>,
}

impl Screen {
    /// What it is drawn in, and where its events go.
    pub fn window(&self) -> &Rc<MinimalSoftwareWindow> {
        &self.window
    }

    /// Whether this is the monitor with the login form.
    pub fn set_primary(&self, primary: bool) {
        // A theme may do without it.
        let _ = self.instance.set_property(options::PRIMARY, Value::Bool(primary));
    }

    /// Shows `view`, by changing only what is different.
    pub fn update(&self, view: &View) {
        let mut before = self.shown.replace(Some(view.clone()));
        if let Some(before) = &mut before {
            // The theme may have changed them since.
            before.choices = self.choices();
        }
        // Somebody whose picture is broken has none.
        let load = |picture: &Picture| self.images.borrow_mut().picture(picture, &self.avatar, self.monitor).ok();
        for (name, value) in view.changes(before.as_ref(), load) {
            self.instance.set_global_property(GLOBAL, name, value).expect("the interface has this property");
        }
    }

    /// The boot splash's last picture on this monitor, as `Mrrp.splash`.
    pub fn set_splash(&self, picture: &Image) {
        let picture = Value::Image(picture.clone());
        self.instance.set_global_property(GLOBAL, "splash", picture).expect("the interface has this property");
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
        on("power", |arguments| view::power_action(arguments.first()?).map(Request::Power));
    }
}

impl fmt::Debug for Screen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Screen").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use slint::platform::software_renderer::PremultipliedRgbaColor;
    use slint::platform::{Key, WindowEvent};

    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use mrrp_core::config::Config;

    use super::*;

    const MONITOR: Monitor = Monitor { width: 1280, height: 800, scale: 1.0 };

    struct Person {
        theme: Theme,
        windows: Windows,
        screen: Screen,
        asks: Rc<dyn Fn(Request)>,
        asked: Rc<RefCell<Vec<Request>>>,
        /// What it has drawn: each frame draws only what has changed.
        drawn: RefCell<Vec<PremultipliedRgbaColor>>,
    }

    /// Each test has a thread of its own, and Slint a platform for each.
    fn in_front_of(theme: Theme, primary: bool) -> Person {
        Fonts::built_in().install().unwrap();
        let windows = Windows::install().unwrap();
        let asked = Rc::new(RefCell::new(Vec::new()));
        let asks = asked.clone();
        let asks: Rc<dyn Fn(Request)> = Rc::new(move |request| asks.borrow_mut().push(request));
        let screen = theme.show(&windows, MONITOR, primary, &asks).unwrap();
        let drawn = RefCell::new(vec![PremultipliedRgbaColor::default(); (MONITOR.width * MONITOR.height) as usize]);
        Person { theme, windows, screen, asks, asked, drawn }
    }

    fn in_front_of_the_built_in_theme(primary: bool) -> Person {
        in_front_of(Theme::built_in().unwrap(), primary)
    }

    /// A theme that exists for one test.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str, files: &[(&str, &str)]) -> Self {
            let folder = std::env::temp_dir().join(format!("mrrp-theme-{name}-{}", std::process::id()));
            fs::create_dir_all(&folder).unwrap();
            for (name, text) in files {
                fs::write(folder.join(name), text).unwrap();
            }
            Self(folder)
        }

        fn load(&self, options: &str) -> Result<Theme, Vec<String>> {
            let mut config = Config::default();
            assert_eq!(config.apply(Path::new("mrrp.toml"), &format!("[theme_options]\n{options}")), []);
            Theme::load(Source::at(&self.0), &config.theme_options, Images::default()).map_err(|p| texts(&p))
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn texts(problems: &[Problem]) -> Vec<String> {
        problems.iter().map(ToString::to_string).collect()
    }

    /// Red, and not as wide as any monitor.
    fn picture(folder: &Folder, name: &str) -> PathBuf {
        let path = folder.0.join(name);
        image::RgbImage::from_pixel(30, 20, image::Rgb([255, 0, 0])).save(&path).unwrap();
        path
    }

    impl Person {
        fn press(&self, text: impl Into<SharedString>) {
            let text = text.into();
            self.screen.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            self.screen.window().dispatch_event(WindowEvent::KeyReleased { text });
        }

        fn type_text(&self, text: &str) {
            text.chars().for_each(|c| self.press(c));
        }

        fn click(&self, x: i32, y: i32) {
            let position = slint::LogicalPosition::new(x as f32, y as f32);
            let button = slint::platform::PointerEventButton::Left;
            for event in [
                WindowEvent::PointerMoved { position },
                WindowEvent::PointerPressed { position, button },
                WindowEvent::PointerReleased { position, button },
            ] {
                self.screen.window().dispatch_event(event);
            }
            // What appears now can only be pressed once it is there.
            self.colours();
        }

        fn asked(&self) -> Vec<Request> {
            self.asked.take()
        }

        fn picture(&self) -> Vec<(u8, u8, u8)> {
            let mut picture = self.drawn.borrow_mut();
            self.screen.window().request_redraw();
            assert!(self.screen.window().draw_if_needed(|renderer| {
                renderer.render(&mut picture, MONITOR.width as usize);
            }));
            picture.iter().map(|p| (p.red, p.green, p.blue)).collect()
        }

        /// How many different colours there are to see: a blank picture has few.
        fn colours(&self) -> usize {
            let mut colours = self.picture();
            colours.sort_unstable();
            colours.dedup();
            colours.len()
        }

        fn get(&self, name: &str) -> Value {
            self.screen.instance.get_property(name).unwrap()
        }
    }

    fn user(name: &str) -> User {
        User { name: name.to_owned(), label: name.to_owned(), avatar: None, is_logged_in: false }
    }

    fn view() -> View {
        View {
            users: vec![user("alice"), user("bob")],
            sessions: vec![Session { id: "mango".into(), label: "Mango".into(), kind: "wayland".into() }],
            phase: Phase::Prompt,
            prompt: "Password".into(),
            prompt_secret: true,
            time: "12:34".into(),
            power: vec![PowerAction::Suspend, PowerAction::Restart],
            ..View::default()
        }
    }

    #[test]
    fn a_theme_starts_from_the_splash_s_last_picture() {
        let theme = concat!(
            "import { SplashCover } from \"@mrrp-widgets\";\n",
            "export component Greeter inherits Window {\n",
            "    background: #0000ff;\n",
            "    SplashCover { }\n",
            "}\n",
        );
        let folder = Folder::new("splash", &[("theme.slint", theme)]);
        let person = in_front_of(folder.load("").unwrap(), true);
        let only = |colour| person.picture().iter().all(|pixel| *pixel == colour);
        let (red, blue) = ((255, 0, 0), (0, 0, 255));
        person.windows.stop_time(Duration::ZERO);
        assert!(only(blue), "without Mlem, the theme at once");

        // Red, as Mlem leaves it: XRGB8888, blue first in memory.
        let pixels = (MONITOR.width * MONITOR.height) as usize;
        assert!(picture_from_xrgb(&[0, 0, 255, 0].repeat(pixels - 1), MONITOR.width, MONITOR.height).is_none());
        let splash = picture_from_xrgb(&[0, 0, 255, 0].repeat(pixels), MONITOR.width, MONITOR.height).unwrap();
        person.screen.set_splash(&splash);
        person.windows.stop_time(Duration::from_millis(1));
        assert!(only(red), "the first frame is the splash's last");
        person.windows.stop_time(Duration::from_millis(250));
        assert!(only(red), "it holds");
        person.windows.stop_time(Duration::from_millis(400));
        person.windows.stop_time(Duration::from_millis(1500));
        assert!(only(blue), "and then it has faded into the theme");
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

    #[test]
    fn what_cannot_be_undone_is_pressed_twice() {
        let person = in_front_of_the_built_in_theme(true);
        person.screen.update(&view());
        // The session, the two users, and then what the computer can do.
        (0..4).for_each(|_| person.press(Key::Tab));
        person.press(Key::Return);
        assert_eq!(person.asked(), [Request::Power(PowerAction::Suspend)]);
        person.press(Key::Tab);
        person.press(Key::Return);
        assert_eq!(person.asked(), []);
        person.press(Key::Return);
        assert_eq!(person.asked(), [Request::Power(PowerAction::Restart)]);
    }

    /// Everything that is written in Slint in the theme guide works as it is there.
    #[test]
    fn the_examples_in_the_guide_are_real() {
        let guide = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/themes.md")).unwrap();
        let blocks = guide.split("```slint\n").skip(1).map(|rest| rest.split("```").next().unwrap());
        let themes: Vec<&str> = blocks.filter(|block| block.contains("component Greeter")).collect();
        assert_eq!(themes.len(), 3);
        for (number, theme) in themes.into_iter().enumerate() {
            // Each needs a platform of its own.
            let name = format!("example-{number}");
            let folder = Folder::new(&name, &[("theme.slint", theme)]);
            let check = move || {
                let person = in_front_of(folder.load("").unwrap(), true);
                assert_eq!(texts(&person.theme.problems()), [""; 0]);
                person.screen.update(&view());
                assert!(person.colours() > 50);
                person.type_text("secret");
                person.press(Key::Return);
                assert_eq!(person.asked(), [Request::Submit("secret".into())]);
            };
            std::thread::spawn(check).join().unwrap();
        }
    }

    fn in_front_of_the_bundled_theme(name: &str) -> Person {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../themes").join(name);
        let theme = Theme::load(Source::at(&folder), &Options::new(), Images::default()).unwrap();
        let person = in_front_of(theme, true);
        assert_eq!(texts(&person.theme.problems()), [""; 0]);
        person
    }

    #[test]
    fn the_side_panel_takes_a_password() {
        let person = in_front_of_the_bundled_theme("side-panel");
        person.screen.update(&view());
        person.type_text("x");
        person.press(Key::Return);
        assert_eq!(person.asked(), [Request::Submit("x".into())]);
    }

    /// Every part of it that can be pressed, where it is at this size.
    #[test]
    fn penumbra_does_all_that_is_pressed() {
        let person = in_front_of_the_bundled_theme("penumbra");
        let mut view = view();
        view.sessions.push(Session { id: "plasma".into(), label: "Plasma".into(), kind: "wayland".into() });
        view.layouts = ["fr", "us"].map(|id| Layout { id: id.into(), label: id.into() }).into();
        view.power.push(PowerAction::PowerOff);
        person.screen.update(&view);
        person.type_text("x");
        person.press(Key::Return);
        assert_eq!(person.asked(), [Request::Submit("x".into())]);
        person.type_text("y");
        person.click(774, 616);
        assert_eq!(person.asked(), [Request::Submit("y".into())], "the arrow");

        person.click(640, 555);
        assert_eq!(person.asked(), [Request::SelectUser(1)], "the name");
        person.click(731, 616);
        assert_eq!(person.asked(), [Request::NextLayout], "the layout");

        person.click(880, 759);
        person.click(880, 762);
        assert_eq!(person.screen.choices().session, 1, "the second session in the list");
        person.click(1040, 759);
        assert_eq!(person.asked(), [Request::Power(PowerAction::Suspend)], "suspend asks nothing");
        for (button, action) in [(1128, PowerAction::Restart), (1212, PowerAction::PowerOff)] {
            person.click(button, 759);
            person.press(Key::Return);
            assert_eq!(person.asked(), [], "Cancel has the keyboard");
            person.click(button, 759);
            person.press(Key::Escape);
            person.click(button, 759);
            person.click(600, 420);
            assert_eq!(person.asked(), [Request::Power(action)], "OK");
        }
        // And back to the password, after all that.
        person.type_text("z");
        person.press(Key::Return);
        assert_eq!(person.asked(), [Request::Submit("z".into())]);
    }

    const OPTIONS: &str = r#"
        export struct Link { label: string, colour: color, at-end: bool }
        export component Greeter inherits Window {
            in property <string> title-text: "a";
            in property <bool> show-clock: true;
            in property <int> count: 3;
            in property <length> panel: 520px;
            in property <duration> fade: 2s;
            in-out property <color> accent: #89b4fa;
            in property <brush> back: accent;
            in property <image> wallpaper;
            in property <image> wallpaper-blurred;
            in property <Link> link: { label: "x", colour: red, at-end: true };
            in property <[string]> words;
            in property <[color]> colours;
            in property <[image]> pictures;
            in property <[Link]> links: [{ label: "y" }];
            in property <TextHorizontalAlignment> alignment;
            out property <int> result: 1;
            background: accent;
            Image { width: 100%; height: 50%; y: 0px; source: root.wallpaper; image-fit: cover; }
        }
    "#;

    #[test]
    fn options_of_every_type() {
        let folder = Folder::new("options", &[("theme.slint", OPTIONS)]);
        picture(&folder, "a.png");
        let theme = folder.load(concat!(
            "title_text = \"b\"\nshow-clock = false\ncount = 4\npanel = 100.5\nfade = 250\n",
            "accent = \"#ff000080\"\nback = \"#0f0\"\nwallpaper = \"a.png\"\n",
            "link = { label = \"z\" }\nwords = [\"#fff\", \"b\"]\ncolours = [\"#fff\"]\npictures = [\"a.png\"]\n",
            "links = [{ label = \"1\", colour = \"#000000\" }, { at_end = true }]\n",
        ));
        let person = in_front_of(theme.unwrap(), true);
        assert_eq!(texts(&person.theme.problems()), [""; 0]);
        let described = person.theme.options(&person.windows).unwrap();
        let described: Vec<_> = described.iter().map(|o| (o.name.as_str(), o.kind, o.value.as_str())).collect();
        for expected in [
            ("title-text", "a string", "\"b\""),
            ("show-clock", "true or false", "false"),
            ("count", "a number", "4"),
            ("panel", "a number", "100.5"),
            ("fade", "a number", "250"),
            ("accent", "a colour", "\"#ff000080\""),
            ("back", "a colour", "\"#00ff00\""),
            ("wallpaper", "the path of an image", "\"a.png\""),
            ("link", "a table", "{ at-end = true, colour = \"#ff0000\", label = \"z\" }"),
            ("words", "a list", "[\"#fff\", \"b\"]"),
            ("colours", "a list", "[\"#ffffff\"]"),
        ] {
            assert!(described.contains(&expected), "{expected:?} in {described:?}");
        }
        let names: Vec<&str> = described.iter().map(|(name, ..)| *name).collect();
        assert!(!names.contains(&"alignment") && !names.contains(&"result"), "{names:?}");
    }

    #[test]
    fn options_that_do_not_fit() {
        let folder = Folder::new("wrong-options", &[("theme.slint", OPTIONS)]);
        let theme = folder.load(concat!(
            "panel = \"wide\"\naccent = \"red\"\nwall_paper = \"a.png\"\nresult = 2\nprimary = false\n",
            "wallpaper = \"none.png\"\nlink = { lable = \"z\" }\ncolours = [\"x\"]\nalignment = \"left\"\n",
            "count = [1]\nwords = \"a\"\n",
        ));
        let person = in_front_of(theme.unwrap(), true);
        let before = person.theme.problems().len();
        person.theme.show(&person.windows, MONITOR, false, &person.asks).unwrap();
        let problems = texts(&person.theme.problems());
        assert_eq!(problems.len(), before, "once, not once for every monitor");
        for expected in [
            "mrrp.toml:2:9 panel: expected a number, not a string",
            "mrrp.toml:3:10 accent: expected a colour such as \"#89b4fa\", not \"red\"",
            "mrrp.toml:4:1 the theme has no option called wall-paper, did you mean wallpaper?",
            "mrrp.toml:5:1 result is what the theme says, and no option",
            "mrrp.toml:6:1 Mrrp itself says which monitor is the primary one",
            "mrrp.toml:8:8 link: expected some of at-end, colour, label, not lable",
            "mrrp.toml:10:13 alignment: this option cannot be set from a file",
            "mrrp.toml:11:9 count: expected a number, not a list",
            "mrrp.toml:12:9 words: expected a list, not a string",
        ] {
            assert!(problems.iter().any(|problem| problem == expected), "{expected} in {problems:#?}");
        }
        assert!(problems.iter().any(|problem| problem.contains("none.png: No such file")), "{problems:#?}");
        assert!(problems.contains(&"mrrp.toml:9:11 colours: expected a colour such as \"#89b4fa\", not \"x\"".into()));
        // The others are as the theme has them.
        assert_eq!(person.get("panel"), Value::Number(520.0));
        assert!(person.colours() > 0);
    }

    const IMAGES: &str = concat!(
        "[defaults]\nwallpaper = \"a.png\"\n[images]\nwallpaper = { fit = \"cover\" }\n",
        "wallpaper-blurred = { from = \"wallpaper\", fit = \"cover\", blur = 8 }\n",
    );

    #[test]
    fn pictures_fit_the_monitor() {
        let folder = Folder::new("images", &[("theme.slint", OPTIONS), ("theme.toml", IMAGES)]);
        picture(&folder, "a.png");
        let person = in_front_of(folder.load("").unwrap(), true);
        assert_eq!(texts(&person.theme.problems()), [""; 0]);
        for name in ["wallpaper", "wallpaper-blurred"] {
            let Value::Image(image) = person.get(name) else { panic!("{name} is no image") };
            assert_eq!((image.size().width, image.size().height), (1280, 800), "{name}");
        }
        assert_eq!(person.picture()[0], (255, 0, 0));
        // `mrrp.toml` can take it away.
        let theme = folder.load("wallpaper = \"\"\n").unwrap();
        let screen = theme.show(&person.windows, MONITOR, true, &person.asks).unwrap();
        for name in ["wallpaper", "wallpaper-blurred"] {
            let Ok(Value::Image(image)) = screen.instance.get_property(name) else { panic!("{name} is no image") };
            assert_eq!(image.size().width, 0, "{name}");
        }
        // A mistake in it does not.
        for (wrong, why) in [("3", "expected the path of an image"), ("\"none.png\"", "none.png: No such file")] {
            let theme = folder.load(&format!("wallpaper = {wrong}\n")).unwrap();
            let screen = theme.show(&person.windows, MONITOR, true, &person.asks).unwrap();
            let problems = texts(&theme.problems());
            assert!(matches!(&problems[..], [problem] if problem.contains(why)), "{problems:#?}");
            for name in ["wallpaper", "wallpaper-blurred"] {
                let Ok(Value::Image(image)) = screen.instance.get_property(name) else { panic!("{name} is no image") };
                assert_eq!(image.size().width, 1280, "{name}");
            }
        }
    }

    #[test]
    fn a_wallpaper_from_outside_is_opened_before() {
        let folder = Folder::new("outside", &[("theme.slint", OPTIONS), ("theme.toml", IMAGES)]);
        let elsewhere = Folder::new("elsewhere", &[]);
        let path = picture(&elsewhere, "b.png");
        let mut config = Config::default();
        config.apply(Path::new("mrrp.toml"), &format!("[theme_options]\nwallpaper = \"{}\"\n", path.display()));
        let images = Images::new(Outside::open(&config.theme_options), None);
        // Out of reach from now on.
        drop(elsewhere);
        let theme = Theme::load(Source::at(&folder.0), &config.theme_options, images).unwrap();
        let person = in_front_of(theme, true);
        assert_eq!(texts(&person.theme.problems()), [""; 0]);
        assert_eq!(person.picture()[0], (255, 0, 0));
    }

    #[test]
    fn an_avatar_is_shown_and_a_broken_one_is_none() {
        let person = in_front_of_the_built_in_theme(true);
        let folder = Folder::new("avatar", &[("broken.png", "x")]);
        let open = |path: PathBuf| Some(Picture::from(fs::File::open(path).unwrap()));
        let has_red = |avatar| {
            let mut view = view();
            view.users[0].avatar = avatar;
            person.screen.update(&view);
            person.picture().contains(&(255, 0, 0))
        };
        assert!(has_red(open(picture(&folder, "a.png"))));
        assert!(!has_red(open(folder.0.join("broken.png"))));
        assert!(!has_red(None));
    }

    #[test]
    fn a_broken_theme_says_why() {
        let problems = |text: &str| {
            let folder = Folder::new("broken", &[("theme.slint", text)]);
            folder.load("").map(|_| ()).unwrap_err()
        };
        let syntax = problems("export component Greeter inherits Window {\n  width: 3apples;\n}\n");
        assert!(syntax[0].starts_with("theme.slint:2:10 "), "{syntax:?}");
        let none = problems("export component Login inherits Window { }\n");
        assert!(none[0].starts_with("theme.slint") && none[0].contains("Greeter"), "{none:?}");
        let folder = Folder::new("empty", &[]);
        let missing = folder.load("").map(|_| ()).unwrap_err();
        assert!(missing[0].contains("theme.slint"), "{missing:?}");
    }
}
