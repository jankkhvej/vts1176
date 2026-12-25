//! The setup menu (`vts-setup`) in the main loop: its own terminal screen over the
//! session's, its files, and which settings count.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use core::fmt::Write;

use vts_core::render::Rotation;
use vts_core::screen::Screen;
use vts_core::settings::{Layouts, Settings, parse};
use vts_core::strings::{Locale, Strings};
use vts_crypto::SigningKey;
use vts_crypto::random::Random;
use vts_files::{Job, Outcome};
use vts_setup::{Draft, Menu};
use vts_term::Alacritty;

use crate::text::Line;

/// Words of `cmdline.txt` that go before the settings file, also after a change in the menu.
#[derive(Default)]
pub(crate) struct Words {
    pub rotation: Option<Rotation>,
    pub locale: Option<Locale>,
    pub layouts: Option<Layouts>,
    /// `vts.ssh=`
    pub host: Option<&'static str>,
    /// `vts.testkey=`
    pub test_key: Option<&'static str>,
}

impl Words {
    pub(crate) fn settings<'a>(&self, file: &'a [u8]) -> Settings<'a> {
        let mut settings = parse(file).0;
        settings.rotation = self.rotation.unwrap_or(settings.rotation);
        settings.locale = self.locale.unwrap_or(settings.locale);
        settings.layouts = self.layouts.unwrap_or(settings.layouts);
        settings
    }
}

struct Open {
    menu: Menu,
    screen: Alacritty,
    /// The card has a job of this menu. The outcome of an earlier one's does not count.
    waiting: bool,
    /// The user has pressed a key in it.
    touched: bool,
}

pub(crate) struct Setup {
    pub words: Words,
    /// While the menu is closed.
    draft: Draft,
    open: Option<Open>,
    line: Option<Line>,
}

impl Setup {
    /// `file` is the settings file as it was read at the start.
    pub(crate) fn new(file: &str, words: Words) -> Box<Self> {
        Box::new(Setup {
            words,
            draft: Draft::new(file),
            open: None,
            line: None,
        })
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// `why` is for the user, if the menu opens by itself. `title` is the host's.
    pub(crate) fn open(
        &mut self,
        (cols, rows): (u16, u16),
        cell_px: (u16, u16),
        why: &str,
        title: &str,
    ) {
        let draft = core::mem::take(&mut self.draft);
        let mut menu = Menu::open(draft, (cols, rows), why);
        menu.set_host_title(title);
        self.open = Some(Open {
            menu,
            screen: Alacritty::new(cols, rows, cell_px),
            waiting: false,
            touched: false,
        });
        // Now, or the user would see an empty screen first.
        self.draw();
        self.say(match why {
            "" => "open",
            _ => "open by itself",
        });
    }

    /// The terminal has another size.
    pub(crate) fn resize(&mut self, (cols, rows): (u16, u16), cell_px: (u16, u16)) {
        if let Some(open) = &mut self.open {
            open.menu.resize((cols, rows));
            open.screen.resize(cols, rows);
            open.screen.set_cell_px(cell_px);
        }
    }

    /// The menu's screen, if that is what the user sees.
    pub(crate) fn screen(&mut self) -> Option<&mut dyn Screen> {
        match &mut self.open {
            Some(open) => Some(&mut open.screen),
            None => None,
        }
    }

    /// The bytes of one key.
    pub(crate) fn typed(&mut self, bytes: &[u8]) {
        if let Some(open) = &mut self.open {
            open.menu.typed(bytes);
            open.touched = true;
        }
    }

    /// The reason for opening is gone: close the menu, unless the user is at work in it.
    pub(crate) fn close_untouched(&mut self) {
        if let Some(open) = self.open.as_mut().filter(|o| !o.touched) {
            open.menu.typed(b"\x1b");
        }
    }

    /// Texts in the language that is in use.
    pub(crate) fn strings(&self) -> &'static Strings {
        let draft = &self.draft;
        self.words
            .settings(draft.in_use().as_bytes())
            .locale
            .strings()
    }

    /// Bring the screen up to date.
    pub(crate) fn draw(&mut self) {
        if let Some(open) = &mut self.open
            && let Some(text) = open.menu.take_text()
        {
            open.screen.feed(text.as_bytes());
        }
    }

    pub(crate) fn take_job(&mut self) -> Option<Job> {
        let open = self.open.as_mut()?;
        let job = open.menu.take_job()?;
        open.waiting = true;
        Some(job)
    }

    pub(crate) fn job_done(&mut self, outcome: Outcome) {
        if let Some(open) = &mut self.open
            && core::mem::take(&mut open.waiting)
        {
            if let Err(e) = outcome {
                let mut line = Line::new();
                let _ = write!(line, "setup: file: {e:?}\r\n");
                self.line = Some(line);
            }
            open.menu.job_done(outcome);
            if open.menu.wants_restart() {
                self.say("display mode saved, restart");
            }
        }
    }

    /// There is a new display mode: restart, once nothing else is being saved.
    pub(crate) fn wants_restart(&self) -> bool {
        self.open.as_ref().is_some_and(|o| o.menu.wants_restart())
    }

    /// The text of the settings, if others are in use from now on. Said once.
    pub(crate) fn take_settings(&mut self) -> Option<String> {
        let settings = self.open.as_mut()?.menu.take_settings().map(String::from);
        if settings.is_some() {
            self.say("other settings in use");
        }
        settings
    }

    /// Go on with a new SSH key, if one is being made. Once per frame.
    pub(crate) fn work(&mut self, random: &mut Random) {
        if let Some(open) = &mut self.open {
            open.menu.work(random);
        }
    }

    /// The SSH key that the user has made, once.
    pub(crate) fn take_key(&mut self) -> Option<Arc<SigningKey>> {
        let key = self.open.as_mut()?.menu.take_key()?;
        self.say("ssh key saved");
        Some(key)
    }

    /// Whether there is a session that text can be typed into. Once per frame.
    pub(crate) fn set_session(&mut self, session: bool) {
        if let Some(open) = &mut self.open {
            open.menu.set_session(session);
        }
    }

    /// Text to be typed into the session, once. Ask before [`take_closed`](Self::take_closed).
    pub(crate) fn take_typing(&mut self) -> Option<String> {
        let text = self.open.as_mut()?.menu.take_typing()?;
        self.say("the public key is typed");
        Some(text)
    }

    /// True once if the host's key is to be forgotten.
    pub(crate) fn take_forgotten(&mut self) -> bool {
        let forgotten = self.open.as_mut().is_some_and(|o| o.menu.take_forgotten());
        if forgotten {
            self.say("the host's key is forgotten");
        }
        forgotten
    }

    /// True once when the user has closed the menu.
    pub(crate) fn take_closed(&mut self) -> bool {
        match self.open.take_if(|o| o.menu.is_closed()) {
            Some(open) => {
                self.draft = open.menu.into_draft();
                self.say("closed");
                true
            }
            None => false,
        }
    }

    fn say(&mut self, what: &str) {
        let line = self.line.get_or_insert_with(Line::new);
        let _ = write!(line, "setup: {what}\r\n");
    }

    /// For the serial log.
    pub(crate) fn event_line(&mut self) -> Option<Line> {
        self.line.take()
    }
}
