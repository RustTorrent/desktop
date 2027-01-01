use super::*;
use ReviewFilter::{All, Included, Skipped};

fn series() -> Selection {
    let files = [
        (37, "Serie/Temporada 2/Episodio 10.mkv", 10),
        (3, "Serie/Temporada 2/Episodio 2.mkv", 8),
        (19, "Serie/Temporada 1/Episodio 2.mkv", 20),
        (7, "Extras/Tema.flac", 7),
        (81, "Notas.txt", 1),
    ]
    .map(|(index, path, bytes)| PreviewFile {
        index,
        path: path.into(),
        bytes,
    })
    .to_vec();
    Selection::new(files, BTreeSet::from([37, 19, 81]))
}

fn visible_indices(picker: &Selection) -> Vec<usize> {
    picker
        .visible
        .iter()
        .map(|&(entry, depth)| {
            let Entry::File(pos) = entry else {
                panic!("expected flat file rows")
            };
            assert_eq!(depth, 0);
            picker.files[pos].index
        })
        .collect()
}

#[test]
fn review_combines_path_and_status_preserving_natural_order_and_folder_expansion() {
    let mut picker = series();
    let season = picker.tree.parent(Entry::File(1));
    let series = picker.tree.parent(Entry::Folder(season));
    picker.toggle_folder(series);
    picker.toggle_folder(season);
    let tree_rows = picker.visible.clone();
    picker.set_review_filter(Included);
    assert_eq!(visible_indices(&picker), [19, 37, 81]);
    assert_eq!(picker.matched_checked, 3);
    assert_eq!(picker.matched_bytes, 31);
    assert_eq!(picker.scope_kind_counts, [2, 0]);
    picker.query = r"Serie\Temporada 2/ episodio".into();
    picker.rebuild();
    assert_eq!(visible_indices(&picker), [37]);
    assert_eq!((picker.matched_bytes, picker.selected_bytes()), (10, 31));
    picker.set_review_filter(Skipped);
    assert_eq!(visible_indices(&picker), [3]);
    assert_eq!(picker.matched_checked, 0);
    assert_eq!(picker.matched_bytes, 0);

    let ctx = Context::default();
    let _ = ctx.run(egui::RawInput::default(), |_| {});
    assert!(picker.escape_search(&ctx, false));
    assert!(picker.query.is_empty());
    assert_eq!(picker.review_filter, Skipped);
    assert_eq!(visible_indices(&picker), [3, 7]);
    assert!(picker.escape_search(&ctx, true));
    assert_eq!(picker.review_filter, Skipped);
    assert!(picker.escape_search(&ctx, false));
    assert_eq!(picker.review_filter, All);
    assert_eq!(picker.visible, tree_rows);
    assert!(!picker.escape_search(&ctx, false));
    assert_eq!(picker.changed_files(), (vec![], vec![]));
    assert_eq!(picker.wanted_revision(), 0);
}

#[test]
fn single_rows_and_bulk_actions_leave_the_current_view_on_a_single_snapshot() {
    let mut picker = series();
    picker.set_review_filter(Skipped);
    picker.set_visible_entry(0, true);
    assert_eq!(visible_indices(&picker), [7]);
    assert_eq!(picker.scope_kind_counts, [0, 1]);
    assert_eq!(picker.selected_bytes(), 39);
    assert_eq!(picker.matched_bytes, 0);
    picker.set_review_filter(Included);
    picker.query = "episodio".into();
    picker.rebuild();
    picker.sort_by(Column::Size);
    assert_eq!(visible_indices(&picker), [19, 37, 3]);
    assert_eq!(picker.matched_bytes, 38);
    picker.set_scope(Choice::Initial);
    assert_eq!(visible_indices(&picker), [19, 37]);
    assert_eq!(picker.matched_bytes, 30);
    assert_eq!(picker.wanted_revision(), 2);

    picker.set_scope(Choice::Priority(FilePriority::High));
    assert_eq!(picker.priorities.keys().copied().collect::<Vec<_>>(), [19, 37]);
    assert_eq!(visible_indices(&picker), [19, 37]);
    picker.set_scope(Choice::Check(false));
    assert!(picker.visible.is_empty());
    assert_eq!(picker.scope_kind_counts, [0, 0]);
    assert_eq!(picker.matched_bytes, 0);
    assert_eq!(picker.selected_bytes(), 1);
    assert_eq!(picker.wanted_revision(), 4);
    picker.set_scope(Choice::Initial);
    assert_eq!(picker.wanted, BTreeSet::from([81]));

    picker.set_review_filter(Skipped);
    assert_eq!(visible_indices(&picker), [19, 37, 3]);
    picker.query.clear();
    picker.rebuild();
    picker.set_scope(Choice::Only(MediaKind::Video));
    assert_eq!(visible_indices(&picker), [7]);
    assert_eq!(picker.wanted, BTreeSet::from([3, 19, 37, 81]));
    assert_eq!(picker.changed_files(), (vec![3], vec![]));

    picker.set_scope(Choice::Check(true));
    picker.query = "temporada".into();
    picker.rebuild();
    assert!(picker.visible.is_empty());
    assert!(picker.matched_files.is_empty());
    picker.set_entry(Entry::File(1), false);
    assert_eq!(visible_indices(&picker), [3]);
    picker.set_entry(Entry::File(4), false);
    assert_eq!(visible_indices(&picker), [3]);
    assert_eq!(picker.matched_checked, 0);
}

#[test]
fn review_subtotals_follow_the_range_and_leave_hidden_selections_alone() {
    let mut picker = series();
    picker.set_review_filter(Included);
    picker.set_visible_entry(0, false);
    assert_eq!((picker.matched_checked, picker.matched_bytes), (2, 11));
    picker.query = "serie *.mkv *.mp4".into();
    picker.set_review_filter(All);
    assert_eq!((picker.matched_checked, picker.matched_bytes), (1, 10));
    picker.apply_row_check(0, true, false);
    picker.apply_row_check(2, true, true);
    assert_eq!((picker.matched_checked, picker.matched_bytes), (3, 38));
    assert_eq!(picker.selected_bytes(), 39);
    picker.set_review_filter(Included);
    picker.apply_row_check(0, false, false);
    assert_eq!((picker.matched_checked, picker.matched_bytes), (2, 18));
    picker.apply_row_check(1, false, true);
    assert_eq!((picker.matched_checked, picker.matched_bytes), (0, 0));
    assert_eq!(picker.wanted, BTreeSet::from([81]));
    picker.set_review_filter(Skipped);
    picker.set_visible_entry(0, true);
    assert_eq!((picker.matched_checked, picker.matched_bytes), (0, 0));
    assert_eq!(picker.selected_bytes(), 21);
    picker.set_review_filter(All);
    assert_eq!((picker.matched_checked, picker.matched_bytes), (1, 20));
    picker.query = "missing".into();
    picker.rebuild();
    assert_eq!((picker.matched_checked, picker.matched_bytes), (0, 0));
    assert_eq!(picker.selected_bytes(), 21);
}

#[test]
fn a_large_filtered_batch_only_edits_matching_manifest_indices() {
    let files = (0..20_000)
        .map(|i| PreviewFile {
            index: 3 * i + 1,
            path: format!("Temporada {}/Capítulo {i}.mkv", i % 2),
            bytes: (i + 1) as u64,
        })
        .collect();
    let mut picker = Selection::for_import(files, InitialContent::All);
    picker.set_review_filter(Skipped);
    picker.query = "temporada 1/".into();
    picker.rebuild();
    assert!(picker.visible.is_empty());
    assert!(picker.search_order.is_none());
    assert!(picker.matched_files.is_empty());
    picker.set_review_filter(Included);
    picker.sort_by(Column::Size);
    assert_eq!(picker.visible.len(), 10_000);
    assert_eq!(picker.visible[0], (Entry::File(19_999), 0));
    assert_eq!(picker.matched_bytes, 100_010_000);
    picker.set_scope(Choice::Check(false));
    assert!(picker.visible.is_empty());
    assert_eq!(picker.matched_checked, 0);
    assert_eq!(picker.matched_bytes, 0);
    assert_eq!(picker.wanted_revision(), 10_000);
    assert_eq!(picker.wanted.len(), 10_000);
    assert_eq!(picker.selected_bytes(), 100_000_000);

    picker.set_review_filter(Skipped);
    assert_eq!(picker.visible.len(), 10_000);
    assert_eq!(picker.visible[0], (Entry::File(19_999), 0));
    picker.set_scope(Choice::Initial);
    assert!(picker.visible.is_empty());
    assert_eq!(picker.wanted_revision(), 20_000);
    assert_eq!(picker.selected_bytes(), 200_010_000);
    assert_eq!(picker.changed_files(), (vec![], vec![]));
}

#[test]
fn single_checkbox_edits_match_a_full_review_with_sparse_manifest_indices() {
    // Use the same workload at a larger scale for an optional release-profile benchmark.
    let count = if std::env::var_os("RUSTTORRENT_TEST_LARGE_PICKER").is_some() { 16_384 } else { 256 };
    let files = (0..count).map(|pos| {
        let extension = ["mkv", "flac", "txt"][pos % 3];
        PreviewFile {
            index: pos * 2 + 3,
            path: format!("Disc {}/Track {pos}.{extension}", pos % 8),
            bytes: (17 + pos % 19) as u64,
        }
    }).collect::<Vec<_>>();
    let mut full = Selection::for_import(files.clone(), InitialContent::All);
    let mut single = Selection::for_import(files, InitialContent::All);
    for (filter, checked) in [(Included, false), (Skipped, true)] {
        for picker in [&mut full, &mut single] {
            picker.query = "track".into();
            picker.set_review_filter(filter);
            picker.sort_by(Column::Size);
        }
        // Exercise first, last and interior rows. The same natural name or
        // file size can occur more than once, but the check belongs to one index.
        let edits = 48;
        let choose = |i: usize, len: usize| [0, len - 1, len / 2][i % 3];
        let start = std::time::Instant::now();
        for i in 0..edits {
            let row = choose(i, full.visible.len());
            full.set_entry(full.visible[row].0, checked);
        }
        let full_time = start.elapsed();
        let start = std::time::Instant::now();
        for i in 0..edits {
            let row = choose(i, single.visible.len());
            single.set_visible_entry(row, checked);
        }
        eprintln!("{filter:?}: {edits} edits in a {count}-file torrent; full review {full_time:?}, single row {:?}", start.elapsed());
        assert_eq!(single.visible, full.visible);
        assert_eq!(single.matched_files, full.matched_files);
        assert_eq!(single.matched_checked, full.matched_checked);
        assert_eq!(single.matched_bytes, full.matched_bytes);
        assert_eq!(single.matched_bytes, if checked { 0 } else { single.selected_bytes() });
        assert_eq!(single.scope_kind_counts, full.scope_kind_counts);
        assert_eq!(single.wanted, full.wanted);
        assert_eq!(single.selected_bytes(), full.selected_bytes());
        assert_eq!(single.changed_files(), full.changed_files());
    }
}
