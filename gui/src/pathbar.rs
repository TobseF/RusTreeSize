//! Path of the current folder in the top bar, every parent folder is a link.

use eframe::egui::{self, RichText};

/// `names` from the root to the current folder. Returns the index of the clicked parent folder.
pub fn show(ui: &mut egui::Ui, names: &[String]) -> Option<usize> {
    let mut clicked = None;
    for (i, name) in names.iter().enumerate() {
        if i + 1 == names.len() {
            ui.label(RichText::new(name).strong());
        } else {
            // no frame until the pointer is over it
            if ui.selectable_label(false, name).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                clicked = Some(i);
            }
            ui.weak("›");
        }
    }
    clicked
}
