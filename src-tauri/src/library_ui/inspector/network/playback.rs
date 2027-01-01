use super::*;
use crate::swarm::ReadPiece;

#[derive(Default)]
pub(super) struct PlaybackPeers {
    pub(super) sheet: Sheet,
    announced_only: bool,
    traffic: ActivityFilter,
}

impl PlaybackPeers {
    pub(super) fn filter(&mut self, peers: &[Connection]) {
        self.sheet.sort.get_or_insert((Column::ReadPiece, true));
        self.traffic.rebuild(&mut self.sheet, peers, |peer| {
            !self.announced_only || peer.announces_read_piece == Some(true)
        });
    }

    fn show(&mut self, ui: &mut Ui, peers: &[Connection]) -> Option<RowAction> {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
            let piece_changed = ui.checkbox(&mut self.announced_only, tr("Solo quienes la anuncian")).changed();
            let width = ActivityFilter::width(ui);
            if self.traffic.show(ui, width) || piece_changed {
                self.filter(peers);
            }
            let total = match peers.len() {
                1 => tr("1 par conectado").to_owned(),
                count => tf("{0} pares conectados", &[&count]),
            };
            ui.weak(total);
        });
        self.sheet.show(ui, peers, TableView::Playback, |ui| {
            ui.weak(self.traffic.empty_message().unwrap_or_else(|| tr(if peers.is_empty() {
                "Aún no hay pares conectados."
            } else if peers.iter().any(|peer| peer.announces_read_piece.is_none()) {
                "Esperando información de los pares conectados."
            } else {
                "Ningún par ha anunciado la pieza pendiente."
            })));
        })
    }
}

impl NetworkDetail {
    pub(in crate::library_ui) fn playback_peers(
        &mut self, ui: &mut Ui, detail: &Detail, file: usize, offset: u64,
    ) -> bool {
        let tab = Tab::PeersAt { file, offset };
        let current = self.matches_transfer(detail);
        let loaded = current && self.loaded == Some(tab) && detail.loaded_tab == tab;
        let media = loaded.then(|| detail.files.iter().find(|row| row.index == file)).flatten();
        let piece = media.and_then(|_| detail.swarm.as_ref()?.read_piece);
        let same_file = current && matches!(self.loaded,
            Some(Tab::PeersAt { file: previous, .. }) if previous == file);
        if same_file {
            let view = if matches!(piece, Some(ReadPiece::Missing(_))) {
                TableView::Playback
            } else {
                TableView::Peers { useful_only: false }
            };
            if self.show_followed(ui, view) { return false; }
        }
        let title = match piece {
            Some(ReadPiece::Missing(index) | ReadPiece::Verified(index)) => {
                tf("Pieza {0}", &[&(u64::from(index) + 1)])
            }
            None => tr("Pieza de reproducción").to_owned(),
        };
        let back = ui.horizontal(|ui| {
            let back = glyph_button(ui, Icon::ChevronBack, tr("Volver a la lista de pares"), true);
            if !matches!(piece, Some(ReadPiece::Missing(_))) && self.playback.sheet.return_focus.take().is_some() {
                back.request_focus();
            }
            ui.strong(title);
            if let Some(row) = media {
                let name = row.path.rsplit('/').next().unwrap_or(&row.path);
                ui.add(egui::Label::new(RichText::new(name).weak()).truncate()).on_hover_text(&row.path);
            }
            back.clicked()
        }).inner;
        match piece {
            Some(ReadPiece::Missing(_)) => {
                let follow = ui.push_id(("pares-de-pieza", file), |ui| self.playback.show(ui, &self.peers)).inner;
                if let Some(RowAction::FollowPeer(index)) = follow { self.follow(index, ui.ctx()); }
            }
            Some(ReadPiece::Verified(_)) => { ui.label(tr("La pieza ya está verificada en este equipo.")); }
            None if loaded => { ui.weak(tr("La información de esta pieza no está disponible.")); }
            None => { ui.weak(tr("Consultando la pieza…")); }
        }
        back
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_peer_can_announce_the_wanted_piece_without_sending_and_activity_follows_the_next_piece() {
        let mut view = NetworkDetail::default();
        let mut detail = super::super::tests::sample();
        let start = std::time::Instant::now();
        let update = |detail: &mut Detail, view: &mut NetworkDetail, tab: Tab, second, bytes: [u64; 2], second_announces| {
            detail.loaded_tab = tab;
            let swarm = detail.swarm.as_mut().unwrap();
            swarm.sampled_at = Some(start + Duration::from_secs(second));
            for (peer, received) in swarm.peers.iter_mut().zip(bytes) {
                peer.downloaded_bytes = received;
                peer.announces_read_piece = Some(true);
            }
            swarm.peers[1].announces_read_piece = Some(second_announces);
            view.update(detail, tab);
        };
        update(&mut detail, &mut view, Tab::Peers, 0, [0, 0], true);
        view.traffic.choice = Traffic::Idle;
        let first = Tab::PeersAt { file: 4, offset: 100 };
        let next = Tab::PeersAt { file: 4, offset: 200 };
        update(&mut detail, &mut view, first, 1, [32, 0], true);
        view.playback.traffic.choice = Traffic::Sending;
        view.playback.announced_only = true;
        view.playback.filter(&view.peers);
        assert_eq!(view.playback.sheet.order, [0]);
        update(&mut detail, &mut view, next, 2, [32, 48], true);
        assert!(view.playback.announced_only);
        assert_eq!(view.playback.traffic.choice, Traffic::Sending);
        assert_eq!(view.playback.sheet.order, [1]);
        update(&mut detail, &mut view, next, 3, [32, 72], false);
        assert!(view.playback.sheet.order.is_empty());
        update(&mut detail, &mut view, Tab::Peers, 4, [32, 96], true);
        assert_eq!(view.traffic.choice, Traffic::Idle);
        assert_eq!(view.peer_sheet.order, [0]);
    }
}
