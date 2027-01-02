# Live Torrent State Architecture

This document describes the shared state used during live torrent downloading and the invariants that are maintained.

## Key Data Structures

### 1. `PieceTracker` (in `piece_tracker.rs`)

`PieceTracker` lives in `TorrentStateLocked` and holds each reservation until the hash check finishes.

```rust
pub struct PieceTracker {
    chunks: ChunkTracker,
    active: HashMap<ValidPieceIndex, ActivePiece>,
    interrupted: HashMap<ValidPieceIndex, Instant>,
    single_source: HashSet<ValidPieceIndex>,
}

enum ActivePiece {
    Downloading(InflightPiece),
    Verifying { mixed: bool },
}

pub struct InflightPiece {
    pub peer: PeerHandle,     // Which peer "owns" this piece
    pub started: Instant,     // When this owner reserved the piece
    progress: Mutex<BlockProgress>, // Sent requests, accepted replies and pending writes
    previous: PreviousOwner, // Initial, displaced peer, or disconnected
    inherited_start: Option<Instant>, // Start of a piece assembled from several peers
}
```

Key methods that maintain invariants:
- `acquire_piece()` - Reserve from queue or steal from slow peer
- `begin_verification()` - Transfer ownership from the peer to the hash check
- `finish_verification()` - Publish verified data or release the piece for retry
- `release_pieces_owned_by()` - Release all pieces owned by a dead peer

### 2. `ChunkTracker` (in `chunk_tracker.rs`)

Tracks piece/chunk download progress. Wrapped by `PieceTracker`.

| Field | Type | Description |
|-------|------|-------------|
| `have` | `BitVec` | Pieces fully downloaded and verified |
| `queue_pieces` | `BitVec` | Pieces needed but not currently being downloaded |
| `chunk_status` | `BitVec` | Per-chunk completion status |

### 3. `inflight_requests` (in `LivePeerState`)

```rust
HashSet<ChunkInfo>  // aka InflightRequest

struct ChunkInfo {
    piece_index: ValidPieceIndex,
    chunk_index: u32,
    offset: u32,
    size: u32,
}
```

Per-peer tracking of which chunks have been requested from this peer. Used for:
- Knowing which chunks to expect from peer
- Detecting unexpected data ("peer sent us a piece we did not ask")
- Cleanup when peer dies

## Piece State Invariant

A piece is in exactly ONE of these states:

```
have[piece] = true                    → COMPLETED (verified)
active[piece] = Downloading(owner)    → IN_FLIGHT (being downloaded)
active[piece] = Verifying             → VERIFYING (hash check in progress)
queue_pieces[piece] = true            → QUEUED (needed, waiting)
none of the above                     → NOT_NEEDED (deprioritized)
```

These are **disjoint** - a piece is never in multiple states simultaneously. This invariant is maintained by `PieceTracker` methods.

### Chunk-Piece Consistency

If `inflight_requests` contains chunks for piece P, then:
- `active[P]` should contain `Downloading` with this peer's address
- OR the piece was just stolen (transient state during steal)

## State Transitions

### Normal Download Flow

```
QUEUED → IN_FLIGHT → VERIFYING → COMPLETED
```

1. `PieceTracker::acquire_piece()`:
   - Finds a pending stream read, queued piece or slow download
   - Calls `chunks.reserve_needed_piece(p)` → clears `queue_pieces[p] = false`
   - Sets `active[p] = Downloading(InflightPiece { peer, started: now, .. })`
   - Returns `AcquireResult::Reserved(p)` or `AcquireResult::Stolen { piece, from_peer }`

2. Chunk requesting:
   - Skip blocks marked in `chunk_status` before charging either limiter. Check ownership and the block again before inserting into `inflight_requests`.
   - Send Request message to peer

3. Data arrival (`on_incoming_piece`):
   - Remove chunk from `inflight_requests`
   - Record the accepted reply before waiting for disk access. Mark the chunk complete in `chunk_status` after writing it.
   - If all chunks done → verify hash

4. Piece completion
   - Call `begin_verification` under the same torrent write lock that marked the last chunk.
   - Drop both the torrent guard and the per-piece guard before reading the bytes from storage.
   - During this read, `get_inflight` returns no peer. Late writes, stream requests, peer cleanup and stealing all skip this piece.
   - Under the torrent write lock, `finish_verification` removes the reservation. A successful check publishes `have[p]`, the torrent totals and each affected file's byte count together. An immediate pause preserves all three before storage callbacks run.

Changing the selected files preserves active downloads and pending checks. Reselecting a file leaves received chunks intact.

### Piece Stealing Flow

```
IN_FLIGHT (peer A) → IN_FLIGHT (peer B)
```

`PieceTracker::acquire_piece()` with steal logic:
1. Finds a `Downloading` entry using the thresholds below. The candidate must advertise the piece.
2. Checks that the piece is free for writing
3. Records the previous peer and resets the reservation time, request clock and progress flag. A reply can arrive before cancellation reaches the old peer. The receiver checks ownership while holding the torrent read lock before counting any bytes.
4. Returns `AcquireResult::Stolen { piece, from_peer }`

Caller then:
5. Calls `peers.on_steal(from_peer, to_peer, piece)`:
   - Sends Cancel messages to victim peer
   - Removes chunks from victim's `inflight_requests`
6. Stealer requests chunks:
   - Inserts into own `inflight_requests`
   - Sends Request messages

The reservation stays in `active` throughout the handover.

### Peer Death Flow

```
IN_FLIGHT → QUEUED or NOT_NEEDED (for pieces owned by dead peer)
```

1. `on_peer_died()`:
   - Takes `LivePeerState` (consumes it)
   - Calls `PieceTracker::release_pieces_owned_by(peer_addr)`

2. `release_pieces_owned_by()`:
   - Removes `Downloading` entries owned by the disconnected peer
   - Requeues each selected piece and leaves pending hash checks alone.
   - Preserves the start time of an interrupted download only when it has written blocks and can accept more than one source. Clears the block map for deselected pieces and single-source retries.
   - Reports both released pieces and changes to retry eligibility. If the displaced source goes offline, wake idle peers even if the source owned no pieces. A new helper can take over once the current owner has stopped responding for the full interval.

3. The next reservation consumes the saved time and starts with a fresh request timer. It skips written blocks and counts the result as a mixed piece. Only a successful hash check makes the data available. An interrupted piece loses this state when deselected or on pause. There is no partial-piece record in the persisted resume data.

### Checksum Failure or Storage Read Error

```
VERIFYING → QUEUED or NOT_NEEDED
```

1. `finish_verification` removes the pending check, clears the chunk flags and requeues the piece if selected.
2. Notify waiting peers before reporting the hash mismatch or returning the original storage error.

### Pause Flow

```
IN_FLIGHT or VERIFYING → QUEUED or NOT_NEEDED
```

`pause()` takes the tracker from the live state. `PieceTracker::into_chunks()` clears incomplete or unverified chunks, requeues selected pieces and returns the `ChunkTracker` for resume. A hash result from the old live state can no longer reach the tracker.

## Architectural Notes

### State Encapsulation

Piece state is coordinated by `PieceTracker`:
- `ChunkTracker`: `have`, `queue_pieces`, `chunk_status` (wrapped)
- `PieceTracker`: `active` (owned)
- `LivePeerState`: `inflight_requests` (per-peer, separate)

`PieceTracker` methods ensure atomic state transitions that maintain invariants. Direct access to `ChunkTracker` is read-only via `chunks()`.

### Lock Ordering

To avoid deadlocks, locks must be acquired in a consistent order:

1. `peers` lock (via `with_live_mut` / `with_peer_mut`) - DashMap per-peer locks
2. `TorrentStateLive` lock (via `lock_write` / `lock_read`) - global torrent state

**Critical Rule: Never access other peers while holding a peer lock.**

The `peers` field is a `DashMap<PeerHandle, Peer>` which uses sharded locking. When you hold
a lock on one peer's shard via `with_live_mut` or `with_peer_mut`, you must NOT:
- Call `with_peer`, `with_live_mut`, `with_peer_mut` on a different peer
- Iterate over the peers DashMap
- Call any method that internally accesses other peers (e.g., `on_steal`)

This is because:
1. Thread A holds write lock on shard S1 (peer X)
2. Thread A tries to access peer Y which is in shard S2
3. Thread B holds/waits for shard S2 and wants shard S1
4. Deadlock!

**Example of what NOT to do:**
```rust
// BAD - accessing other peers inside with_live_mut
self.peers.with_live_mut(self.addr, "example", |live| {
    // ... do something ...
    self.peers.on_steal(other_peer, self.addr, piece);  // DEADLOCK RISK!
});
```

**Correct pattern:**
```rust
// GOOD - collect info inside closure, process outside
let steal_info = self.peers.with_live_mut(self.addr, "example", |live| {
    // ... return data needed for on_steal ...
    Some((other_peer, piece))
});
if let Some((from_peer, piece)) = steal_info {
    self.peers.on_steal(from_peer, self.addr, piece);  // Safe - no peer lock held
}
```

Care must be taken when modifying state transition logic to maintain this ordering.

### Acquire Strategy

`PieceTracker::acquire_piece()` checks candidates in this order.

1. Reserve a free piece that a current stream is waiting to read. Each local player gives this priority to the newest open HTTP range on its own URL. Closing that range restores its predecessor. Independent readers retain their priority.
2. If every available read already has an owner, check those waiting pieces for a slow download. A peer with a measured average can take over another peer's piece after ten times its own average and at least 450 ms. The requesting peer must have the piece and the write lock must be available. Hash checks retain ownership.
3. Serve the blocked piece of an older open range before speculative work. Only current streams get round-robin read-ahead. A range draining a released buffer withdraws its blocked read until its next poll.
4. Check all downloads for a takeover at the ordinary ten-times threshold.
5. Check queued pieces of the upcoming file, then the regular file priorities.
6. Try taking over a download at the three-times threshold. A blocked read retains the 450 ms minimum here.

A player that has read verified bytes can also request help with the first unverified piece in its next 512 KiB. Limit this window to the current file range. Blocked readers take precedence. A seek, a superseded request or a read cancelled while draining the buffer cannot keep the old window active. At this first gap even a measured helper observes the two-second network timeout. The generic slow-peer pass skips that gap. A verifier can expose a later stalled gap in a short range without moving the far edge, so wake helpers on that transition too.

When the most recent HTTP range closes, publish the remaining range ID before waking peer requesters. A decoder may return to a blocked GET after a short probe without reading another byte. The existing wait then has no new piece event to wake an idle peer. Use the restored stream's weak scheduler reference and release the activity lock before notifying. Closing an older range, cancelling a transfer or clearing all ranges should be silent.

An idle peer without a sample can take over a blocked read once, after two seconds without progress on a sent request. The writer reports every successful request, including one that starts at a nonzero offset. Extra pipelined requests leave the timer alone. An accepted block disarms it before waiting for disk. After the write, restart it only if requests remain unanswered. If the next request waits behind a local speed limit, the timer stays off until dispatch. A reply can precede the writer callback, so the outstanding count is signed.

The torrent lock protects ownership. A reservation's progress mutex only covers short reader and writer callbacks inside that lock. No guard crosses an await. A pending write prevents any handoff, including before the storage semaphore grants access. Once progress starts, both the measured and end-of-queue paths respect the same minimum interval.

On a handoff, use the written chunk bitmap to skip saved blocks. These bytes are unavailable to readers and uploads until the full hash matches. Preserve total piece time across sources and omit the mixed result from the final peer's full-piece speed samples. If verification fails, clear all blocks and require one source per attempt until a clean result. Switching sources during this retry discards the partial copy. Only an invalid piece sent entirely by one peer can be attributed to that peer.

A new blocked reader wakes idle peers. A candidate that has the piece sleeps until its earliest eligible retry or the ordinary five-second check, whichever comes first. Availability changes can wake it sooner. An unsent first request gets another check without assuming any network delay.

The early check looks up only the requested pieces. It leaves queued work and partial chunks intact. The caller sends cancellations after releasing the peer and torrent locks.

A requester may wake up with a stale reservation after waiting for a slot or a rate limit. Check the owner before charging either limit. At dispatch, hold the peer lock followed by the torrent read lock until the request enters the writer queue. This keeps each cancellation behind the request it stops. Release both locks before awaiting more work.
