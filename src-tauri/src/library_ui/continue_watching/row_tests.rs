use super::*;

#[test]
fn the_painted_history_identifies_the_season_even_when_an_episode_is_skipped() {
    let episode = |season: u8, index: usize, torrent: &str, owner: char, playable: bool| Media {
        id: if owner == 'a' { 0 } else { 1 },
        source: std::sync::Weak::new(),
        hash: owner.to_string().repeat(40),
        index,
        torrent: torrent.into(),
        path: format!("Archivo/Temporada {season}/Edición restaurada/Original/Episodio.mkv"),
        at: 47_000,
        playable,
    };
    let entries = [
        episode(1, 7, "Serie", 'a', true), episode(2, 11, "Serie", 'a', false),
        // A second torrent can use the same file index as the first.
        episode(3, 7, "Cine", 'b', true),
    ];
    let folders = history_folders(&entries);
    for width in [230., 342.] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let output = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(400., 240.))),
            ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut rows = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(
                    ui.next_widget_position(), vec2(width, 180.)
                )));
                assert_eq!(rows.available_width(), width);
                for (pos, entry) in entries.iter().enumerate() {
                    let _ = entry.row(&mut rows, pos, &folders);
                }
            });
        });
        let text: Vec<_> = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if !text.galley.elided => Some(text.galley.job.text.as_str()),
            _ => None,
        }).collect();
        for (season, source) in [("Temporada 1", "Serie"), ("Temporada 2", "Serie"), ("Temporada 3", "Cine")] {
            assert!(text.iter().any(|s| s.contains(season) && s.contains(source)), "{width}: {text:?}");
        }
        assert!(text.iter().any(|s| s.contains(tr("Omitido"))));
        assert_eq!(text.iter().filter(|s| s.contains("0:47")).count(), entries.len());
        let tree = output.platform_output.accesskit_update.unwrap();
        for entry in &entries {
            let action = if entry.playable {
                tf("Continuar {0}, {1}, desde {2}", &[&entry.path, &entry.torrent, &"0:47"])
            } else {
                tf("Elegir archivos para {0} en {1}", &[&entry.path, &entry.torrent])
            };
            assert!(tree.nodes.iter().any(|(_, node)| node.label() == Some(action.as_str())));
            let forget = tf("Olvidar la posición de {0}", &[&entry.path]);
            assert!(tree.nodes.iter().any(|(_, node)| node.label() == Some(forget.as_str())));
        }
    }
}
