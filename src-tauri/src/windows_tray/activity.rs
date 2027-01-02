use crate::{engine::TorrentRow, i18n::tr, library_ui::bytes};

// Only totals cross the boundary to the notification area. There is no
// transfer identifier, filename, tracker or raw error in this type.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Activity {
    download: u64,
    upload: u64,
    active: usize,
    queued: usize,
    paused: usize,
    complete: usize,
    errors: usize,
}

impl Activity {
    // The library also lists unavailable torrents that have no live handle.
    pub(crate) fn include_missing(&mut self, count: usize) {
        self.errors += count;
    }

    pub(crate) fn record(&mut self, row: &TorrentRow) {
        self.download = self.download.saturating_add(row.download_bps);
        self.upload = self.upload.saturating_add(row.upload_bps);
        // The library keeps a paused or queued transfer in its own filter
        // while the user verifies the local files.
        if row.error.is_some() {
            self.errors += 1;
            return;
        }
        match row.transfer_state() {
            "downloading" | "checking" => self.active += 1,
            "queued" => self.queued += 1,
            "paused" => self.paused += 1,
            "complete" => self.complete += 1,
            "error" => self.errors += 1,
            _ => {}
        }
    }

    pub(crate) fn with_seed_rate(mut self, bytes_per_second: u64) -> Self {
        self.upload = self.upload.saturating_add(bytes_per_second);
        self
    }

    pub(crate) fn tip(self) -> [u16; 128] {
        let mut tip = String::from("RustTorrent");
        if self.active > 0 || self.download > 0 || self.upload > 0 {
            tip.push_str(&format!("\n{} {}/s · {} {}/s",
                tr("Bajada"), bytes(self.download), tr("Subida"), bytes(self.upload)));
        }
        // Windows reserves the final WCHAR for the terminator. With very
        // large counts, omit a whole trailing statistic before cutting a label.
        for line in [
            &[("En curso", self.active), ("En cola", self.queued), ("En pausa", self.paused)][..],
            &[("Con errores", self.errors), ("Completadas", self.complete)][..],
        ] {
            let mut separator = "\n";
            for &(label, count) in line {
                if count == 0 { continue; }
                let field = format!("{separator}{} {count}", tr(label));
                if tip.encode_utf16().count() + field.encode_utf16().count() < 128 {
                    tip.push_str(&field);
                    separator = " · ";
                }
            }
        }
        super::shell_text(&tip)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(activity: Activity) -> String {
        let buf = activity.tip();
        let end = buf.iter().position(|c| *c == 0).unwrap();
        String::from_utf16(&buf[..end]).unwrap()
    }

    #[test]
    fn empty_and_idle_libraries_need_no_speed_line() {
        assert_eq!(text(Activity::default()), "RustTorrent");
        let idle = Activity { paused: 2, complete: 3, ..Default::default() };
        assert_eq!(text(idle), format!("RustTorrent\n{} 2\n{} 3", tr("En pausa"), tr("Completadas")));
        let sharing = Activity { upload: 1536, ..idle };
        assert!(text(sharing).contains(&format!("{} {}/s", tr("Subida"), bytes(1536))));
    }

    #[test]
    fn source_upload_is_added_once_without_inventing_a_download() {
        let idle = Activity::default();
        let library = Activity { upload: 512, ..idle };
        assert_eq!(library.with_seed_rate(1024), Activity { upload: 1536, ..idle });
        assert_eq!(library.with_seed_rate(u64::MAX).upload, u64::MAX);
        assert_eq!(library.with_seed_rate(0).upload, 512);
    }

    #[test]
    fn extreme_rates_and_counts_leave_only_whole_fields_in_the_shell_buffer() {
        let activity = Activity {
            download: u64::MAX, upload: u64::MAX, active: usize::MAX, queued: usize::MAX,
            paused: usize::MAX, complete: usize::MAX, errors: usize::MAX,
        };
        let tip = text(activity);
        assert!(tip.ends_with(&usize::MAX.to_string()), "{tip}");
        assert!(tip.contains(&format!("{} {}", tr("En curso"), usize::MAX)));
        assert!(tip.encode_utf16().count() < 128);
    }
}
