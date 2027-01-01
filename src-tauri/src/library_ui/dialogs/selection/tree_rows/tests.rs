use super::*;
use std::time::Instant;

fn rebuild_after_toggle(selection: &mut Selection, folder: usize) {
    if !selection.expanded.remove(&folder) {
        selection.expanded.insert(folder);
    }
    selection.rebuild();
}

#[test]
fn expanding_and_collapsing_restores_nested_rows_in_each_sort_order() {
    let files: Vec<_> = [
        ("Season 2/Extras/Notes.txt", 7), ("Season 2/Extras/Scenes/Trailer.mkv", 40),
        ("Season 2/Episode 2.mkv", 101), ("Season 10/Extras/Notes.txt", 3),
        ("Season 10/Episode 1.mkv", 20), ("Live.mkv", 75),
    ].into_iter().enumerate().map(|(n, (path, bytes))| PreviewFile {
        index: n * 2 + 9, path: path.into(), bytes,
    }).collect();
    let selected = BTreeSet::from([9, 13, 17]);
    let mut full = Selection::new(files.clone(), selected.clone());
    let mut branch = Selection::new(files, selected);
    let season = branch.tree.parent(Entry::File(2));
    let extras = branch.tree.parent(Entry::File(0));
    let scenes = branch.tree.parent(Entry::File(1));
    let other = branch.tree.parent(Entry::File(4));
    let other_extras = branch.tree.parent(Entry::File(3));

    for sort in [None, Some(Column::Size), Some(Column::Size), Some(Column::Name), Some(Column::Name)] {
        if let Some(sort) = sort {
            branch.sort_by(sort);
            full.sort_by(sort);
        }
        for folder in [season, extras, scenes, other, other_extras, season, season, extras,
            extras, season, season, other_extras, other, scenes, extras, season] {
            branch.toggle_folder(folder);
            rebuild_after_toggle(&mut full, folder);
            assert_eq!(branch.visible, full.visible);
            assert_eq!(branch.expanded, full.expanded);
        }
        assert!(branch.expanded.is_empty());
        assert_eq!(branch.changed_files(), (vec![], vec![]));
        assert_eq!(branch.wanted_revision(), 0);
    }
}

#[test]
fn opening_a_small_folder_among_thousands_matches_rebuilding_the_whole_tree() {
    let large = std::env::var_os("RUSTTORRENT_TEST_LARGE_PICKER").is_some();
    let count = if large { 16_384 } else { 512 };
    let files: Vec<_> = (0..count).map(|i| PreviewFile {
        index: i, path: format!("Season {i}/Episode.mkv"), bytes: 2048,
    }).collect();
    let mut full = Selection::for_import(files.clone(), InitialContent::All);
    let mut branch = Selection::for_import(files, InitialContent::All);
    let iterations = 48;
    let rows = [count - 1, count / 2, 0];
    let start = Instant::now();
    for i in 0..iterations {
        let Entry::Folder(folder) = full.visible[rows[i % rows.len()]].0 else { unreachable!() };
        rebuild_after_toggle(&mut full, folder);
        rebuild_after_toggle(&mut full, folder);
    }
    let full_time = start.elapsed();
    let start = Instant::now();
    for i in 0..iterations {
        let row = rows[i % rows.len()];
        let Entry::Folder(folder) = branch.visible[row].0 else { unreachable!() };
        branch.toggle_folder_at(row, folder);
        assert_eq!(branch.visible[row + 1], (Entry::File(row), 1));
        branch.toggle_folder_at(row, folder);
    }
    let branch_time = start.elapsed();
    assert_eq!(full.visible, branch.visible);
    assert_eq!(full.expanded, branch.expanded);
    if large {
        eprintln!("{iterations} folder expand/collapse pairs among {count} folders: full tree {full_time:?}, branch {branch_time:?}");
    }
}

#[test]
fn bulk_edits_of_deep_interleaved_folders_preserve_subtotals_and_file_indices() {
    let large = std::env::var_os("RUSTTORRENT_TEST_LARGE_PICKER").is_some();
    let count = if large { 16_384 } else { 512 };
    let prefix = "Shelf/".repeat(48);
    let files: Vec<_> = (0..count).map(|i| {
        let root = ["Archive", "Archive", "Outside"][i % 3];
        let extension = ["mkv", "txt", "flac", "txt"][i % 4];
        PreviewFile {
            index: 7 + i * 3,
            path: format!("{root}/{prefix}Box {}/Sample {i}.{extension}", i % 17),
            bytes: (i % 37) as u64,
        }
    }).collect();
    let wanted: BTreeSet<_> = files.iter().step_by(3).map(|file| file.index).collect();
    let priorities: BTreeMap<_, _> = files.iter().step_by(5).enumerate().map(|(i, file)| {
        (file.index, [FilePriority::Low, FilePriority::High][i % 2])
    }).collect();
    let mut bulk = Selection::build(files.clone(), false, priorities.clone(), |_, _| wanted.clone());
    let mut one = Selection::build(files, false, priorities, |_, _| wanted);
    let mut expected = vec![FolderTotals::default(); one.tree.folder_count()];
    for (pos, file) in one.files.iter().enumerate() {
        let mut entry = Entry::File(pos);
        while entry != Entry::Folder(0) {
            let parent = one.tree.parent(entry);
            expected[parent].add(FolderTotals::file(file.bytes, one.wanted.contains(&file.index),
                one.priorities.get(&file.index).copied().unwrap_or_default()));
            entry = Entry::Folder(parent);
        }
    }
    assert_eq!(bulk.folders, expected);
    let archive = bulk.tree.children(0)[0];
    let root = Entry::Folder(0);
    let mut single_time = std::time::Duration::ZERO;
    let mut bulk_time = std::time::Duration::ZERO;
    for (subtree, choice) in [
        (archive, Choice::Check(true)), (archive, Choice::Priority(FilePriority::High)),
        (archive, Choice::Check(false)), (root, Choice::Only(MediaKind::Video)),
        (archive, Choice::Priority(FilePriority::Normal)), (root, Choice::Initial),
    ] {
        let start = Instant::now();
        for i in 0..one.tree.files(subtree).len() {
            let pos = one.tree.files(subtree)[i];
            one.edit_one(pos, choice);
        }
        single_time += start.elapsed();
        let start = Instant::now();
        match (subtree, choice) {
            (Entry::Folder(0), _) => bulk.set_scope(choice),
            (_, Choice::Check(checked)) => bulk.set_entry(subtree, checked),
            (_, Choice::Priority(level)) => bulk.set_priority(subtree, level),
            _ => unreachable!(),
        }
        bulk_time += start.elapsed();
        assert_eq!(bulk.folders, one.folders);
        assert_eq!(bulk.folders[0].selected_bytes, bulk.selected_bytes());
        assert_eq!(bulk.wanted, one.wanted);
        assert_eq!(bulk.wanted_revision(), one.wanted_revision());
        assert_eq!(bulk.changed_files(), one.changed_files());
        assert_eq!(bulk.changed_priorities(), one.changed_priorities());
        assert_eq!(bulk.selected_media, one.selected_media);
    }
    if large {
        eprintln!("Six edits, {count} files beneath 48 shared levels: individual edits {single_time:?}, subtree edits {bulk_time:?}");
    }
}
