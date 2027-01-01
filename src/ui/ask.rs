//! Questions that need an answer before the app goes on.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use futures_channel::oneshot;
use gtk::{gdk, glib};

use super::App;
use crate::compile::InstallCommand;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Plain,
    /// The usual answer, which Enter gives.
    Suggested,
    Danger,
}

pub struct Question<A> {
    pub title: String,
    pub body: String,
    /// Names, listed under the text.
    pub items: Vec<String>,
    /// Commands to run in a terminal, each with a button to copy it.
    pub commands: Vec<InstallCommand>,
    pub answers: Vec<(A, String, Look)>,
    /// Shows the answers below each other, for choosing from a list.
    pub list: bool,
}

impl<A> Question<A> {
    pub fn new(title: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            body: body.into(),
            items: Vec::new(),
            commands: Vec::new(),
            answers: Vec::new(),
            list: false,
        }
    }

    pub fn answer(mut self, answer: A, label: impl Into<String>, look: Look) -> Self {
        self.answers.push((answer, label.into(), look));
        self
    }
}

impl App {
    /// Asks a question. Gives `None` when the user dismisses it.
    pub async fn ask<A: Clone + 'static>(&self, question: Question<A>) -> Option<A> {
        let _turn = self.asking.lock().await;
        let (sender, receiver) = oneshot::channel();
        let sender = Rc::new(RefCell::new(Some(sender)));
        let window = modal(&self.window.root, &question.title);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.add_css_class("dialog-content");
        content.append(&heading(&question.title));
        content.append(&text(&question.body));
        if !question.items.is_empty() {
            let items: Vec<_> = question.items.iter().map(|i| format!("•  {i}")).collect();
            let list = text(&items.join("\n"));
            let scroller = gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_height(true)
                .max_content_height(200)
                .child(&list)
                .build();
            content.append(&scroller);
        }
        for command in &question.commands {
            content.append(&command_row(command));
        }

        let buttons = if question.list {
            gtk::Box::new(gtk::Orientation::Vertical, 6)
        } else {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            row.set_halign(gtk::Align::End);
            row
        };
        buttons.set_margin_top(6);
        // Windows have a smallest height, which may be more than a short question needs.
        buttons.set_vexpand(true);
        buttons.set_valign(gtk::Align::End);
        for (answer, label, look) in &question.answers {
            let button = gtk::Button::with_label(label);
            match look {
                Look::Plain => {}
                Look::Suggested => button.add_css_class("suggested-action"),
                Look::Danger => button.add_css_class("destructive-action"),
            }
            button.connect_clicked({
                let (sender, window, answer) = (sender.clone(), window.clone(), answer.clone());
                move |_| {
                    if let Some(sender) = sender.take() {
                        let _ = sender.send(answer.clone());
                    }
                    window.close();
                }
            });
            buttons.append(&button);
            if *look == Look::Suggested {
                window.set_default_widget(Some(&button));
                gtk::prelude::GtkWindowExt::set_focus(&window, Some(&button));
            }
        }
        content.append(&buttons);
        window.set_content(Some(&gtk::WindowHandle::builder().child(&content).build()));
        window.connect_close_request(move |_| {
            // Dropping the sender counts as dismissing the question.
            sender.take();
            glib::Propagation::Proceed
        });
        window.present();
        receiver.await.ok()
    }
}

/// An empty window in front of the main one, which Escape closes.
pub fn modal(parent: &adw::ApplicationWindow, title: &str) -> adw::Window {
    let window = adw::Window::builder()
        .title(title)
        .transient_for(parent)
        .modal(true)
        .resizable(false)
        .default_width(460)
        .build();
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed({
        let window = window.downgrade();
        move |_, key, _, _| {
            if key != gdk::Key::Escape {
                return glib::Propagation::Proceed;
            }
            if let Some(window) = window.upgrade() {
                window.close();
            }
            glib::Propagation::Stop
        }
    });
    window.add_controller(keys);
    window
}

pub fn heading(label: &str) -> gtk::Label {
    let label = text(label);
    label.add_css_class("title-3");
    label
}

pub fn text(label: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(label)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .max_width_chars(56)
        .xalign(0.0)
        .build()
}

fn command_row(command: &InstallCommand) -> gtk::Box {
    let code = text(&command.command);
    code.set_selectable(true);
    code.set_can_focus(false);
    code.set_hexpand(true);
    code.add_css_class("command");
    let copy = gtk::Button::with_label("Copy");
    copy.set_valign(gtk::Align::Center);
    copy.connect_clicked({
        let text = command.command.clone();
        move |button| {
            button.clipboard().set_text(&text);
            button.set_label("Copied");
        }
    });
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.append(&code);
    row.append(&copy);
    let column = gtk::Box::new(gtk::Orientation::Vertical, 4);
    column.append(&text(command.system));
    column.append(&row);
    column
}
