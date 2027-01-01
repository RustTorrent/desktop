use super::*;

fn files(paths: &[&str]) -> Vec<PreviewFile> {
    paths.iter().enumerate().map(|(i, path)| PreviewFile {
        index: i * 17 + 4, path: (*path).to_owned(), bytes: 256,
    }).collect()
}

#[test]
fn looks_past_picture_dimensions_when_matching_a_season_or_episode() {
    let files = files(&[
        r"Videos\Atlas.1920X1080.S01E02.mkv",
        "Subs/Atlas.1920x1080.S01E03.es.srt",
        "Subs/Atlas.1x02.fr.srt",
        "Subs/Atlas.720x576.2x02.es.srt",
        "Subs/Atlas.3840x2160.S01.E02/English.srt",
        "Subs/Other.1920x1080.S01E02.en.srt",
        "Subs/Atlas.1920x1080.E02.vtt",
        "Videos/Atlas.1280x720.S02E02.mkv",
    ]);
    assert_eq!(companions_for_video(&files[..7], 0), [2, 4, 6]);
    assert_eq!(companions_for_video(&files, 0), [2, 4]);
    assert_eq!(companions_for_video(&files, 7), [3]);
    assert_eq!(companions_for_all_videos(&files), [2, 3, 4]);
    assert_batch_matches_individual(&files);
}

#[test]
fn dimensions_never_identify_an_episode_or_override_exact_editions() {
    let files = files(&[
        "Port.1920x1080.Morning.mkv",
        "Port.1920x1080.Night.es.srt",
        "Port.1920x1080.Morning.en.srt",
        "Atlas.1920x1080.S01E123.mkv",
        "Atlas.001x123.srt",
        "Atlas.4294967296x123.srt",
        "Atlas.S4294967296E123.srt",
        "Atlas.1920x1080.S01E123.fr.srt",
        "Atlas.720x576.S01E123.srt",
        "Atlas.720x576.S01E123.mkv",
    ]);
    assert_eq!(companions_for_video(&files, 0), [2]);
    assert_eq!(companions_for_video(&files[..9], 3), [4, 7, 8]);
    assert_eq!(companions_for_video(&files, 3), [7]);
    assert_eq!(companions_for_video(&files, 9), [8]);
    assert_eq!(companions_for_all_videos(&files), [2, 7, 8]);
    assert_batch_matches_individual(&files);
}

#[test]
fn selects_sidecars_in_the_correct_season_but_leaves_shared_names_alone() {
    let files = files(&[
        r"Serie\Temporada 1\Episodio.mkv",
        "Serie/Temporada 2/Episodio.mkv",
        "Serie/Temporada 1/EPISODIO.SRT",
        "Serie/Temporada 1/Subs/Episodio.pt-BR.forced.ASS",
        "Serie/Subtitles/Temporada 2/Episodio.es.VTT",
        "Serie/Subs/Episodio.ssa",
        "Serie/Extra/Episodio.en.srt",
        "Serie/Temporada 1/Interview.srt",
    ]);
    assert_eq!(companions_for_video(&files, 0), [2, 3]);
    assert_eq!(companions_for_video(&files, 1), [4]);
}

#[test]
fn selects_languages_in_episode_folders_and_respects_competing_editions() {
    let mut files = files(&[
        "Videos/Tide.S01E02.Cove.mkv",
        "Videos/Tide.S02E02.Dock.avi",
        "Subs/S01E02/English.SDH.srt",
        "Subtitles/2x02/es-419.forced.srt",
        "Videos/Tide.1x02.es.ssa",
        "Subs/S01E20/English.srt",
        "Subs/Episode 2/en.srt",
        "Videos/Tide.S01E02.Cove.es.srt",
        "Videos/Tide.S01E02.Commentary.mkv",
    ]);
    assert_eq!(companions_for_video(&files[..8], 0), [2, 4, 7]);
    assert_eq!(companions_for_video(&files[..8], 1), [3]);
    assert_eq!(companions_for_video(&files, 0), [7]);
    assert!(companions_for_video(&files, 8).is_empty());
    files[8].path = "Videos/Tide.S01E02.Cove.avi".into();
    assert!(companions_for_video(&files, 0).is_empty());
}

#[test]
fn ignores_unreadable_sidecars_audio_and_empty_or_missing_targets() {
    let mut files = files(&["Mix.mkv", "Mix.flac", "Mix.fr.srt", "Mix.en.vtt", "Mix.ass", "Mix.ssa",
        "Mix.sub", "Mix.srt.url", "Cover.txt"]);
    files[2].bytes = 0;
    files[3].bytes = crate::engine::MAX_SUBTITLE_BYTES + 1;
    files[4].bytes = crate::engine::MAX_SUBTITLE_BYTES;
    assert_eq!(companions_for_video(&files, 0), [4, 5]);
    for pos in [1, 4, 6, 8, 100] {
        assert!(companions_for_video(&files, pos).is_empty());
    }
    files[0].bytes = 0;
    assert!(companions_for_video(&files, 0).is_empty());
}

#[test]
fn opens_one_episode_in_a_large_season_library_with_repeated_names() {
    let mut files = Vec::new();
    for season in 1..=40 {
        for ep in 1..=50 {
            for ext in ["mkv", "es.srt", "en.ass"] {
                files.push(PreviewFile {
                    index: files.len() * 3,
                    path: format!("Season {season}/Episode {ep}.{ext}"),
                    bytes: 1,
                });
            }
        }
    }
    let pos = 4074;
    assert_eq!(companions_for_video(&files, pos), [pos + 1, pos + 2]);
    let expected: Vec<_> = (0..files.len()).filter(|pos| pos % 3 != 0).collect();
    assert_eq!(companions_for_all_videos(&files), expected);
}

#[test]
fn indexed_ownership_agrees_with_comparing_every_video_in_a_mixed_collection() {
    let mut files = Vec::new();
    let mut append = |folder: &str, name: &str| files.push(PreviewFile {
        index: files.len() * 7 + 3,
        path: if folder.is_empty() { name.to_owned() } else { format!("{folder}/{name}") },
        bytes: 1,
    });
    for folder in ["", "Videos", "T1", "T2"] {
        for name in ["Film.mkv", "Film.en.mkv", "Tide.S01E02.mkv", "Tide.S02E02.mkv", "Other.1x02.avi"] {
            append(folder, name);
        }
    }
    for folder in ["", "Videos", "T1", "Subs", "Subs/T2", "Subs/S01E02", "Subs/Tide.S02E02",
        "T1/Subs", "T1/Extras/Subs", "T1/Subtitles/Film", "T2/Subs/Tide.S01E02"] {
        for name in ["Film.srt", "Film.en.srt", "Film.en.SDH.srt", "en.srt", "fr-CA.srt", "Tide.1x02.ass",
            "S01E02.es.srt", "Episode 2.vtt", "Tide.S02E02.srt", "Other.S01E02.ssa"] {
            append(folder, name);
        }
    }
    let video_count = files.iter().take_while(|f| video_file(f)).count();
    let names: Vec<_> = files.iter().map(|f| MediaName::new(&f.path)).collect();
    let series = Series::from_videos(&names[..video_count]);
    let videos: Vec<_> = names[..video_count].iter().map(|name| RankedMedia::new(name, &series)).collect();
    let mut expected = vec![Vec::new(); video_count];
    for (offset, subtitle) in names[video_count..].iter().enumerate() {
        let mut matches: Vec<_> = videos.iter().enumerate()
            .filter_map(|(pos, v)| v.score(subtitle).map(|score| (score, pos))).collect();
        matches.sort_unstable();
        if let Some(&(score, pos)) = matches.first()
            && matches.get(1).is_none_or(|&(second, _)| second > score) {
            expected[pos].push(video_count + offset);
        }
    }
    let mut all: Vec<_> = expected.iter().flatten().copied().collect();
    all.sort_unstable();
    assert_eq!(companions_for_all_videos(&files), all);
    for (pos, expected) in expected.iter().enumerate() {
        assert_eq!(&companions_for_video(&files, pos), expected, "{}", files[pos].path);
    }
}

fn assert_batch_matches_individual(files: &[PreviewFile]) {
    let mut union: Vec<_> = (0..files.len()).flat_map(|pos| companions_for_video(files, pos)).collect();
    union.sort_unstable();
    union.dedup();
    assert_eq!(companions_for_all_videos(files), union);
}

#[test]
fn batch_keeps_preview_order_and_rejects_ambiguous_or_unreadable_companions() {
    let mut files = files(&[
        "Subs/S01E02/English.SDH.srt",
        "Videos/Tide.S01E02.Cove.mkv",
        "Videos/Tide.S01E02.Cove.es.srt",
        "Videos/Tide.S01E02.Dock.avi",
        "Videos/Tide.1x02.ass",
        "Videos/Tide.S01E02.Cove.avi",
        r"Subtitles\Tide.S01E02.Dock\es-419.forced.srt",
        "Videos/Tide.S01E02.Cove.fr.vtt",
        "Videos/Tide.S01E02.Cove.ssa",
        "Videos/Tide.S01E02.Cove.srt.url",
        "Videos/Tide.S01E02.Cove.flac",
    ]);
    files[5].bytes = 0;
    files[7].bytes = 0;
    files[8].bytes = crate::engine::MAX_SUBTITLE_BYTES + 1;
    assert_eq!(companions_for_all_videos(&files), [2, 6]);
    assert_batch_matches_individual(&files);
    files[5].bytes = 1;
    assert_eq!(companions_for_all_videos(&files), [6]);
    files.reverse();
    assert_batch_matches_individual(&files);
    assert_batch_matches_individual(&[]);
    assert_batch_matches_individual(&files[..2]);
}

#[test]
fn batch_can_resolve_a_tie_with_a_better_match_in_another_directory() {
    let files = files(&[
        "Subs/Film.mkv",
        "Subs/Film.avi",
        "Subs/Film.en.srt",
        "Videos/Film.en.mkv",
        "Subs/Subtitles/Film.en.srt",
        "Subs/Subtitles/Film.en.mkv",
    ]);
    assert_eq!(companions_for_all_videos(&files), [2, 4]);
    assert_batch_matches_individual(&files);
}
