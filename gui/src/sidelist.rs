//! One entry of the list in the right side panel.

use crate::data::human;
use crate::palette;
use eframe::egui::{self, Color32, RichText, Sense, Vec2};

/// Color dot, icon, name and size. The whole row reacts to the mouse; a hovered folder shows as open.
pub fn row(ui: &mut egui::Ui, name: &str, is_dir: bool, hidden: bool, alloc: u64, dot_color: Color32) -> egui::Response {
    let size = Vec2::new(ui.available_width(), ui.spacing().interact_size.y);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, name));
    // stays highlighted while its context menu is open
    let active = resp.hovered() || resp.context_menu_opened();
    if active {
        ui.painter().rect_filled(rect, 4.0, ui.visuals().widgets.hovered.weak_bg_fill);
    }

    let weak = palette::theme().weak;
    let layout = egui::Layout::right_to_left(egui::Align::Center);
    let mut content = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(Vec2::new(4.0, 0.0))).layout(layout));
    // selectable labels would show a text cursor and take the clicks away from the row
    content.style_mut().interaction.selectable_labels = false;
    content.label(human(alloc));
    content.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
        let (dot, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
        ui.painter().circle_filled(dot.center(), 4.5, if is_dir { dot_color } else { weak });
        let icon = match (is_dir, active) {
            (true, true) => "🗁",
            (true, false) => "🗀",
            (false, _) => "🗋",
        };
        // fixed width, so the name does not move when the folder opens
        ui.allocate_ui_with_layout(Vec2::new(16.0, rect.height()), egui::Layout::centered_and_justified(egui::Direction::LeftToRight), |ui| {
            ui.set_min_width(16.0);
            ui.label(icon);
        });
        let name = if hidden { RichText::new(name).italics().color(weak) } else { RichText::new(name) };
        ui.add(egui::Label::new(name).truncate());
    });

    resp.on_hover_cursor(egui::CursorIcon::Default)
}
