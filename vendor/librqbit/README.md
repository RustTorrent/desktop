# librqbit 9.1.0

The Rust sources and test fixtures come from the Apache-2.0 release of [librqbit 9.1.0](https://crates.io/crates/librqbit/9.1.0), upstream commit `4309d38769ef93f6ee4f01a1ab147009a197fa8f`. RustTorrent ships its own desktop interface and omits the upstream optional web frontend. The original crate archive has SHA-256 `4e35a06e481e854f69141928d067406397b3ad7a47bfdc095bc31325f44f5d13`.

RustTorrent adds editable tracker lists to `Session`. The session persists the ordered list before notifying the running torrent, starts monitors for added addresses and drops removed monitors. Existing peer connections, file storage and readers survive an edit. Private swarms contact only the first tracker in their list. Old JSON sessions recover tracker order from the original metadata. `ManagedTorrentShared::output_folder` exposes the configured directory to the storage factory.

The initial disk check also honors a pause or resume requested while verification was running, including resuming a session originally restored in the paused state.

The session confirms removal in the JSON store before releasing its live torrent handle. A failed commit leaves both copies of the entry available for retry.

The desktop peer inspector distinguishes peers awaiting their first piece inventory from peers advertising a partial or complete torrent. Each tracker retains its latest announce counts and receipt time independently. Announced bytes left use the entire torrent size when the user has selected only some files.

The global transfer limiter allows a full protocol block to pass at low rates. Later blocks wait for their byte budget. The desktop client can update either limit while transfers are running.
