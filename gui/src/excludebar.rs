//! Bar at the bottom with the entries the user has hidden, to show them again.

use crate::data::{human, Excluded};
use crate::palette;
use eframe::egui::{self, RichText};
use rustreesize::{tr, trf};

/// more would fill the window
const MAX_SHOWN: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    /// show this entry again (index in the list)
    Show(usize),
    ShowAll,
}

pub fn show(ui: &mut egui::Ui, items: &[Excluded]) -> Option<Action> {
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        let (n, size) = (items.len(), human(items.iter().map(|x| x.alloc).sum()));
        ui.label(RichText::new(trf!("Ausgeblendet: {n} Einträge · {size}", "Hidden: {n} entries · {size}")).strong());
        if ui.button(tr!("Alle einblenden", "Show all")).clicked() {
            action = Some(Action::ShowAll);
        }
        ui.separator();
        let th = palette::theme();
        // the last ones first, because they are the most likely mistakes
        for (i, x) in items.iter().enumerate().rev().take(MAX_SHOWN) {
            egui::Frame::new().fill(th.track).corner_radius(6.0).inner_margin(egui::Margin::symmetric(6, 2)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(&x.name).on_hover_text(&x.path);
                    ui.weak(human(x.alloc));
                    if ui.add(egui::Button::new("✖").frame(false).small()).on_hover_text(tr!("Wieder einblenden", "Show again")).clicked() {
                        action = Some(Action::Show(i));
                    }
                });
            });
        }
        if n > MAX_SHOWN {
            ui.weak(trf!("… {} weitere", "… {} more", n - MAX_SHOWN));
        }
    });
    action
}
