//! Where Neovim, with Terminal Rooster's setup, shows what refers to a
//! name (see `termroost_core::lsp::usages`): the settings say.

use iced::Task;
use termroost_core::lsp::nvim::Settings;
use termroost_core::lsp::usages::View;

use crate::app::{App, Message};

#[derive(Clone, Debug)]
pub enum UsagesMsg {
    /// Neovim shows usages in its list, or in a popup (settings).
    Show(View),
}

impl App {
    /// What Neovim's setup takes from the settings.
    pub(crate) fn nvim_settings(&self) -> Settings {
        Settings { usages: self.prefs.usages }
    }

    pub(crate) fn update_usages(&mut self, msg: UsagesMsg) -> Task<Message> {
        match msg {
            UsagesMsg::Show(view) => {
                self.prefs.usages = view;
                self.mark_prefs();
                // The Neovims that run take it from their next `grr` on.
                if let Err(e) = termroost_core::lsp::nvim::write_settings(self.nvim_settings()) {
                    tracing::warn!(error = %e, "could not write the settings of Terminal Rooster's Neovim setup");
                }
            }
        }
        Task::none()
    }
}
