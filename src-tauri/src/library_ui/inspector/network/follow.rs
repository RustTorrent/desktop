use super::*;

pub(super) struct FollowedPeer {
    peer: Connection,
    ended: bool,
}

impl FollowedPeer {
    pub(super) fn new(peer: &Connection) -> Option<Self> {
        peer.connection_id?;
        Some(Self { peer: peer.clone(), ended: false })
    }

    pub(super) fn row_id(&self) -> egui::Id {
        self.peer.id()
    }

    pub(super) fn refresh(&mut self, peers: &[Connection]) {
        if self.ended {
            return;
        }
        if let Some(current) = peers.iter().find(|current| {
            current.connection_id == self.peer.connection_id && current.address == self.peer.address
        }) {
            self.peer.clone_from(current);
        } else {
            self.ended = true;
            self.peer.rates = None;
            self.peer.activity = None;
            // The player can advance to a different piece after this socket closes.
            self.peer.announces_read_piece = None;
        }
    }

    pub(super) fn show(&self, ui: &mut Ui, view: TableView, opening: bool) -> bool {
        let exit = ui.horizontal(|ui| {
            let back = glyph_button(ui, Icon::ChevronBack, tr("Volver a los pares"), true);
            if opening {
                back.request_focus();
            }
            let copy = tr("Copiar dirección");
            let copy_width = text_width(ui, copy, egui::TextStyle::Button) + 2. * TEXT_BUTTON_INSET;
            let gap = ui.spacing().item_spacing.x;
            let title_width = (ui.available_width() - copy_width - gap).max(1.);
            ui.allocate_ui_with_layout(vec2(title_width, CONTROL_HEIGHT), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.set_width(title_width);
                ui.add(egui::Label::new(RichText::new(&self.peer.address).size(16.).strong()).wrap());
            });
            if ui.add(egui::Button::new(copy).min_size(vec2(copy_width, CONTROL_HEIGHT))).clicked() {
                ui.ctx().copy_text(self.peer.address.clone());
            }
            back.clicked()
        }).inner;
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt(("follow-peer", self.row_id()))
            .auto_shrink([false, false])
            .min_scrolled_height(0.)
            .show(ui, |ui| {
                if self.ended {
                    ui.strong(tr("Conexión finalizada"));
                    ui.weak(tr("Últimos datos observados antes de la desconexión."));
                    ui.add_space(4.);
                }
                let fields = self.peer.detail(view);
                let caption_width = fields.iter()
                    .filter(|(col, _)| !matches!(col, Column::Address | Column::Activity))
                    .map(|(col, _)| text_width(ui, col.label(), egui::TextStyle::Body))
                    .fold(0., f32::max);
                let connection = |ui: &mut Ui| {
                    show_fields(ui, &fields, caption_width, &[
                        Column::Client, Column::Role, Column::ReadPiece, Column::Availability, Column::Useful,
                    ]);
                };
                let transfer = |ui: &mut Ui| {
                    show_fields(ui, &fields, caption_width, &[Column::Download, Column::Upload, Column::Received, Column::Sent]);
                };
                if ui.available_width() >= 560. {
                    ui.scope(|ui| {
                        ui.spacing_mut().item_spacing.x = 20.;
                        ui.columns(2, |cols| {
                            connection(&mut cols[0]);
                            transfer(&mut cols[1]);
                        });
                    });
                } else {
                    connection(ui);
                    ui.separator();
                    transfer(ui);
                }
            });
        exit || ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    }
}

fn text_width(ui: &Ui, text: &str, style: egui::TextStyle) -> f32 {
    ui.painter().layout_no_wrap(text.to_owned(), style.resolve(ui.style()), ui.visuals().text_color()).size().x.ceil()
}

fn show_fields(ui: &mut Ui, fields: &[(Column, String)], caption_width: f32, order: &[Column]) {
    let label_width = caption_width.min(ui.available_width() * 0.46);
    for col in order {
        let Some((_, value)) = fields.iter().find(|(field, _)| field == col) else { continue };
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 12.;
            let label = ui.allocate_ui_with_layout(vec2(label_width, 0.), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_width(label_width);
                ui.add(egui::Label::new(RichText::new(col.label()).weak()).wrap())
            }).inner;
            ui.add(egui::Label::new(value.as_str()).wrap()).labelled_by(label.id);
        });
    }
}

#[cfg(test)]
mod tests;
