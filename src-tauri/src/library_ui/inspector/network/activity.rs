use super::*;

#[cfg(test)]
mod layout_tests;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Traffic {
    #[default]
    All,
    Sending,
    Receiving,
    Idle,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traffic_counts_follow_search_and_selection_and_exclude_unmeasured_peers_from_idle() {
        let detail = super::super::tests::sample();
        let template = &detail.swarm.as_ref().unwrap().peers[0];
        let activity = [None, Some((false, false)), Some((true, false)), Some((false, true)), Some((true, true))];
        let mut rows: Vec<_> = activity.into_iter().enumerate().map(|(i, value)| {
            let mut row = Connection::new(template, None, None);
            row.activity = value;
            row.client_folded = format!("studio {i}");
            row
        }).collect();
        let mut sheet = Sheet::default();
        let mut filter = ActivityFilter::default();
        for (choice, expected) in [(Traffic::All, vec![0, 1, 2, 3, 4]), (Traffic::Sending, vec![2, 4]),
            (Traffic::Receiving, vec![3, 4]), (Traffic::Idle, vec![1])] {
            filter.choice = choice;
            filter.rebuild(&mut sheet, &rows, |_| true);
            assert_eq!(sheet.order, expected);
            assert_eq!(filter.counts, [5, 2, 2, 1]);
        }
        sheet.query = "STUDIO 4".into();
        filter.rebuild(&mut sheet, &rows, |_| true);
        assert_eq!(filter.counts, [1, 1, 1, 0]);
        assert!(sheet.order.is_empty());
        rows[4].activity = None;
        filter.rebuild(&mut sheet, &rows, |_| true);
        assert_eq!(filter.empty_message(), Some(tr("Midiendo la actividad de los pares…")));
        rows[4].activity = Some((false, false));
        filter.rebuild(&mut sheet, &rows, |_| true);
        assert_eq!(sheet.order, [4]);
        filter.rebuild(&mut sheet, &rows, |peer| peer.client_folded != "studio 4");
        assert_eq!(filter.counts, [0; 4]);
        assert_eq!(filter.empty_message(), None);
    }
}

impl Traffic {
    const OPTIONS: [Self; 4] = [Self::All, Self::Sending, Self::Receiving, Self::Idle];

    fn label(self) -> &'static str {
        tr(match self {
            Self::All => "Toda la actividad",
            Self::Sending => "Envían datos",
            Self::Receiving => "Reciben datos",
            Self::Idle => "Sin tráfico",
        })
    }

    fn matches(self, activity: Option<(bool, bool)>) -> bool {
        match self {
            Self::All => true,
            Self::Sending => matches!(activity, Some((true, _))),
            Self::Receiving => matches!(activity, Some((_, true))),
            Self::Idle => activity == Some((false, false)),
        }
    }
}

#[derive(Default)]
pub(super) struct ActivityFilter {
    pub(super) choice: Traffic,
    // Counts include the role, file/piece selection and search currently in view.
    counts: [usize; 4],
}

impl ActivityFilter {
    pub(super) fn rebuild(&mut self, sheet: &mut Sheet, peers: &[Connection], include: impl Fn(&Connection) -> bool) {
        self.counts = [0; 4];
        sheet.rebuild_filtered(peers, |peer| {
            if !include(peer) {
                return false;
            }
            for option in Traffic::OPTIONS {
                self.counts[option as usize] += usize::from(option.matches(peer.activity));
            }
            self.choice.matches(peer.activity)
        });
    }

    pub(super) fn empty_message(&self) -> Option<&'static str> {
        if self.choice == Traffic::All || self.counts[Traffic::All as usize] == 0 {
            return None;
        }
        if self.counts[1..].iter().all(|&count| count == 0) {
            return Some(tr("Midiendo la actividad de los pares…"));
        }
        Some(tr(match self.choice {
            Traffic::Sending => "Ninguno de estos pares te está enviando datos.",
            Traffic::Receiving => "Ninguno de estos pares está recibiendo datos de tu equipo.",
            Traffic::Idle => "Todos los pares medidos están intercambiando datos.",
            Traffic::All => unreachable!(),
        }))
    }

    const INSET: f32 = 10.;

    pub(super) fn width(ui: &Ui) -> f32 {
        let font = egui::TextStyle::Button.resolve(ui.style());
        let longest = Traffic::OPTIONS.iter().map(|choice| {
            ui.painter().layout_no_wrap(choice.label().into(), font.clone(), ui.visuals().text_color()).size().x
        }).fold(0., f32::max);
        longest.ceil() + ui.spacing().icon_width + ui.spacing().icon_spacing + 2. * Self::INSET
    }

    pub(super) fn show(&mut self, ui: &mut Ui, width: f32) -> bool {
        let previous = self.choice;
        let label = tr("Actividad del par");
        let response = choice_field(ui, "peer-traffic", label, self.choice.label(), width, Self::INSET, |ui| {
            for option in Traffic::OPTIONS {
                let selected = self.choice == option;
                let count = self.counts[option as usize];
                let row = ui.add(egui::Button::selectable(selected, option.label())
                    .right_text(RichText::new(count.to_string()).weak()));
                ui.ctx().accesskit_node_builder(row.id, |node| {
                    node.set_label(option.label());
                    node.set_description(if count == 1 { tr("1 par").to_owned() } else { tf("{0} pares", &[&count]) });
                });
                if row.clicked() {
                    self.choice = option;
                    ui.close();
                }
            }
        });
        response.on_hover_text(tr("Filtrar por los datos que intercambia cada par con tu equipo."));
        self.choice != previous
    }
}
