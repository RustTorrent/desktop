use std::sync::atomic::AtomicU32;

use crate::{
    stream_connect::ConnectionKind,
    torrent_state::{
        live::peer::PeerState,
        peer::LivePeerState,
        utils::{atomic_dec, atomic_inc},
    },
};

gen_stats!(AggregatePeerStatsAtomic AggregatePeerStats, [
    queued u32,
    connecting u32,
    live u32,
    live_tcp u32,
    live_utp u32,
    live_socks u32,
    live_seeders u32,
    live_leechers u32,
    seen u32,
    dead u32,
    not_needed u32,
    steals u32
], [], snapshot_lock: transitions);

impl AggregatePeerStatsAtomic {
    fn counter(&self, state: &PeerState) -> &AtomicU32 {
        match state {
            PeerState::Connecting(_) => &self.connecting,
            PeerState::Live(_) => &self.live,
            PeerState::Queued => &self.queued,
            PeerState::Dead => &self.dead,
            PeerState::NotNeeded => &self.not_needed,
        }
    }

    fn live_kind_counter(&self, l: &LivePeerState) -> &AtomicU32 {
        match l.connection_kind {
            ConnectionKind::Tcp => &self.live_tcp,
            ConnectionKind::Utp => &self.live_utp,
            ConnectionKind::Socks => &self.live_socks,
        }
    }

    fn role(&self, seeder: bool) -> &AtomicU32 {
        if seeder { &self.live_seeders } else { &self.live_leechers }
    }

    fn adjust_state(&self, state: &PeerState, adjust: fn(&AtomicU32) -> u32) {
        if let PeerState::Live(l) = state {
            adjust(self.live_kind_counter(l));
            if let Some(seeder) = l.seeder {
                adjust(self.role(seeder));
            }
        }
        adjust(self.counter(state));
    }

    pub(crate) fn inc(&self, state: &PeerState) {
        let _guard = self.transitions.lock();
        self.adjust_state(state, atomic_inc);
    }

    pub(crate) fn dec(&self, state: &PeerState) {
        let _guard = self.transitions.lock();
        self.adjust_state(state, atomic_dec);
    }

    pub(crate) fn role_changed(&self, previous: Option<bool>, next: Option<bool>) {
        // A sample between these two updates used to invent a peer with unknown
        // availability. Ordinary HAVE messages that keep the same role skip this path.
        let _guard = self.transitions.lock();
        if let Some(seed) = previous {
            atomic_dec(self.role(seed));
        }
        if let Some(seed) = next {
            atomic_inc(self.role(seed));
        }
    }

    pub(crate) fn incdec(&self, old: &PeerState, new: &PeerState) {
        let _guard = self.transitions.lock();
        self.adjust_state(old, atomic_dec);
        self.adjust_state(new, atomic_inc);
    }

    pub fn inc_steals(&self) {
        atomic_inc(&self.steals);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Barrier, atomic::Ordering};

    #[test]
    fn sampling_a_known_peer_during_role_changes_never_loses_or_duplicates_it() {
        let stats = AggregatePeerStatsAtomic::default();
        stats.live.store(1, Ordering::Relaxed);
        stats.role_changed(None, Some(false));
        let start = Barrier::new(2);
        std::thread::scope(|threads| {
            threads.spawn(|| {
                start.wait();
                let mut seeder = false;
                for _ in 0..100_000 {
                    stats.role_changed(Some(seeder), Some(!seeder));
                    seeder = !seeder;
                }
            });
            start.wait();
            for _ in 0..100_000 {
                let snapshot = stats.snapshot();
                assert_eq!(snapshot.live_seeders + snapshot.live_leechers, snapshot.live);
            }
        });
    }
}
