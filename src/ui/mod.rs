//! The window. Everything here runs on the main thread; work that waits for the disk or for other
//! programs goes to another thread and comes back through a future.

mod ask;
mod compiling;
mod documents;
mod editor;
mod fields;
mod find;
mod forms;
mod names;
mod pages;
mod pdf;
mod popup;
mod problems;
mod tree;
mod window;
mod workspace;

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use adw::prelude::*;
use futures_channel::{mpsc, oneshot};
use futures_util::StreamExt;
use futures_util::lock::Mutex;
use gtk::{gdk, gio, glib};
use names::name_for_screen_readers;

use crate::compile::CompileResult;
use crate::error::{AppError, Result};
use crate::index::ProjectIndex;
use crate::settings::{Settings, ThemeChoice};
use crate::single::{self, Start};
use crate::state::{AppState, ProjectInfo, ProjectSetup};
use crate::watcher::Change;
use crate::{APP_ID, APP_NAME};

const INFO_DURATION: Duration = Duration::from_secs(6);

#[derive(Default)]
struct Compiling {
    /// When the running compile started, or `None` when none is running.
    since: Option<std::time::Instant>,
    last: Option<Rc<CompileResult>>,
}

struct App {
    core: Arc<AppState>,
    settings: RefCell<Settings>,
    project: RefCell<Option<Rc<ProjectInfo>>>,
    setup: RefCell<Option<ProjectSetup>>,
    compiling: RefCell<Compiling>,
    index: RefCell<Rc<ProjectIndex>>,
    window: window::Window,
    documents: documents::Documents,
    tree: tree::FileTree,
    pdf: pdf::PdfPanel,
    problems: problems::ProblemsPanel,
    flags: Flags,
    /// Held while a question is shown, so that they come one after the other.
    asking: Mutex<()>,
    /// Held while the list of tabs is being saved.
    saving_session: Mutex<()>,
    changes: mpsc::UnboundedSender<(u64, Change)>,
    styles: Styles,
}

/// What is going on at the moment.
#[derive(Default)]
struct Flags {
    /// A project is being opened or closed.
    switching: Cell<bool>,
    /// Tabs change without the user changing them.
    restoring: Cell<bool>,
    listing: Cell<bool>,
    list_again: Cell<bool>,
    indexing: Cell<bool>,
    compile_running: Cell<bool>,
    compile_queued: Cell<bool>,
    /// Saves made on behalf of a compile must not start another one.
    saving_for_compile: Cell<bool>,
    /// The window's controls are being brought up to date, which isn't the user changing them.
    updating: Cell<bool>,
    /// Counts the jumps that were asked for. Only the answer to the latest one counts.
    jump: Cell<u64>,
    leaving: Cell<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tone {
    Error,
    Info,
}

pub fn run() -> glib::ExitCode {
    glib::set_application_name(APP_NAME);
    // GTK looks for icons in here as soon as the app starts, so this has to come first.
    if let Err(error) = gio::resources_register_include!("texdesk.gresource") {
        eprintln!("The icons can't be used: {error}");
    }
    let app = adw::Application::builder().application_id(APP_ID).build();
    if crate::snap::inside() {
        app.set_flags(gio::ApplicationFlags::NON_UNIQUE);
        match single::start(&glib::user_runtime_dir(), &startup_token()) {
            Ok(Start::First(first)) => show_when_asked(&app, first),
            Ok(Start::Running) => return glib::ExitCode::SUCCESS,
            // Running twice is better than not at all.
            Err(error) => eprintln!("Can't tell whether the app is running already: {error}"),
        }
    }
    app.connect_activate(|application| {
        // Starting the app again shows the window that is there already.
        if let Some(window) = application.active_window() {
            window.present();
        } else {
            App::start(application);
        }
    });
    app.run()
}

/// What the desktop gives a program that the user starts. Only with it may a window come to the front.
fn startup_token() -> String {
    ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"]
        .into_iter()
        .find_map(|name| std::env::var(name).ok())
        .unwrap_or_default()
}

/// Shows the window when the app is started again.
fn show_when_asked(app: &adw::Application, first: single::First) {
    let (sender, mut asked) = mpsc::unbounded::<String>();
    first.listen(move |token| {
        // Fails only when the app is closing.
        let _ = sender.unbounded_send(token);
    });
    let app = app.downgrade();
    glib::spawn_future_local(async move {
        while let Some(token) = asked.next().await {
            let Some(window) = app.upgrade().and_then(|app| app.active_window()) else {
                continue;
            };
            if !token.is_empty() {
                window.set_startup_id(&token);
            }
            window.present();
        }
    });
}

impl App {
    fn start(application: &adw::Application) {
        gtk::Window::set_default_icon_name(APP_ID);
        let home = crate::snap::real_home()
            .or_else(|| Some(glib::home_dir()))
            .filter(|home| home.is_absolute());
        let documents = glib::user_special_dir(glib::UserDirectory::Documents);
        let usual = documents
            .filter(|dir| dir.is_dir())
            // In a snap this is a link from a folder that changes with every update.
            .and_then(|dir| dir.canonicalize().ok())
            .or(home.clone());
        let core = Arc::new(AppState::new(&glib::user_config_dir(), home, usual));
        let loaded = core.load_settings();
        set_theme(loaded.settings.theme);
        let styles = Styles::new();

        let (changes, mut incoming) = mpsc::unbounded();
        let app = Rc::new(Self {
            core,
            settings: RefCell::new(loaded.settings),
            project: RefCell::default(),
            setup: RefCell::default(),
            compiling: RefCell::default(),
            index: RefCell::default(),
            window: window::Window::new(application),
            documents: documents::Documents::new(),
            tree: tree::FileTree::new(),
            pdf: pdf::PdfPanel::new(),
            problems: problems::ProblemsPanel::new(),
            flags: Flags::default(),
            asking: Mutex::default(),
            saving_session: Mutex::default(),
            changes,
            styles,
        });
        app.connect_window();
        app.connect_documents();
        app.connect_tree();
        app.connect_pdf();
        app.connect_problems();
        app.show_settings();
        app.show_project();
        app.window.root.present();
        if let Some(warning) = loaded.warning {
            app.notify(Tone::Error, &warning);
        }
        app.spawn(async move |app| {
            while let Some((project, change)) = incoming.next().await {
                app.project_changed(project, &change);
            }
        });
    }

    /// Starts something that takes a while, without waiting for it.
    fn spawn<F: Future<Output = ()> + 'static>(
        self: &Rc<Self>,
        work: impl FnOnce(Rc<Self>) -> F + 'static,
    ) {
        glib::spawn_future_local(work(self.clone()));
    }

    /// Does something on another thread, so that the window keeps responding.
    async fn background<T: Send + 'static>(
        &self,
        work: impl FnOnce(&AppState) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let core = self.core.clone();
        gio::spawn_blocking(move || work(&core))
            .await
            .unwrap_or(Err(AppError::Internal))
    }

    /// Like `background`, for work that can take minutes. It gets a thread of its own, so that it
    /// can't keep other work waiting.
    async fn long_background<T: Send + 'static>(
        &self,
        work: impl FnOnce(&AppState) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let core = self.core.clone();
        let (sender, receiver) = oneshot::channel();
        std::thread::spawn(move || sender.send(work(&core)));
        receiver.await.unwrap_or(Err(AppError::Internal))
    }

    fn project(&self) -> Option<Rc<ProjectInfo>> {
        self.project.borrow().clone()
    }

    fn project_id(&self) -> Option<u64> {
        self.project.borrow().as_ref().map(|project| project.id)
    }

    fn main_file(&self) -> Option<String> {
        let setup = self.setup.borrow();
        Some(setup.as_ref()?.main_file()?.to_owned())
    }

    /// Shows a message in the corner. Errors stay until dismissed; the rest go by themselves.
    fn notify(&self, tone: Tone, text: &str) {
        let notices = &self.window.notices;
        let mut child = notices.first_child();
        while let Some(notice) = child {
            if notice.widget_name() == text {
                return;
            }
            child = notice.next_sibling();
        }
        let label = gtk::Label::builder()
            .label(text)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .max_width_chars(48)
            .xalign(0.0)
            .hexpand(true)
            .selectable(tone == Tone::Error)
            .can_focus(false)
            .build();
        let close = icon_button("window-close-symbolic", "Dismiss");
        close.set_valign(gtk::Align::Start);
        let notice = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        notice.set_widget_name(text);
        notice.set_css_classes(match tone {
            Tone::Error => &["notice", "error-notice"],
            Tone::Info => &["notice"],
        });
        notice.append(&label);
        notice.append(&close);
        notices.append(&notice);
        close.connect_clicked({
            let notice = notice.downgrade();
            move |_| dismiss(&notice)
        });
        if tone == Tone::Info {
            let notice = notice.downgrade();
            glib::timeout_add_local_once(INFO_DURATION, move || dismiss(&notice));
        }
    }

    /// Reports a failure, unless it only says that the project was closed meanwhile.
    fn report(&self, error: &AppError) {
        if !matches!(error, AppError::StaleProject | AppError::NoProject) {
            self.notify(Tone::Error, &error.to_string());
        }
    }

    /// Changes settings, applies them and saves them.
    fn change_settings(self: &Rc<Self>, change: impl FnOnce(&mut Settings)) {
        let before = self.settings.borrow().clone();
        change(&mut self.settings.borrow_mut());
        let settings = self.settings.borrow().clone();
        if settings == before {
            return;
        }
        self.show_settings();
        if settings.autosave && !before.autosave {
            self.autosave_all();
        }
        self.spawn(async move |app| {
            if let Err(error) = app
                .background(move |core| core.save_settings(&settings))
                .await
            {
                app.report(&error);
            }
        });
    }

    /// Makes the window match the settings.
    fn show_settings(self: &Rc<Self>) {
        let settings = self.settings.borrow().clone();
        set_theme(settings.theme);
        load_css(
            &self.styles.code,
            &format!(".code {{ font-size: {}px; }}", settings.font_size),
        );
        for doc in self.documents.texts() {
            editor::set_wrap(&doc.view, settings.line_wrap);
        }
        self.show_panels(&settings);
        self.show_tree();
    }
}

fn dismiss(notice: &glib::WeakRef<gtk::Box>) {
    if let Some(notice) = notice.upgrade()
        && let Some(notices) = notice.parent().and_downcast::<gtk::Box>()
    {
        notices.remove(&notice);
    }
}

fn set_theme(theme: ThemeChoice) {
    adw::StyleManager::default().set_color_scheme(match theme {
        ThemeChoice::System => adw::ColorScheme::Default,
        ThemeChoice::Light => adw::ColorScheme::ForceLight,
        ThemeChoice::Dark => adw::ColorScheme::ForceDark,
    });
}

/// The app's own styles.
struct Styles {
    /// Follows the settings.
    code: gtk::CssProvider,
}

impl Styles {
    fn new() -> Self {
        let fixed = gtk::CssProvider::new();
        load_css(&fixed, include_str!("style.css"));
        let code = gtk::CssProvider::new();
        if let Some(display) = gdk::Display::default() {
            for provider in [&fixed, &code] {
                let priority = gtk::STYLE_PROVIDER_PRIORITY_APPLICATION;
                gtk::style_context_add_provider_for_display(&display, provider, priority);
            }
        }
        Self { code }
    }
}

fn load_css(provider: &gtk::CssProvider, css: &str) {
    provider.load_from_data(css);
}

/// Makes this one of the panels of a project, with round corners that also cut off what is inside.
fn make_panel(panel: &gtk::Box) {
    panel.add_css_class("panel");
    panel.set_overflow(gtk::Overflow::Hidden);
}

/// A flat button with only an icon.
fn icon_button(icon: &str, name: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(name)
        .build();
    button.add_css_class("flat");
    name_for_screen_readers(&button, name);
    button
}

fn plural(count: usize, thing: &str) -> String {
    format!("{count} {thing}{}", if count == 1 { "" } else { "s" })
}
