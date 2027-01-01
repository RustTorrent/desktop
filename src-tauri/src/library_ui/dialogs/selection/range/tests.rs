use super::*;

fn picker(paths: &[(&str, u64)]) -> Selection {
    let files = paths.iter().enumerate().map(|(pos, &(path, bytes))| PreviewFile {
        index: pos * 3 + 2,
        path: path.to_owned(),
        bytes,
    }).collect();
    Selection::for_import(files, InitialContent::All)
}

fn row(picker: &Selection, path: &str) -> usize {
    picker.visible.iter().position(|&(entry, _)| picker.tree.path(entry) == path).unwrap()
}

#[test]
fn reversed_size_sorted_search_edits_only_the_visible_interval_and_keeps_its_anchor() {
    let mut picker = picker(&[
        ("Season 1/Episode 2.mkv", 22),
        ("Season 1/Episode 9.mkv", 99),
        ("Season 1/Episode 5.mkv", 55),
        ("Season 1/Episode 1.mkv", 11),
        ("Season 2/Episode 3.mkv", 33),
    ]);
    picker.query = "Season 1/".into();
    picker.rebuild();
    picker.sort_by(Column::Size);

    let start = row(&picker, "Season 1/Episode 2.mkv");
    let end = row(&picker, "Season 1/Episode 9.mkv");
    assert!(end < start);
    picker.apply_row_check(start, false, false);
    picker.apply_row_check(end, false, true);
    assert_eq!(picker.wanted, BTreeSet::from([11, 14]));
    assert_eq!(picker.selected_bytes(), 44);
    assert_eq!(picker.matched_checked, 1);
    // Extending the other way starts from Episode 2 and leaves Episode 5 skipped.
    let last = row(&picker, "Season 1/Episode 1.mkv");
    picker.apply_row_check(last, true, true);
    assert_eq!(picker.wanted, BTreeSet::from([2, 11, 14]));
    assert_eq!(picker.matched_checked, 2);
}

#[test]
fn folder_rows_include_descendants_once_and_stop_at_the_next_sibling() {
    let mut picker = picker(&[
        ("A/01.mkv", 10),
        ("B/Extras/Credits.txt", 2),
        ("B/02.mkv", 20),
        ("C/03.mkv", 30),
        ("D/04.mkv", 40),
    ]);
    let extras = picker.tree.parent(Entry::File(1));
    let season = picker.tree.parent(Entry::Folder(extras));
    picker.toggle_folder(season);
    picker.toggle_folder(extras);
    let from = row(&picker, "A");
    let to = row(&picker, "C");
    picker.apply_row_check(to, false, false);
    picker.apply_row_check(from, false, true);
    assert_eq!(picker.wanted, BTreeSet::from([14]));
    assert_eq!(picker.wanted_revision(), 4);
    assert_eq!(picker.selected_bytes(), 40);
    assert_eq!(picker.folders[season].checked, 0);
    assert_eq!(picker.wanted_media().len(), 1);
}

#[test]
fn an_anchor_hidden_by_search_never_applies_a_range_from_its_old_index() {
    let mut picker = picker(&[("A.txt", 1), ("B.mkv", 2), ("C.mkv", 4), ("D.mkv", 8)]);
    picker.apply_row_check(0, false, false);
    picker.query = "*.mkv".into();
    picker.rebuild();
    let last = row(&picker, "D.mkv");
    picker.apply_row_check(last, false, true);
    assert_eq!(picker.wanted, BTreeSet::from([5, 8]));
    assert_eq!(picker.check_anchor, Some(CheckAnchor::Row(Entry::File(3))));
}

#[test]
fn removed_checkbox_anchors_extend_in_either_direction_in_status_views() {
    let files = [("A.mkv", 1), ("B.mkv", 2), ("C.mkv", 4), ("D.mkv", 8),
                 ("E.mkv", 16), ("F.mkv", 32), ("G.mkv", 64), ("Notes.txt", 128)];
    for (filter, checked) in [(ReviewFilter::Included, false), (ReviewFilter::Skipped, true)] {
        for down_first in [false, true] {
            let mut picker = picker(&files);
            picker.query = "*.mkv".into();
            picker.rebuild();
            if checked {
                picker.set_scope(Choice::Check(false));
            }
            picker.set_review_filter(filter);
            assert_eq!(picker.apply_row_check(3, checked, false), 3); // D vanishes.
            let targets = if down_first { [("F.mkv", 3), ("B.mkv", 1)] }
                          else { [("B.mkv", 1), ("F.mkv", 1)] };
            for (path, gap) in targets {
                let target = row(&picker, path);
                assert_eq!(picker.apply_row_check(target, checked, true), gap);
                assert_eq!(picker.check_anchor, Some(CheckAnchor::Gap(gap)));
            }
            assert_eq!(picker.visible.len(), 2);
            assert_eq!(row(&picker, "A.mkv"), 0);
            assert_eq!(row(&picker, "G.mkv"), 1);
            assert_eq!(picker.scope_kind_counts, [2, 0]);
            assert_eq!(picker.matched_checked, if checked { 0 } else { 2 });
            assert_eq!(picker.selected_bytes(), if checked { 190 } else { 193 });
            assert!(picker.wanted.contains(&23)); // Notes.txt is outside the search.
        }
    }
}

#[test]
fn a_removed_checkbox_boundary_expires_when_other_rows_replace_the_projection() {
    let mut picker = picker(&[
        ("A.mkv", 1), ("B.mkv", 2), ("C.mkv", 3), ("D.mkv", 4),
        ("A.mp3", 5), ("B.mp3", 6), ("C.mp3", 7), ("D.mp3", 8),
    ]);
    picker.query = "*.mkv".into();
    picker.set_review_filter(ReviewFilter::Included);
    picker.apply_row_check(0, false, false);
    assert_eq!(picker.check_anchor, Some(CheckAnchor::Gap(0)));
    picker.query = "*.mp3".into();
    picker.rebuild();
    let last = row(&picker, "D.mp3");
    picker.apply_row_check(last, false, true);
    assert_eq!(picker.visible.len(), 3);
    assert_eq!(picker.selected_bytes(), 27);
}
