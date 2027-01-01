use super::{FileRow, HashSet, Queue};

fn episode(index: usize, path: String) -> FileRow {
    FileRow {
        index,
        path,
        bytes: 100,
        mime: "video/mp4".into(),
        playable: true,
        wanted: true,
        progress_bytes: Some(100),
        priority: Default::default(),
    }
}

fn next_index(queue: &Queue) -> Option<usize> {
    queue.next().map(|pos| queue.items[pos].index)
}

#[test]
fn choosing_a_distant_file_keeps_playing_and_continues_from_that_file_once() {
    let files = (0..2048)
        .map(|n| episode(3000 + 7 * n, format!("Folder {n}/Clip.mp4")))
        .collect::<Vec<_>>();
    let order = (0..files.len()).collect::<Vec<_>>();
    let mut queue = Queue::from_files(8, "series", &files, &order, None).unwrap();
    let chosen = files[2000].index;

    assert!(queue.set_next_file(chosen));
    assert!(!queue.set_next_file(chosen));
    assert!(!queue.set_next_file(files[0].index));
    assert!(!queue.set_next_file(2000)); // A row number is not a torrent file index.
    assert_eq!(queue.current, 0);
    assert_eq!(queue.next_file_choice(), Some(chosen));
    assert_eq!(queue.next(), Some(2000));
    assert_eq!(queue.items[2000].name, "Folder 2000/Clip.mp4");

    queue.select(queue.next().unwrap());
    assert_eq!(queue.items[queue.current].index, chosen);
    assert_eq!(queue.next_file_choice(), None);
    assert_eq!(next_index(&queue), Some(files[2001].index));
    assert!(queue.items.iter().map(|file| file.index).eq(files.iter().map(|file| file.index)));
}

#[test]
fn replacement_cancellation_and_manual_navigation_work_at_the_end_of_the_playlist() {
    let files = [82, 6, 34, 11].map(|index| episode(index, format!("{index}.mp4")));
    let mut queue = Queue::from_files(8, "series", &files, &[1, 3, 0, 2], Some(34)).unwrap();
    assert_eq!(queue.next(), None);
    assert!(queue.set_next_file(11));
    assert!(queue.set_next_file(6));
    assert_eq!(next_index(&queue), Some(6));
    assert!(queue.clear_next_file());
    assert!(!queue.clear_next_file());
    assert_eq!(queue.next(), None);

    assert!(queue.set_next_file(6));
    queue.select(queue.current);
    assert_eq!(next_index(&queue), Some(6));
    queue.select(1); // Explicitly play a different episode while another is up next.
    assert_eq!(queue.items[queue.current].index, 11);
    assert_eq!(queue.next_file_choice(), None);
    assert_eq!(next_index(&queue), Some(82));
}

#[test]
fn selection_edits_remap_by_file_and_reinclusion_does_not_restore_a_cancelled_choice() {
    let files = [81, 4, 29, 16, 53].map(|index| episode(index, format!("{index}/Clip.mp4")));
    let mut queue = Queue::from_files(8, "series", &files, &[1, 0, 4, 3, 2], Some(81)).unwrap();
    assert!(queue.set_next_file(16));
    assert_eq!(queue.next(), Some(3));
    assert!(queue.apply_selection(Some(&HashSet::from([16, 29]))));
    assert!(queue.current_excluded);
    assert_eq!(queue.next(), Some(1));
    assert_eq!(next_index(&queue), Some(16));
    assert!(!queue.set_next_file(53));
    assert_eq!(queue.next_file_choice(), Some(16));

    assert!(queue.apply_selection(Some(&HashSet::from([29]))));
    assert_eq!(queue.next_file_choice(), None);
    assert!(!queue.set_next_file(16));
    assert_eq!(next_index(&queue), Some(29));
    assert!(queue.apply_selection(Some(&HashSet::from([16, 29, 53]))));
    assert_eq!(queue.next_file_choice(), None);
    assert_eq!(next_index(&queue), Some(53));
    assert!(queue.set_next_file(16));
    assert!(queue.select(queue.next().unwrap()));
    assert_eq!(queue.items[queue.current].index, 16);
    assert_eq!(next_index(&queue), Some(29));
    assert!(!queue.items.iter().any(|file| file.index == 81));
}

#[test]
fn manual_jump_after_reindex_and_empty_selection_clear_the_choice() {
    let files = [40, 15, 90, 8].map(|index| episode(index, format!("{index}/Clip.mp4")));
    let mut queue = Queue::from_files(8, "series", &files, &[0, 1, 2, 3], Some(90)).unwrap();
    assert!(queue.set_next_file(8));
    assert!(queue.apply_selection(Some(&HashSet::from([15, 90, 8]))));
    queue.select(0);
    assert_eq!(queue.items[queue.current].index, 15);
    assert_eq!(queue.next_file_choice(), None);
    assert_eq!(next_index(&queue), Some(90));

    assert!(queue.set_next_file(8));
    assert!(queue.apply_selection(Some(&HashSet::new())));
    assert!(queue.current_excluded);
    assert_eq!(queue.next(), None);
    assert_eq!(queue.next_file_choice(), None);
    assert!(queue.apply_selection(None));
    assert_eq!(next_index(&queue), Some(90));
}
