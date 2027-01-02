# RustTorrent changelog

## 0.214.0 — 2027-01-02

### Video playback

- Resume the original video request when the player finishes a short read elsewhere in the file. A peer that can help wakes immediately, even if the original request is still waiting for its first bytes.
- Watch the first gap in the next 512 KiB of a playing video. After two seconds without a reply to a request already sent, another peer can supply the missing blocks. RustTorrent still verifies each piece before playing it.
- If playback resumes and stalls again within 30 seconds, aim to buffer five seconds instead of two and a half. The player measures that interval from the last buffer delivery. Available data, file boundaries and byte limits still apply.

### Crash reports

- Starting in the Windows notification area keeps the most recent unseen report available for up to seven days after the crash, including across a clean exit. Opening speed limits or notifications from the tray still goes to the selected window first.
- Review the report in the library and choose **Send report** or **Cancel**. Closing the prompt also discards it. RustTorrent never sends a report automatically.
- **Settings → Diagnostics → Clear logs…** now explains that it also removes a report awaiting review. **Keep logs** preserves both the history and the report.

### Settings and folders

- Align headings, controls and search results across all eight Settings pages. A clear gap separates highlighted rows from the sidebar. The saved schedule and weekday editor follow the same columns as the speed fields.
- Give folder paths the available width beside their actions. Align the tracker explanation with its checkbox label when sharing a transfer.

[Windows x64 download and installer verification](https://rusttorrent.com/download/) · [Release history](https://rusttorrent.com/releases/#build-0-214-0)

## 0.213.0 — 2027-01-02

### Background updates for Windows x64

- Keep the library open while downloading. Automatic installation waits for 30 continuous seconds of inactivity in the Windows notification area. Restoring the window while waiting stops the countdown. A separate copy cannot silently update the registered installation.
- Check the latest offer again before handing the installer to Windows. Skip superseded packages, keep verified data when the check is offline and remember interrupted installations across launches. A newer version remains eligible.
- Show the running version in the library title. Align the Updates heading, switches and notes. Keep the control for expanding or collapsing release notes below the last visible item.

### Optional crash reports

- Review a detected failure on the next launch. Choose **Send report** to share the displayed fields, or **Cancel** to discard the report. Usage statistics do not grant consent.
- Copy the reference for support. A manual retry uses the same reference to prevent duplicates. Reports expire within 30 days and stay out of backups.

## 0.212.0 — 2027-01-02

### Continue downloading after a peer disconnects on Windows x64

- Keep blocks already written for selected files when a connection closes. The next available peer can supply just the gaps, even if several peers disconnect in succession. This works for ordinary downloads and the [video player](README.md#resume-a-scene-when-a-peer-stops-responding).
- Ask again for blocks that never reached disk. Leave playback, sharing and verified progress on hold for that piece until its checksum passes.
- If a piece assembled from several sources fails verification, request the entire piece from one peer. If that peer disconnects during the retry, the next attempt also starts from scratch.
- Discard the record of an interrupted piece when pausing the torrent or removing the piece from the file selection. Completed, verified pieces retain their usual state.

## 0.211.0 — 2027-01-02

### Resume a partly received piece on Windows x64

- Let a new peer supply the missing blocks when a video stops partway through a piece. Keep the blocks already written, even when they arrived out of order.
- Restart the two-second wait when data arrives. Exclude time spent waiting for a request slot, a local speed limit or a disk write. Sending more requests while one is still waiting does not reset the timer.
- Verify the entire piece before playing or sharing it. If blocks from several sources fail verification, retry the piece from one source without blaming the last sender. [See a two-block example](README.md#resume-a-scene-when-a-peer-stops-responding).

## 0.210.0 — 2027-01-02

### Recover a stalled scene on Windows x64

- When playback needs a piece and the source has sent no blocks for two seconds, let a newly connected peer that offers it take over once. The new peer can help even if this is the only piece it has.
- Start that timer when the request goes out. Time spent waiting for a local speed limit does not count. An accepted block stops the new-peer fallback, even while the disk is busy.
- Ignore replies from the old owner after the switch, including during cancellation. Keep the current position and verify the data before playback continues. [Check which peers can help](README.md#resume-a-scene-when-a-peer-stops-responding).

## 0.209.0 — 2027-01-02

### Start playback with a late index on Windows x64

- While opening an incomplete MP4, M4A, M4B, M4V or MOV, use verified header bytes to find where the media payload ends. Request up to 256 KiB there, capped at 16 torrent pieces, alongside the opening seconds.
- Keep a blocked read ahead of speculative requests. A new seek takes priority, and closing the player removes its hint. Short range requests keep their original boundaries.
- Leave files with an index at the front, complete files and unknown layouts on the normal path. No preferences or file priorities change. [See how playback starts](README.md#start-a-video-with-a-late-index).

## 0.208.0 — 2027-01-02

### Search all files on Windows x64

- Open [Search all files](README.md#find-a-file-across-all-transfers) with **Ctrl+Shift+F** or the file and magnifier button beside the transfer search. Browse the whole library in pages of 100 files, including files you skipped.
- Combine words from folder and file names with several extension filters. For example, `coast *.mkv *.mp4` finds MKV or MP4 files whose paths contain “coast”.
- Use the transfer name, relative folder and size to tell identical filenames apart. Click a result or press **↓** and **Enter** to reveal the file in its original folder in **Files**. Detaching the search preserves the query.
- Search local torrent metadata in the background. Changing the query cancels the previous scan. Looking up a file leaves the transfer’s pause state and selected files unchanged.

## 0.207.1 — 2027-01-02

### Resume sharing after an automatic pause on Windows x64

- Recover a completed [sharing target](README.md#share-ratio-and-automatic-pause) if RustTorrent closes between saving the queue and saving the library. Choosing **Resume** now lets you keep sharing without triggering the same target a second time.
- Preserve the targets of manually paused transfers, including when you restore missing torrent metadata. A transfer you remove and add again keeps its new rule.
- Retry pending pauses when you exit. If RustTorrent cannot save a single **Resume** with no queue configured, the transfer stays paused and you can try again.

## 0.207.0 — 2027-01-02

### Automatic pause for new transfers on Windows x64

- Choose a [default sharing target](README.md#share-ratio-and-automatic-pause) in **Settings → Downloads → Auto pause**. Search Settings for `ratio` to go straight to the selector.
- Review the target in **Add torrent** after opening a torrent file or a magnet link. Change it for this transfer and keep your default for the next one.
- Combine **Add paused** with a sharing target. The target is saved with the new transfer, even when it must wait for disk space or an available slot.
- Existing transfers keep their individual targets when you change the default, reopen a duplicate or recover missing metadata.

## 0.206.0 — 2027-01-02

### Share ratio and automatic pause on Windows x64

- Compare **Received**, **Sent** and **Ratio** in **View → Sort by**. Hover over a transfer to see all three values. Its counters start with this version, survive a restart and clear when you remove the transfer.
- [Set a one-time pause](README.md#share-ratio-and-automatic-pause) in **Speed limits…** for one transfer or a group. Pause when the download finishes or after the completed transfer reaches a share ratio from 0.50 to 5.00. **Resume** lets you share again.
- Keep each transfer’s speed limits when setting a target. **Keep current** preserves individual targets during a group speed change. **Clear limits** resets both speeds and turns off automatic pausing.
- Calculate automatic pauses from exact byte counts even if the displayed ratio rounds up. Keep sharing paused while retrying a failed save.
- Keep drop-down menus above their dialog after switching between a single transfer and a group or reopening an attached editor.
- Open the bell to see why a transfer paused. Update notices link to the public release on GitHub without asking for repository access.

## 0.205.0 — 2027-01-02

### Sharing original files on Windows x64

- [Seed a torrent you just created](README.md#share-original-files) directly from its original folder or file. Choose **Share…** after saving to review the source, size and peer discovery settings. Only **Start sharing** authorizes a connection.
- Verify every piece before looking for peers. RustTorrent reads the originals in place and stops if it detects a change. A torrent already in your library keeps its files and trackers.
- Follow connected peers, upload speed and bytes sent in the creator. The status bar and tray include this traffic in the upload rate. The active speed limit applies.
- Select **Stop sharing**, press **Esc** or close the creator to end the check or upload. The torrent stays out of the library and sharing stays off after a restart.

## 0.204.0 — 2027-01-02

### Torrent creation for Windows x64

- [Create a v1 torrent](README.md#create-a-torrent) from one file or a folder with **Ctrl+N**. Search the list of relative paths and check sizes before saving. Hidden and system items and names beginning with a dot stay out of the torrent.
- Let RustTorrent choose the piece size or set it from 16 KiB to 16 MiB. Add HTTP, HTTPS or UDP trackers, one per line. A private torrent requires a tracker. Recipients can read the full addresses.
- Follow the progress of the local read or cancel it. If the source changes during hashing, choose it again before saving. Creating a `.torrent` leaves the library unchanged and starts no upload.

## 0.203.0 — 2027-01-02

### Session activity for Windows x64

- Open the new traffic panel with **Ctrl+I** or the chart beside the speeds. Detach it to follow your session while using the library.
- Inspect both directions at the same instant over 1, 5 or 15 minutes. Each graph shows its own peak and the current global limit. Gaps mark missing measurements.
- See the active profile, uptime, received and sent payloads and share ratio. Totals include removed transfers and exclude local file checks. The graph and totals clear on exit.

## 0.202.0 — 2027-01-02

### Video playback on Windows x64

- Ask Windows to keep the screen on while a local video plays. Pausing, minimizing the player or closing the video releases the request. A stalled picture gets up to eight seconds for new frames to arrive.
- Leave idle timers alone for music, background transfers and playback on a TV. The Windows power plan stays unchanged.
- Check **Prevent sleep** in **Playback statistics** or turn off **Keep the screen on** in **Settings → Playback**. The setting is on by default and applies to both player windows.

## 0.201.0 — 2027-01-02

### Automatic updates for Windows x64

- Resume an interrupted download in the same session if the server confirms the original file and returns the exact remaining bytes. Verify the complete installer before installation.
- After repeated network failures, check the channel again after 5 minutes, then 15 minutes, then hourly. Respect cancellations and stop on a signature error or a broken range response.
- Restrict the official channel to the versioned RustTorrent release on GitHub and its HTTPS download hosts. Keep temporary download URLs out of error messages.
- Protect unsaved settings, other open editors, playback and pending operations when choosing **Install**. The prepared update remains available while you finish.

### First installation

- Choose **Share usage statistics** separately from **Start RustTorrent with Windows**. Both options are checked by default for new profiles. Clearing the reporting option prevents the first statistics request.
- Change reporting later in **Settings → Diagnostics**. Existing profiles keep their preference on update.

## 0.200.0 — 2027-01-02

### Windows installer

- The [Windows x64 MSI](https://github.com/RustTorrent/desktop/releases/tag/v0.200.0) includes English, Spanish and French. Windows Installer selects the language automatically for setup, updates, repairs and removal. Other languages fall back to English.
- The [build instructions](README.md#build-a-windows-installer) show how to combine the three language packages into one installer.

### Preference recovery

- Saving changes in **Settings** creates [local backups](README.md#preference-backups) for language, library view, playback and updates. At startup, RustTorrent can recover a corrupt file from the same profile and keeps the damaged original.
- Recovery leaves deleted files alone and keeps sensitive options off for the affected settings, including automatic updates, desktop notifications and autoplay.

## 0.199.0 — 2027-01-02

### Windows updates

- RustTorrent now checks [updates.rusttorrent.com/latest.json](https://updates.rusttorrent.com/latest.json) for a new installer. The [previous address](https://rusttorrent.com/updates/latest.json) stays active for 0.198.0. Existing users can upgrade from **Settings → Updates**.
- The Windows x64 installer remains on [GitHub Releases](https://github.com/RustTorrent/desktop/releases/tag/v0.199.0). The updater checks its detached signature. For a manual install, follow the [download and verification steps](README.md#install-on-windows).

### Usage statistics

- New Windows profiles start with usage reporting enabled. Existing profiles keep their previous setting. To opt out, turn off **Settings → Diagnostics → Share usage statistics** and select **Save**.
- The [activity counts](README.md#usage-statistics) cover launches, daily activity and 15-minute intervals in UTC, including time in the tray. The service keeps aggregate counts for 90 days and shows the latest 48 hours in 15-minute intervals.
- Requests contain no profile or device identifier. Cloudflare processes the connection IP address in transit. The RustTorrent metrics service does not store it.

## 0.198.0 — 2027-01-02

First public distribution for **Windows x64**. The per-user MSI includes libVLC 3.0.24 and the playback codecs. The updater verifies a detached signature. The MSI has no Windows publisher certificate. See the [installation and checksum instructions](README.md#install-on-windows).

### Library and transfers

- Open a `.torrent` or paste magnet links, one per line. Review the file selection, priorities, destination and estimated disk space before starting.
- Right-click one transfer to open its download folder or choose files. **Ctrl+Enter** opens the folder directly. **Shift+F10** opens the same menu from the keyboard.
- In **Files**, press **Ctrl+C** to copy relative paths in the order shown. A selected folder takes one line. **Copy names** keeps duplicate filenames, even when they come from different folders.
- In **Advanced options**, copy a transfer’s location, name or info hash. The status bar confirms the type of data without displaying the value. Group copies also show the count. Each new confirmation immediately replaces the previous one.
- Inspect connected peers, tracker reports and missing pieces separately. Edit, reorder or remove trackers and undo changes before saving.

### Playback and Windows

- Start playback during a download. When you seek again while waiting for data, the player prioritizes the latest position. **Playback statistics** shows the read buffer.
- Pick audio tracks and subtitles, adjust their timing and resume an episode from **Continue watching**. Save a scene to return to a particular moment.
- Set a weekly speed schedule or switch profiles temporarily from the notification area. Choose whether to launch at sign-in and keep transfers running after closing the window.
- Use **Settings → Windows** to open Windows default app settings for `.torrent` files and `magnet:` links. Review incidents under **Settings → Diagnostics**.

## Earlier milestones

These milestones trace the work included in the first public package. Earlier version numbers refer to internal builds.

| Version | Change |
| --- | --- |
| 0.197.0 | Added file and folder menus with ordered, relative-path copying. |
| 0.196.0 | Moved folder access and file selection to the first level of the transfer menu. |
| 0.195.0 | Added undo and redo for tracker edits, including a change of primary tracker. |
| 0.193.0 | Prioritized the latest seek when a playback request was still waiting for a piece. |
| 0.190.0 | Preserved the chosen external subtitle file and timing on replay within the same session. |
| 0.186.0 | Protected the surviving copy when a move between drives was interrupted. |
| 0.182.0 | Added a preview of the file count and size before applying a range selection. |
| 0.20.0 | Kept changes made in the library when saving unrelated edits in a separate file selection window. |
