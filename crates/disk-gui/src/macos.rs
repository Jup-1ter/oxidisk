//! Native macOS application menu (MAC-007).
//!
//! egui has no native menu, so `muda` builds an `AppKit` menu once and installs
//! it on `NSApp`. Menu events are polled from the UI thread and mapped to the
//! same actions as the toolbar; the standard app menu (About, Services, Hide,
//! Quit) is provided by `muda` and needs no handling here.

#![expect(
    clippy::redundant_pub_crate,
    reason = "conflicts with `unreachable_pub`: the module is crate-internal"
)]

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};

use disk_app::text;
use eframe::egui;
use muda::accelerator::{Accelerator, Code, Modifiers};
use muda::{AboutMetadata, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};

/// An action requested from the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    /// Opens the directory chooser (Cmd+O).
    OpenDirectory,
    /// Focuses the search field (Cmd+F).
    Search,
    /// Reveals the primary selection in Finder (Cmd+Shift+R).
    Reveal,
}

/// The installed application menu and the ids of its custom items.
pub(crate) struct MacMenu {
    /// Owns the native menu for the lifetime of the window.
    _menu: Menu,
    /// Events delivered by the handler installed in [`MacMenu::new`].
    events: Receiver<MenuEvent>,
    open: MenuId,
    search: MenuId,
    reveal: MenuId,
}

impl MacMenu {
    /// Builds and installs the menu on `NSApp`.
    ///
    /// Returns `None` if an item cannot be added; the app then runs with the
    /// toolbar only instead of failing to start.
    #[must_use]
    pub(crate) fn new(ctx: &egui::Context) -> Option<Self> {
        let menu = Menu::new();
        let app = Submenu::new(text::APP_NAME, true);
        let about = PredefinedMenuItem::about(
            None,
            Some(AboutMetadata {
                name: Some(text::APP_NAME.to_owned()),
                version: Some(env!("CARGO_PKG_VERSION").to_owned()),
                ..AboutMetadata::default()
            }),
        );
        let sep1 = PredefinedMenuItem::separator();
        let services = PredefinedMenuItem::services(None);
        let sep2 = PredefinedMenuItem::separator();
        let hide = PredefinedMenuItem::hide(None);
        let hide_others = PredefinedMenuItem::hide_others(None);
        let show_all = PredefinedMenuItem::show_all(None);
        let sep3 = PredefinedMenuItem::separator();
        let quit = PredefinedMenuItem::quit(None);

        let file = Submenu::new(text::en(text::Msg::MenuFile), true);
        let open = MenuId::new("open");
        let open_item = MenuItem::with_id(
            open.clone(),
            text::en(text::Msg::OpenDirectory),
            true,
            Some(Accelerator::new(Modifiers::META, Code::KeyO)),
        );
        let reveal = MenuId::new("reveal");
        let reveal_item = MenuItem::with_id(
            reveal.clone(),
            text::reveal(),
            true,
            Some(Accelerator::new(
                Modifiers::META | Modifiers::SHIFT,
                Code::KeyR,
            )),
        );
        let sep4 = PredefinedMenuItem::separator();
        let close = PredefinedMenuItem::close_window(None);

        let view = Submenu::new(text::en(text::Msg::MenuView), true);
        let search = MenuId::new("search");
        let search_item = MenuItem::with_id(
            search.clone(),
            text::en(text::Msg::Search),
            true,
            Some(Accelerator::new(Modifiers::META, Code::KeyF)),
        );

        let result = app
            .append_items(&[
                &about,
                &sep1,
                &services,
                &sep2,
                &hide,
                &hide_others,
                &show_all,
                &sep3,
                &quit,
            ])
            .and_then(|()| file.append_items(&[&open_item, &reveal_item, &sep4, &close]))
            .and_then(|()| view.append_items(&[&search_item]))
            .and_then(|()| menu.append_items(&[&app, &file, &view]));
        if let Err(error) = result {
            tracing::warn!("cannot build the macOS menu: {error}");
            return None;
        }
        menu.init_for_nsapp();
        let (tx, events) = mpsc::channel();
        let ctx = ctx.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |event| {
            let _ = tx.send(event);
            ctx.request_repaint();
        })));
        Some(Self {
            _menu: menu,
            events,
            open,
            search,
            reveal,
        })
    }

    /// Drains pending menu events.
    pub(crate) fn poll(&self) -> Vec<Action> {
        self.events
            .try_iter()
            .filter_map(|event| {
                if event.id == self.open {
                    Some(Action::OpenDirectory)
                } else if event.id == self.search {
                    Some(Action::Search)
                } else if event.id == self.reveal {
                    Some(Action::Reveal)
                } else {
                    None
                }
            })
            .collect()
    }
}
