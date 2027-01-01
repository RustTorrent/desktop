use super::*;
use crate::swarm::PeerCoverage;

pub(super) fn show(ui: &mut Ui, swarm: Option<&Swarm>) {
    let Some(swarm) = swarm.filter(|s| !s.peers.is_empty()) else { return };
    if let Some(coverage) = swarm.coverage.filter(|c| c.missing > 0) {
        meter(ui, coverage);
    }
}

fn meter(ui: &mut Ui, coverage: PeerCoverage) {
    let PeerCoverage { announced, missing } = coverage;
    let caption = match (announced, missing) {
        (0, 1) => tr("Ningún par ha anunciado la pieza pendiente.").to_owned(),
        (1, 1) => tr("La pieza pendiente está anunciada.").to_owned(),
        _ => tf("{0} de {1} piezas pendientes anunciadas", &[&announced, &missing]),
    };
    let description = if missing == 1 {
        caption.clone()
    } else {
        tf("{0} de {1} piezas pendientes anunciadas por los pares conectados.", &[&announced, &missing])
    };
    let hint = tr("Cada pieza que falta en los archivos seleccionados se cuenta una vez, aunque la anuncien varios pares.");
    let colors = Palette::of(ui);
    let font = egui::TextStyle::Body.resolve(ui.style());
    let text_width = ui.painter().layout_no_wrap(caption.clone(), font, colors.secondary).size().x;
    let bar_width = (ui.available_width() - text_width - ui.spacing().item_spacing.x).min(72.);
    ui.horizontal(|ui| {
        let bar = if bar_width >= 32. {
            ui.visuals_mut().extreme_bg_color = colors.line;
            Some(ui.add(egui::ProgressBar::new(announced as f32 / missing as f32)
                .desired_width(bar_width).desired_height(5.).corner_radius(2)
                .fill(if announced == missing { colors.complete } else { colors.oxide }))
                .on_hover_text(hint))
        } else { None };
        let label = ui.add(egui::Label::new(RichText::new(caption).color(colors.secondary)).wrap()).on_hover_text(hint);
        let id = bar.as_ref().map_or(label.id, |r| r.id);
        ui.ctx().accesskit_node_builder(id, |node| {
            node.set_role(egui::accesskit::Role::ProgressIndicator);
            node.set_label(tr("Cobertura de los pares"));
            node.set_description(description.as_str());
            node.set_min_numeric_value(0.);
            node.set_max_numeric_value(f64::from(missing));
            node.set_numeric_value(f64::from(announced));
            node.set_value(description);
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_and_wide_coverage_expose_the_announced_count_in_pieces() {
        for (width, missing, announced) in [(184., 17, 8), (760., 17, 0), (240., 1, 1)] {
            let ctx = Context::default();
            ctx.enable_accesskit();
            let output = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 120.))),
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| meter(ui, PeerCoverage { announced, missing }));
            });
            let tree = output.platform_output.accesskit_update.unwrap();
            let (_, node) = tree.nodes.iter().find(|(_, n)| n.label() == Some(tr("Cobertura de los pares"))).unwrap();
            assert_eq!(node.role(), egui::accesskit::Role::ProgressIndicator);
            assert_eq!(node.numeric_value(), Some(f64::from(announced)));
            assert_eq!(node.max_numeric_value(), Some(f64::from(missing)));
            let bounds = node.bounds().unwrap();
            assert!(bounds.x0 >= 0. && bounds.x1 <= f64::from(width) && bounds.y1 <= 120.);
        }
    }
}
