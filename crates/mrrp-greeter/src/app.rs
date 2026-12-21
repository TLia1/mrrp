//! The greeter's one thread: it sleeps until a key, a device, a screen, the
//! daemon or the worker wakes it (docs/design/input.md).

use std::cell::RefCell;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsFd, OwnedFd};
use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use libseat::SeatEvent;
use mrrp_core::config::{self, Config, Numlock, Options, Problem, Severity};
use mrrp_core::layouts::Names;
use mrrp_core::message::{Answer, FromGreeter, Prompt, ToGreeter};
use mrrp_core::seat::CARD_WAIT;
use mrrp_core::session::Locale;
use mrrp_core::splash;
use mrrp_sys::channel::{Channel, Received};
use mrrp_sys::clock::{Alarm, Formatter, Ring};
use mrrp_sys::poller::{Interest, Poller};
use mrrp_sys::socket::Socket;
use mrrp_sys::{During, log, login_screen, process, terminal};
use mrrp_theme::{Fonts, Images, Layout, Outside, Request, Source, Theme, View, Windows, Words};
use slint::platform::{duration_until_next_timer_update, update_timers_and_animations};

use crate::cards::{self, Watch};
use crate::cover::Cover;
use crate::input::{Happening, Input};
use crate::keyboard::Keyboard;
use crate::login::{Login, Step};
use crate::screens::{Drawn, Screens};
use crate::seat::Seat;
use crate::{avatars, power, sandbox};

// What the poller knows the descriptors by.
const DAEMON: u64 = 0;
const WORKER: u64 = 1;
const SEAT: u64 = 2;
const INPUT: u64 = 3;
const UDEV: u64 = 4;
const ALARM: u64 = 5;
/// This one and those after it.
const CARDS: u64 = 6;
/// So are these, for the workers that try other methods than the password.
const BESIDE: u64 = 1 << 32;

/// How long an animation waits for its next picture if no screen sets the
/// pace.
const TICK: Duration = Duration::from_millis(8);

/// When to try again if the kernel says that the screens belong to someone
/// else, and libseat says nothing.
const PAUSE: Duration = Duration::from_secs(1);

/// How long the boot splash may stay for a login that needs no password. If
/// that takes longer, the person wants to know what goes on.
const QUIET: Duration = Duration::from_secs(5);

/// How long libseat has to explain why an input device stopped working.
const DOUBT: Duration = Duration::from_millis(50);

/// Shows the login screen until the daemon wants it gone. With
/// `with_default_theme`, the one in `mrrp.toml` is of no use.
pub fn run(started: Instant, with_default_theme: bool) -> io::Result<()> {
    let daemon: Channel<FromGreeter, ToGreeter> = process::inherited_socket()?.into();
    process::forbid_core_dumps().during("forbidding core dumps")?;
    let Some(remembered) = login_screen::greeting(&daemon)? else { return Ok(()) };

    // First all that cannot be had from inside of the sandbox.
    let (config, problems) = Config::load();
    let mut notices: Vec<String> = config::summary(&problems).into_iter().collect();
    let language = Locale::system();
    let mut missing = None;
    let (source, options) = match Source::find(&config.greeter.theme) {
        Ok(source) if !with_default_theme => (source, config.theme_options.clone()),
        Err(e) if !with_default_theme => {
            log!("{e}");
            missing = Some(e);
            (Source::built_in(), Options::new())
        }
        _ => (Source::built_in(), Options::new()),
    };
    let source = source.speaking(&language);
    let words = source.words();
    notices.splice(0..0, missing.map(|e| words.with("This is the default theme: {}.", &[&e])));
    let outside = Outside::open(&options);
    let offer = login_screen::offer(&config, remembered);
    let avatars = avatars::find(&offer.people);
    let names = Names::find(&config.input.layouts);
    let formatter = Formatter::new(Locale::name_for("LC_TIME").as_deref())?;
    let host_name = login_screen::host_name();
    let power = power::offered(&config.greeter.power);
    let seat = Seat::open().during("opening the seat")?;
    sandbox::enter(source.folder());

    // The slowest part after a boot, and it needs nothing from the rest.
    let fonts = thread::spawn(Fonts::find);
    // The theme does not need the screens yet, and they may take a while.
    let theme = load_theme(source, &options, outside, &language, &mut notices)?;

    let requests = Rc::new(RefCell::new(Vec::new()));
    let asks = requests.clone();
    let asks: Rc<dyn Fn(Request)> = Rc::new(move |request| asks.borrow_mut().push(request));

    let poller = Rc::new(Poller::new()?);
    let watch = Watch::new().during("listening to udev")?;
    let alarm = Alarm::new()?;
    poller.add(&daemon, Interest::Read, DAEMON)?;
    poller.add(&watch, Interest::Read, UDEV)?;
    poller.add(&alarm, Interest::Read, ALARM)?;
    seat.with_fd(|fd| poller.add(fd, Interest::Read, SEAT))?;

    // They know other names than the list.
    let others = !config.users.hide.is_empty() || config.users.allow_root;
    let login = Login::new(offer, others, avatars, words.clone());
    let layouts = names.list().into_iter().map(|(id, label)| Layout { id, label }).collect();
    let view = View { sessions: login.sessions(), layouts, host_name, power, ..View::default() };
    let fonts = fonts.join().map_err(|_| io::Error::other("the fonts cannot be read"))?;
    fonts.install().map_err(io::Error::other)?;
    let windows = Windows::install().map_err(io::Error::other)?;
    let now = Instant::now();
    let app = App {
        screens: Screens::new(&seat, (&poller, CARDS), (theme, windows), asks, &config),
        daemon,
        worker: None,
        beside: Vec::new(),
        last_beside: BESIDE,
        poller,
        seat,
        watch,
        alarm,
        formatter,
        input: None,
        names,
        config,
        login,
        view,
        words,
        notices,
        theme_problems: 0,
        requests,
        started,
        is_ours: false,
        paused_until: None,
        doubt_until: None,
        is_dark: false,
        is_leaving: false,
        cover: None,
        has_shown: false,
        quiet_until: None,
        hopes_until: now + CARD_WAIT,
        stale: Stale { cards: true, monitors: false },
        last_input: now,
    };
    app.run()
}

/// Loads the theme, or the one that is built in if it is broken.
fn load_theme(
    source: Source,
    options: &Options,
    outside: Outside,
    language: &Locale,
    notices: &mut Vec<String>,
) -> io::Result<Theme> {
    let words = source.words();
    let cache = || Some(sandbox::CACHE.into());
    let name = source.name().to_owned();
    let started = Instant::now();
    let problems = match Theme::load(source, options, Images::new(outside, cache())) {
        Ok(theme) => {
            log!("the theme is {name}, loaded in {} ms", started.elapsed().as_millis());
            return Ok(theme);
        }
        Err(problems) => problems,
    };
    problems.iter().for_each(|problem| log!("{}", problem.in_full()));
    let why = config::summary(&problems).unwrap_or_default();
    notices.insert(0, words.with("The theme {} cannot be used. {}", &[&name, &why]));
    let images = Images::new(Outside::default(), cache());
    Theme::load(Source::built_in().speaking(language), &Options::new(), images)
        .map_err(|problems| io::Error::other(config::summary(&problems).unwrap_or_default()))
}

struct App {
    daemon: Channel<FromGreeter, ToGreeter>,
    worker: Option<Channel<Answer, Prompt>>,
    /// Those that only have something to say, with their numbers.
    beside: Vec<(u64, Channel<Answer, Prompt>)>,
    last_beside: u64,
    poller: Rc<Poller>,
    seat: Seat,
    watch: Watch,
    alarm: Alarm,
    formatter: Formatter,
    screens: Screens,
    /// None until there is something to see.
    input: Option<Input>,
    names: Names,
    config: Config,
    login: Login,
    /// What all screens show.
    view: View,
    /// What whoever looks after this computer should know.
    words: Rc<Words>,
    notices: Vec<String>,
    /// How many of the theme's problems have been reported.
    theme_problems: usize,
    /// What the themes have asked for.
    requests: Rc<RefCell<Vec<Request>>>,
    started: Instant,
    /// Whether the screens and the input devices are ours to use, as far as
    /// libseat has said.
    is_ours: bool,
    /// The kernel has said otherwise: do not draw before that.
    paused_until: Option<Instant>,
    /// The input devices have said otherwise: believe them after that.
    doubt_until: Option<Instant>,
    /// Nobody has touched anything for a while, so the screens are off.
    is_dark: bool,
    /// The daemon waits for the last frame.
    is_leaving: bool,
    /// Watches for the first picture of the session that is starting.
    cover: Option<Cover>,
    /// The daemon knows that there is something to see.
    has_shown: bool,
    /// Until then the boot splash has the screens, as long as nobody is
    /// needed here.
    quiet_until: Option<Instant>,
    /// Until then, the right graphics card may still come.
    hopes_until: Instant,
    stale: Stale,
    last_input: Instant,
}

/// What has to be looked up again as soon as the seat is ours.
#[derive(Debug, Clone, Copy)]
struct Stale {
    cards: bool,
    monitors: bool,
}

impl App {
    fn run(mut self) -> io::Result<()> {
        // What it says first, such as why the last session ended.
        if !self.daemon_messages()? {
            return Ok(());
        }
        self.login.start();
        loop {
            while let Some(change) = self.seat.change()? {
                self.seat_changed(change)?;
            }
            let now = Instant::now();
            self.doubt(now)?;
            self.look_around(now)?;
            self.report_theme();
            self.pass_time(now)?;
            self.take_steps()?;
            self.show(now)?;
            self.watch_session(now)?;
            // Its answer may have been in what was read since.
            if let Some(change) = self.seat.change()? {
                self.seat_changed(change)?;
                continue;
            }
            for source in self.poller.wait(self.deadline(now))? {
                match source {
                    DAEMON => {
                        if !self.daemon_messages()? {
                            return Ok(());
                        }
                    }
                    WORKER => self.worker_message()?,
                    beside if beside > BESIDE => self.beside_message(beside)?,
                    // Asked at the beginning of each round.
                    SEAT => {}
                    INPUT => self.read_input()?,
                    UDEV => {
                        let news = self.watch.news();
                        self.stale.cards |= news.cards;
                        self.stale.monitors |= news.monitors;
                    }
                    ALARM => self.alarm_rang()?,
                    card => self.screens.flipped(card)?,
                }
            }
        }
    }

    // Whose turn it is

    fn seat_changed(&mut self, change: SeatEvent) -> io::Result<()> {
        match change {
            SeatEvent::Enable => {
                self.is_ours = true;
                self.paused_until = None;
                self.screens.forget();
                // The first time, the picture comes first.
                if let Some(input) = &mut self.input {
                    input.resume()?;
                }
                // Somebody is here: they have switched to this VT.
                self.wake();
                self.move_clock()?;
            }
            SeatEvent::Disable => {
                self.is_ours = false;
                let ended = self.input.as_mut().map(Input::suspend).unwrap_or_default();
                ended.into_iter().for_each(|happening| self.screens.input(happening));
                // Now it is known why.
                self.seat.was_robbed();
                self.doubt_until = None;
                // The VT does not change before that.
                self.seat.give_up()?;
                self.move_clock()?;
            }
        }
        Ok(())
    }

    /// Finds out about a loss of the seat that nobody has mentioned.
    fn doubt(&mut self, now: Instant) -> io::Result<()> {
        if !self.is_ours || !self.seat.has_dead_devices() {
            return Ok(());
        }
        if now < *self.doubt_until.get_or_insert(now + DOUBT) {
            return Ok(());
        }
        self.doubt_until = None;
        if self.seat.was_robbed() {
            log!("the VT has changed and changed back");
            self.seat_changed(SeatEvent::Disable)?;
            self.seat_changed(SeatEvent::Enable)?;
        }
        Ok(())
    }

    fn open_input(&mut self) -> io::Result<()> {
        let config = &self.config.input;
        let num_lock = match config.numlock {
            Numlock::On => true,
            Numlock::Off => false,
            Numlock::Keep => terminal::num_lock(io::stdin()).unwrap_or(false),
        };
        let language = Locale::name_for("LC_CTYPE");
        let keyboard = Keyboard::new(&self.names, language.as_deref(), num_lock, config.repeat)
            .ok_or_else(|| io::Error::other("there are no keyboard layouts"))?;
        let input = Input::new(&self.seat, keyboard, config).during("opening the input devices")?;
        self.poller.add(&input, Interest::Read, INPUT)?;
        self.input = Some(input);
        Ok(())
    }

    /// Somebody is here, so the screens are on. Returns whether they were off.
    fn wake(&mut self) -> bool {
        self.last_input = Instant::now();
        let was_dark = std::mem::take(&mut self.is_dark);
        if was_dark {
            self.screens.forget();
        }
        was_dark
    }

    fn may_draw(&self, now: Instant) -> bool {
        let is_paused = self.paused_until.is_some_and(|until| now < until);
        self.is_ours && !self.is_dark && !is_paused && !self.is_quiet(now)
    }

    /// Whether the boot splash is still there, and better than a login screen
    /// that would flash by.
    fn is_quiet(&self, now: Instant) -> bool {
        !self.has_shown && self.quiet_until.is_some_and(|until| now < until) && self.login.needs_nobody()
    }

    /// Finds the cards and monitors that have come or gone.
    fn look_around(&mut self, now: Instant) -> io::Result<()> {
        // A dark monitor may pretend to be gone. It comes back with the light.
        if !self.is_ours || self.is_dark {
            return Ok(());
        }
        let has_waited = now >= self.hopes_until;
        if self.stale.cards || (!self.screens.has_cards() && has_waited) {
            let found = cards::find(&self.seat.name())?;
            let nodes = cards::choose(&found, has_waited || self.screens.has_cards());
            let had_cards = self.screens.has_cards();
            self.screens.use_cards(&nodes);
            self.stale = Stale { cards: false, monitors: false };
            if self.screens.has_cards() {
                self.screens.rescan(false);
                if self.has_shown {
                    self.screens.prepare_cursors();
                }
            } else if had_cards {
                self.hopes_until = now + CARD_WAIT;
            } else if has_waited {
                return Err(io::Error::other("there is no graphics card that could drive a monitor"));
            }
        }
        if std::mem::take(&mut self.stale.monitors) {
            let before = self.screens.describe();
            self.screens.rescan(true);
            if self.has_shown {
                self.screens.prepare_cursors();
            }
            let after = self.screens.describe();
            if after != before {
                log!("a monitor has come or gone, now there is {after}");
            }
        }
        Ok(())
    }

    /// Which options do not fit is only known when the theme is there.
    fn report_theme(&mut self) {
        let problems = self.screens.theme_problems();
        let new = problems.get(self.theme_problems..).unwrap_or_default();
        new.iter().for_each(|problem| log!("{}", problem.in_full()));
        let errors: Vec<Problem> = new.iter().filter(|p| p.severity == Severity::Error).cloned().collect();
        self.notices.extend(config::summary(&errors));
        self.theme_problems = problems.len();
    }

    /// What happens because enough time has gone by.
    fn pass_time(&mut self, now: Instant) -> io::Result<()> {
        if !self.may_draw(now) {
            return Ok(());
        }
        if let Some(input) = &mut self.input
            && let Some(happening) = input.repeated(now)
        {
            self.last_input = now;
            self.screens.input(happening);
        }
        if self.dark_at().is_some_and(|time| now >= time) {
            self.is_dark = true;
            self.screens.darken();
            return self.move_clock();
        }
        // Not while it is dark: the text cursor blinks with this.
        update_timers_and_animations();
        Ok(())
    }

    /// When the screens are switched off. Not while a session starts.
    fn dark_at(&self) -> Option<Instant> {
        let after = Duration::from_secs(self.config.display.blank_after.into());
        (!after.is_zero() && !self.is_leaving && self.has_shown).then(|| self.last_input + after)
    }

    fn alarm_rang(&mut self) -> io::Result<()> {
        match self.alarm.read()? {
            Some(Ring::Resumed) => {
                log!("the computer has slept");
                // Anything may have been plugged in meanwhile, and not every
                // driver has the old picture.
                self.screens.forget();
                self.stale.monitors = true;
                self.wake();
                self.move_clock()
            }
            Some(Ring::Due | Ring::ClockSet) => self.move_clock(),
            None => Ok(()),
        }
    }

    /// Shows the time, and sets the alarm for when it changes. The clock
    /// stands still while nobody can see it.
    fn move_clock(&mut self) -> io::Result<()> {
        if !self.is_ours || self.is_dark {
            return self.alarm.set(None);
        }
        let now = SystemTime::now();
        let config::Clock { time, date } = &self.config.clock;
        self.view.time = self.formatter.format(time, now);
        self.view.date = self.formatter.format(date, now);
        self.alarm.set(Some(self.formatter.next_change(&[time, date], now)))
    }

    /// When there is something to do even if nothing happens.
    fn deadline(&self, now: Instant) -> Option<Instant> {
        let mut deadlines = [None; 9];
        deadlines[6] = self.doubt_until;
        deadlines[7] = self.cover.as_ref().and_then(Cover::deadline);
        deadlines[8] = self.quiet_until.filter(|_| self.is_quiet(now));
        if self.is_ours && !self.is_dark {
            deadlines[0] = self.paused_until;
            deadlines[1] = (!self.screens.has_cards()).then_some(self.hopes_until);
        }
        if self.may_draw(now) {
            deadlines[2] = self.input.as_ref().and_then(|input| input.keyboard.next_repeat());
            deadlines[3] = self.dark_at();
            deadlines[4] = self.screens.deadline();
            deadlines[5] = duration_until_next_timer_update().map(|duration| now + duration);
            if self.screens.are_moving() {
                deadlines[0] = Some(now + TICK);
            }
        }
        if !self.requests.borrow().is_empty() {
            return Some(now);
        }
        deadlines.into_iter().flatten().min()
    }

    // What is on the screens

    fn show(&mut self, now: Instant) -> io::Result<()> {
        self.login.show(&mut self.view);
        self.view.notice = self.notices.join("  ·  ");
        if let Some(input) = &self.input {
            self.view.layout = input.keyboard.layout();
            self.view.caps_lock = input.keyboard.caps_lock();
        }
        self.screens.update(&self.view);
        if self.may_draw(now) {
            self.paused_until = match self.screens.draw(now) {
                Drawn::All => None,
                Drawn::Paused => Some(now + PAUSE),
            };
            self.screens.place_cursor();
        }
        if !self.has_shown && self.is_ours && self.screens.has_cards() && self.screens.are_ready() {
            self.has_shown = true;
            self.get_ready()?;
        }
        if self.is_leaving && self.has_said_goodbye(now) {
            self.is_leaving = false;
            // What the screens show up to now is not the session's.
            if let Some(cover) = &mut self.cover {
                cover.hurry(now);
            }
            self.watch_session(now)?;
            self.daemon.send(&FromGreeter::FarewellShown)?;
        }
        // The keys that stop an autologin, or go to another VT.
        if self.input.is_none() && self.is_ours && self.is_quiet(now) && self.login.destination().is_none() {
            self.open_input()?;
        }
        Ok(())
    }

    /// Whether the session can have the screens.
    fn has_said_goodbye(&self, now: Instant) -> bool {
        if self.has_shown {
            // If they are someone else's, nobody will see it anyway.
            !self.may_draw(now) || self.screens.are_still()
        } else {
            // The splash does that, but without the cards nobody would see
            // what comes after it.
            self.is_quiet(now) && self.screens.has_cards()
        }
    }

    /// Tells the daemon when the session has drawn something.
    fn watch_session(&mut self, now: Instant) -> io::Result<()> {
        let Some(vt) = self.login.destination() else {
            self.cover = None;
            return Ok(());
        };
        if self.cover.is_none() {
            self.cover = Some(Cover::new(vt, now)?);
        }
        if let Some(cover) = &mut self.cover
            && cover.look(&self.screens, now)?
        {
            self.daemon.send(&FromGreeter::Covered)?;
        }
        Ok(())
    }

    /// The first frame can be seen. Now for what is needed to use it.
    fn get_ready(&mut self) -> io::Result<()> {
        let first_frame = self.started.elapsed().as_millis();
        if self.input.is_none() {
            self.open_input()?;
        }
        self.screens.prepare_cursors();
        self.last_input = Instant::now();
        let ready = self.started.elapsed().as_millis();
        log!("first frame after {first_frame} ms, ready after {ready} ms, on {}", self.screens.describe());
        self.daemon.send(&FromGreeter::FirstFrame)
    }

    // What the person does

    fn read_input(&mut self) -> io::Result<()> {
        let Some(input) = &mut self.input else { return Ok(()) };
        for happening in input.happenings(Instant::now())? {
            if let Happening::SwitchVt(vt) = happening {
                if let Err(e) = self.seat.switch_vt(vt) {
                    log!("switching to VT {vt}: {e}");
                }
                continue;
            }
            // Before the theme hears of it, if that does anything at all.
            if happening == Happening::DefaultTheme {
                self.daemon.send(&FromGreeter::DefaultTheme)?;
            }
            // A key that is released is no sign of life: it may be the one
            // that was pressed before the screens went dark.
            let is_end = matches!(happening, Happening::Release(_) | Happening::Lift);
            if !is_end && self.wake() {
                // Nobody has seen yet what the key would do.
                self.input.iter_mut().for_each(|input| input.keyboard.stop_repeating());
                self.move_clock()?;
            } else {
                self.screens.input(happening);
            }
        }
        Ok(())
    }

    /// Does what the themes have asked for, and what follows from it.
    fn take_steps(&mut self) -> io::Result<()> {
        if let Some(choices) = self.screens.choices() {
            self.login.select(choices);
        }
        for request in self.requests.take() {
            match (request, &mut self.input) {
                (Request::NextLayout, Some(input)) => input.next_layout(),
                (Request::Power(action), _) if self.view.power.contains(&action) => {
                    self.daemon.send(&FromGreeter::Power(action))?;
                }
                (request, _) => self.login.request(request),
            }
        }
        for step in self.login.steps() {
            match step {
                Step::Begin { attempt, user, session, clean } => {
                    self.daemon.send(&FromGreeter::Begin { attempt, user, session, clean })?;
                }
                Step::Cancel => self.daemon.send(&FromGreeter::Cancel)?,
                Step::HangUp => self.hang_up()?,
                Step::Answer(answer) => {
                    if let Some(worker) = &self.worker {
                        // If it has just gone, the daemon is about to say so.
                        let _ = worker.send(&Answer(answer.into()));
                    }
                }
                Step::SayGoodbye => self.is_leaving = true,
            }
        }
        Ok(())
    }

    // What the others say

    /// Hears all that the daemon has said. False when the greeter's work is done.
    fn daemon_messages(&mut self) -> io::Result<bool> {
        loop {
            match self.daemon.try_receive()? {
                Received::Message(ToGreeter::Exit, _) | Received::Closed => return Ok(false),
                Received::Message(ToGreeter::Ping, _) => self.daemon.send(&FromGreeter::Alive)?,
                Received::Message(ToGreeter::Conversation { attempt }, descriptor) => {
                    self.meet_worker(attempt, descriptor)?;
                }
                Received::Message(ToGreeter::Splash { output, width, height }, Some(descriptor)) => {
                    self.take_splash(output, (width, height), descriptor);
                }
                Received::Message(ToGreeter::Beside { attempt }, descriptor) => {
                    if let Some(descriptor) = descriptor.filter(|_| self.login.expects_beside(attempt)) {
                        self.last_beside += 1;
                        let worker = Channel::from(Socket::from(descriptor));
                        self.poller.add(&worker, Interest::Read, self.last_beside)?;
                        self.beside.push((self.last_beside, worker));
                    }
                }
                Received::Message(message, _) => {
                    match &message {
                        ToGreeter::Autologin { splash: true, .. } => self.quiet_until = Some(Instant::now() + QUIET),
                        ToGreeter::Failed { reason, log } => log!("{reason} ({} lines of its log)", log.len()),
                        ToGreeter::Notice(notice) => self.notices.insert(0, self.words.message(notice)),
                        _ => {}
                    }
                    self.login.daemon(message);
                }
                Received::Nothing => return Ok(true),
            }
        }
    }

    /// The boot splash's last picture on a monitor: the theme's first frame
    /// can be the same (docs/design/handoff.md, "From the boot splash").
    fn take_splash(&mut self, output: String, (width, height): (u32, u32), descriptor: OwnedFd) {
        let pixels = u64::from(width) * u64::from(height);
        if pixels == 0 || pixels > splash::MOST_PIXELS {
            return;
        }
        let mut bytes = vec![0; (pixels * 4) as usize];
        let read = File::from(descriptor).read_exact(&mut bytes);
        match read.ok().and_then(|()| mrrp_theme::picture_from_xrgb(&bytes, width, height)) {
            Some(picture) => {
                log!("{output}: the boot splash's last picture, {width}x{height}");
                self.screens.splash(output, picture);
            }
            None => log!("{output}: the boot splash's last picture cannot be read"),
        }
    }

    fn meet_worker(&mut self, attempt: u32, descriptor: Option<OwnedFd>) -> io::Result<()> {
        let Some(descriptor) = descriptor.filter(|_| self.login.expects(attempt)) else { return Ok(()) };
        self.hang_up()?;
        let worker = Channel::from(Socket::from(descriptor));
        self.poller.add(&worker, Interest::Read, WORKER)?;
        self.worker = Some(worker);
        Ok(())
    }

    fn worker_message(&mut self) -> io::Result<()> {
        // It may have hung up since the poller saw something.
        let Some(worker) = &self.worker else { return Ok(()) };
        match worker.try_receive() {
            Ok(Received::Message(prompt, _)) => self.login.prompt(prompt),
            Ok(Received::Nothing) => {}
            // What happens next is the daemon's to say.
            Ok(Received::Closed) | Err(_) => self.forget_worker()?,
        }
        Ok(())
    }

    fn beside_message(&mut self, number: u64) -> io::Result<()> {
        let Some(index) = self.beside.iter().position(|(other, _)| *other == number) else { return Ok(()) };
        match self.beside[index].1.try_receive() {
            Ok(Received::Message(prompt, _)) => self.login.beside(prompt),
            Ok(Received::Nothing) => {}
            Ok(Received::Closed) | Err(_) => {
                let (_, worker) = self.beside.swap_remove(index);
                self.poller.remove(worker.as_fd())?;
                self.login.beside_is_gone();
            }
        }
        Ok(())
    }

    fn forget_worker(&mut self) -> io::Result<()> {
        match self.worker.take() {
            Some(worker) => self.poller.remove(worker.as_fd()),
            None => Ok(()),
        }
    }

    /// Forgets all that belongs to an attempt.
    fn hang_up(&mut self) -> io::Result<()> {
        for (_, worker) in self.beside.drain(..) {
            self.poller.remove(worker.as_fd())?;
        }
        self.forget_worker()
    }
}
