use super::*;

fn sample() -> Selection {
    let files = [
        (90, "Côte/Diario.mkv", 15),
        (15, "Côte/Diario.srt", 2),
        (30, "Sur/Diario.mkv", 17),
        (21, "Sur/Notas.txt", 1),
        (23, "Sur/Diario.srt", 3),
        (97, "Costa/mapa.pdf", 4),
    ].map(|(index, path, bytes)| PreviewFile { index, path: path.to_owned(), bytes }).to_vec();
    let mut picker = Selection::new(files, [90, 15, 30, 21, 97].into());
    picker.query = "cote *.mkv *.srt".to_owned();
    picker.rebuild();
    picker
}

#[test]
fn search_complement_is_exact_and_uses_manifest_order_after_sorting() {
    let ctx = Context::default();
    for filter in [ReviewFilter::All, ReviewFilter::Included] {
        let mut picker = sample();
        picker.set_review_filter(filter);
        assert_eq!(picker.outside_summary(), Some((3, 22)));
        picker.sort_by(Column::Size);
        let order = picker.visible.clone();
        let sample = picker.outside_rows().to_vec();
        picker.review_outside();
        assert_eq!(picker.visible.iter().map(|(entry, _)| match entry {
            Entry::File(pos) => *pos,
            _ => unreachable!(),
        }).collect::<Vec<_>>(), sample);
        assert_eq!(picker.matched_checked, 3);
        assert_eq!(picker.matched_bytes, 22);
        assert_eq!(picker.outside_summary(), None);
        picker.set_scope(Choice::Priority(FilePriority::High));
        assert_eq!(picker.changed_priorities().keys().copied().collect::<Vec<_>>(), [21, 30, 97]);
        picker.set_scope(Choice::Check(false));
        assert!(picker.visible.is_empty());
        assert_eq!(picker.wanted, [90, 15].into());
        assert_eq!(picker.selected_bytes(), 17);
        assert!(picker.escape_search(&ctx, false));
        assert_eq!(picker.review_filter, filter);
        assert_eq!(picker.query, "cote *.mkv *.srt");
        assert_eq!(picker.visible, order);
        assert!(picker.outside_summary().is_none());
    }
}

#[test]
fn outside_review_survives_a_trip_to_the_folder_and_handles_an_empty_query_result() {
    let mut picker = sample();
    picker.query = "absent".into();
    picker.rebuild();
    assert!(picker.visible.is_empty());
    assert_eq!(picker.outside_summary(), Some((5, 39)));
    assert_eq!(picker.outside_rows().len(), 3);
    picker.review_outside();
    assert_eq!(picker.visible.len(), 5);
    assert!(picker.show_in_folder(2));
    picker.set_file(2, false);
    assert!(picker.return_to_results());
    assert_eq!(picker.visible.len(), 4);
    assert_eq!(picker.matched_bytes, 22);
    assert!(picker.leave_outside());
    assert_eq!(picker.outside_summary(), Some((4, 22)));
    assert!(!picker.outside_rows().contains(&2));
    picker.set_review_filter(ReviewFilter::Skipped);
    assert_eq!(picker.outside_summary(), None);
    picker.review_outside();
    assert_eq!(picker.review_filter, ReviewFilter::Skipped);
}

#[test]
fn extra_rows_fit_above_the_footer_and_never_increase_parent_height() {
    let mut picker = sample();
    for scale in [1., 1.25, 1.5, 2.] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        for room in [0., 56., 90., 118., 148.] {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(468., 390.))),
                ..Default::default()
            };
            input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(scale);
            let output = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let start = ui.next_widget_position();
                    picker.outside_preview(ui, room);
                    assert_eq!(ui.next_widget_position(), start);
                    ui.add_space(room);
                    assert!((ui.next_widget_position().y - start.y - room).abs() < 1.);
                });
            });
            let tree = output.platform_output.accesskit_update.unwrap();
            let count = tree.nodes.iter().filter(|(_, node)| {
                picker.outside_rows().iter().any(|&pos| node.label() == Some(picker.files[pos].path.as_str()))
            }).count();
            let expected = if room < 79. { 0 } else if room < 106. { 1 } else if room < 133. { 2 } else { 3 };
            assert_eq!(count, expected, "scale={scale}, room={room}");
        }
    }
}
