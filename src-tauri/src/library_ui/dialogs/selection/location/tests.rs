use super::*;

fn series() -> Selection {
    let files = [
        (81, "Series/Season 2/Episode.mkv", 30),
        (5, "Series/Season 1/Episode.mkv", 20),
        (19, "Series/Season 2/Episode.srt", 2),
        (37, "Extras/Guide.txt", 1),
        (43, "Series/Season 1/Pilot.mkv", 40),
    ].map(|(index, path, bytes)| PreviewFile { index, path: path.to_owned(), bytes }).to_vec();
    Selection::new(files, BTreeSet::from([81, 5, 37, 43]))
}

#[test]
fn result_returns_to_the_exact_duplicate_with_live_edits_and_original_tree_and_sort() {
    let mut picker = series();
    let extras = picker.tree.parent(Entry::File(3));
    picker.toggle_folder(extras);
    let original_expansion = picker.expanded.clone();
    picker.query = "  *.mkv  ".into();
    picker.set_review_filter(ReviewFilter::Included);
    picker.sort_by(Column::Size);
    let original_rows = picker.visible.clone();
    assert_eq!(original_rows, [(Entry::File(4), 0), (Entry::File(0), 0), (Entry::File(1), 0)]);
    picker.apply_row_check(2, true, false);
    assert!(picker.check_anchor.is_some());

    assert!(picker.show_in_folder(0));
    assert!(picker.has_search_return() && !picker.flat_view());
    assert_eq!(picker.pending_reveal, Some(0));
    assert!(picker.check_anchor.is_none());
    let sibling = picker.visible.iter().position(|&(row, _)| row == Entry::File(2)).unwrap();
    assert!(!picker.visible.iter().any(|&(row, _)| row == Entry::File(1)));
    picker.apply_row_check(sibling, true, false);
    picker.set_priority(Entry::File(0), FilePriority::High);
    picker.sort_by(Column::Name);

    assert!(picker.return_to_results());
    assert!(!picker.has_search_return());
    assert_eq!(picker.pending_reveal, Some(0));
    assert_eq!(picker.query, "  *.mkv  ");
    assert_eq!(picker.review_filter, ReviewFilter::Included);
    assert_eq!(picker.visible, original_rows);
    assert_eq!(picker.expanded, original_expansion);
    assert!(picker.check_anchor.is_none());
    assert_eq!(picker.changed_files(), (vec![19], vec![]));
    assert_eq!(picker.changed_priorities(), BTreeMap::from([(81, FilePriority::High)]));
}

#[test]
fn returning_after_inclusion_uses_the_remaining_result_at_the_same_ordinal_or_search() {
    let mut picker = series();
    picker.set_scope(Choice::Check(false));
    picker.query = "*.mkv".into();
    picker.set_review_filter(ReviewFilter::Skipped);
    picker.sort_by(Column::Size);
    for (position, next) in [(0, Some(1)), (1, Some(4)), (4, None)] {
        assert!(picker.show_in_folder(position));
        picker.set_file(position, true);
        assert!(picker.return_to_results());
        assert_eq!(picker.pending_reveal, next);
    }
    assert!(picker.visible.is_empty());
    assert_eq!(picker.query, "*.mkv");
    assert_eq!(picker.review_filter, ReviewFilter::Skipped);
    assert_eq!(picker.wanted, BTreeSet::from([5, 43, 81]));

    let mut focus_search = false;
    let ctx = Context::default();
    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            focus_search |= matches!(picker.navigation.take_target(ui), Some(navigation::Target::Search));
        });
    });
    assert!(focus_search);
}

#[test]
fn a_new_query_filter_or_external_reveal_supersedes_the_return_destination() {
    let mut picker = series();
    assert!(!picker.show_in_folder(0));
    picker.query = "Episode".into();
    picker.rebuild();
    assert!(!picker.show_in_folder(3));
    assert!(picker.show_in_folder(0));

    picker.query = "Pilot".into();
    picker.clear_search_return();
    picker.rebuild();
    assert!(!picker.return_to_results());
    assert!(picker.pending_reveal.is_none());
    assert!(picker.show_in_folder(4));
    picker.set_review_filter(ReviewFilter::Included);
    assert!(!picker.return_to_results());
    assert!(picker.show_in_folder(1));
    assert!(picker.reveal_file(37));
    assert_eq!(picker.pending_reveal, Some(3));
    assert!(!picker.return_to_results());
}

#[test]
fn escape_from_a_root_file_returns_to_results_and_holding_it_keeps_the_query() {
    let mut picker = Selection::for_import(
        ["Cover.jpg", "Trailer.mkv"].into_iter().enumerate()
            .map(|(index, path)| PreviewFile { index, path: path.to_owned(), bytes: 20 })
            .collect(),
        InitialContent::All,
    );
    picker.query = "*.mkv".into();
    picker.rebuild();
    assert!(picker.show_in_folder(1));
    assert_eq!(picker.visible, [(Entry::File(0), 0), (Entry::File(1), 0)]);
    let ctx = Context::default();
    let _ = ctx.run(egui::RawInput::default(), |_| {});
    assert!(picker.escape_search(&ctx, false));
    assert_eq!(picker.pending_reveal, Some(1));
    assert!(picker.escape_search(&ctx, true));
    assert_eq!(picker.query, "*.mkv");
    assert!(!picker.has_search_return());
}
