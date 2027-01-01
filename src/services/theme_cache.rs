//! What the public theme addresses answer with, bounded in memory and in connections.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::body::Bytes;
use tokio::sync::Semaphore;
use tokio::time::timeout;
use tracing::Instrument;
use uuid::Uuid;

use crate::storage::DependencyError;

const LIMIT: usize = 64 * 1024 * 1024;
/// What an entry counts at least, so that the map itself stays bounded.
const MIN_ENTRY: usize = 1024;
const WAIT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CacheKey {
    File(Uuid, String),
    Scene(Uuid),
    Page(Uuid, PathBuf),
}

impl CacheKey {
    fn version(&self) -> Uuid {
        match self {
            Self::File(version, _) | Self::Scene(version) | Self::Page(version, _) => *version,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CacheError {
    #[error("busy")]
    Busy,
    #[error("load: {0}")]
    Load(DependencyError),
}

pub enum Loaded {
    /// The answer, and others that are kept with it when there is room.
    Found(Vec<u8>, Vec<(CacheKey, Vec<u8>)>),
    /// Never kept: anybody can name an address that does not exist.
    Missing,
    /// Kept: finding it out again would cost as much.
    Failed,
}

struct Entry {
    /// `None` for a failure.
    body: Option<Arc<[u8]>>,
    order: u64,
}

impl Entry {
    /// Nobody is sending it, so dropping it frees its memory.
    fn is_free(&self) -> bool {
        self.body.as_ref().is_none_or(is_free)
    }
}

fn is_free(body: &Arc<[u8]>) -> bool {
    Arc::strong_count(body) == 1
}

fn cost(body: Option<&Arc<[u8]>>) -> usize {
    body.map_or(0, |body| body.len()).max(MIN_ENTRY)
}

fn share(body: &Option<Arc<[u8]>>) -> Option<Bytes> {
    body.as_ref()
        .map(|body| Bytes::from_owner(Arc::clone(body)))
}

struct Store {
    entries: HashMap<CacheKey, Entry>,
    /// Forgotten while being sent: out of reach, and counted until the last reader is done.
    retired: Vec<Arc<[u8]>>,
    used: usize,
    limit: usize,
    inserted: u64,
    /// Counts the calls to `forget`: a load that one of them overtook is not kept.
    forgotten: u64,
}

impl Store {
    fn get(&self, key: &CacheKey) -> Option<Option<Bytes>> {
        self.entries.get(key).map(|entry| share(&entry.body))
    }

    /// What is now under the key, or `None` when there is no room.
    fn insert(&mut self, key: CacheKey, body: Option<Vec<u8>>) -> Option<Option<Bytes>> {
        // Replacing an entry that is being sent would leave its buffer uncounted.
        if let Some(found) = self.get(&key) {
            return Some(found);
        }
        let body: Option<Arc<[u8]>> = body.map(Arc::from);
        let cost = cost(body.as_ref());
        if !self.make_room(cost) {
            return None;
        }
        let shared = share(&body);
        self.used += cost;
        self.inserted += 1;
        let order = self.inserted;
        self.entries.insert(key, Entry { body, order });
        Some(shared)
    }

    /// Drops the oldest free entries, or nothing when that would not be enough.
    fn make_room(&mut self, needed: usize) -> bool {
        let used = &mut self.used;
        self.retired.retain(|body| {
            let held = !is_free(body);
            if !held {
                *used -= cost(Some(body));
            }
            held
        });
        if self.used + needed <= self.limit {
            return true;
        }
        let mut free: Vec<(u64, usize, &CacheKey)> = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.is_free())
            .map(|(key, entry)| (entry.order, cost(entry.body.as_ref()), key))
            .collect();
        let freeable: usize = free.iter().map(|(_, cost, _)| cost).sum();
        if self.used - freeable + needed > self.limit {
            return false;
        }
        free.sort_unstable_by_key(|(order, ..)| *order);
        let mut left = self.used;
        let oldest: Vec<CacheKey> = free
            .into_iter()
            .take_while(|(_, cost, _)| {
                let full = left + needed > self.limit;
                if full {
                    left -= cost;
                }
                full
            })
            .map(|(.., key)| key.clone())
            .collect();
        for key in oldest {
            self.entries.remove(&key);
        }
        self.used = left;
        true
    }

    fn forget(&mut self, version: Uuid) {
        self.forgotten += 1;
        let keys = self.entries.keys();
        let gone: Vec<CacheKey> = keys.filter(|k| k.version() == version).cloned().collect();
        for key in gone {
            let Some(entry) = self.entries.remove(&key) else {
                continue;
            };
            match entry.body {
                Some(body) if !is_free(&body) => self.retired.push(body),
                body => self.used -= cost(body.as_ref()),
            }
        }
    }
}

fn locked(store: &Mutex<Store>) -> MutexGuard<'_, Store> {
    store.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct ThemeCache {
    store: Arc<Mutex<Store>>,
    /// Files and scenes, whose addresses anybody can make up.
    files: Arc<Semaphore>,
    /// Pages, whose addresses come from the database.
    pages: Arc<Semaphore>,
}

impl Default for ThemeCache {
    fn default() -> Self {
        Self::with_limit(LIMIT)
    }
}

impl ThemeCache {
    fn with_limit(limit: usize) -> Self {
        let store = Store {
            entries: HashMap::new(),
            retired: Vec::new(),
            used: 0,
            limit,
            inserted: 0,
            forgotten: 0,
        };
        Self {
            store: Arc::new(Mutex::new(store)),
            files: Arc::new(Semaphore::new(1)),
            pages: Arc::new(Semaphore::new(1)),
        }
    }

    /// `None` for what is missing or fails.
    pub async fn get_or_load<F, L>(
        &self,
        key: CacheKey,
        load: F,
    ) -> Result<Option<Bytes>, CacheError>
    where
        F: FnOnce() -> L,
        L: Future<Output = Result<Loaded, DependencyError>> + Send + 'static,
    {
        if let Some(found) = locked(&self.store).get(&key) {
            return Ok(found);
        }
        let permits = match key {
            CacheKey::Page(..) => &self.pages,
            CacheKey::File(..) | CacheKey::Scene(_) => &self.files,
        };
        let permit = timeout(WAIT, Arc::clone(permits).acquire_owned()).await;
        // The one that was waited for may have loaded the same.
        if let Some(found) = locked(&self.store).get(&key) {
            return Ok(found);
        }
        let Ok(Ok(permit)) = permit else {
            return Err(CacheError::Busy);
        };
        let store = Arc::clone(&self.store);
        // Read before the load reads the database.
        let (version, seen) = (key.version(), locked(&store).forgotten);
        let load = load();
        // Spawned: a request that goes away must not free the permit while its query still
        // holds a connection.
        let task = async move {
            let _permit = permit;
            let loaded = load.await.map_err(CacheError::Load)?;
            let mut store = locked(&store);
            let answer = match loaded {
                Loaded::Missing => None,
                Loaded::Failed => {
                    store.insert(key, None);
                    None
                }
                Loaded::Found(body, others) => {
                    // Held while the others are stored, so that they cannot push it out.
                    let body = store.insert(key, Some(body)).ok_or(CacheError::Busy)?;
                    for (key, other) in others {
                        store.insert(key, Some(other));
                    }
                    body
                }
            };
            // What was read may be gone by now. Forgetting after the insert keeps what is
            // being sent counted.
            if store.forgotten != seen {
                store.forget(version);
            }
            Ok(answer)
        };
        match timeout(WAIT, tokio::spawn(task.in_current_span())).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => Err(CacheError::Load(DependencyError::Other)),
            // The load goes on, and keeps its permit.
            Err(_) => Err(CacheError::Busy),
        }
    }

    /// Drops what is kept for a version whose address was retired.
    pub fn forget(&self, version: Uuid) {
        locked(&self.store).forget(version);
    }
}

#[cfg(test)]
mod tests {
    use std::future::{pending, ready};
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use axum::body::Bytes;
    use tokio::sync::oneshot;
    use uuid::Uuid;

    use super::{CacheError, CacheKey, Loaded, ThemeCache, locked};
    use crate::storage::DependencyError;

    const KIB: usize = 1024;

    fn file(n: u128) -> CacheKey {
        CacheKey::File(Uuid::from_u128(n), "a.css".to_owned())
    }

    fn found(size: usize) -> Loaded {
        Loaded::Found(vec![0; size], Vec::new())
    }

    async fn get(
        cache: &ThemeCache,
        key: CacheKey,
        loaded: Loaded,
    ) -> Result<Option<Bytes>, CacheError> {
        cache.get_or_load(key, || ready(Ok(loaded))).await
    }

    /// Whether it is answered without loading.
    async fn kept(cache: &ThemeCache, key: CacheKey) -> bool {
        let load = || ready(Err(DependencyError::Other));
        cache.get_or_load(key, load).await.is_ok()
    }

    fn used(cache: &ThemeCache) -> usize {
        locked(&cache.store).used
    }

    #[tokio::test]
    async fn the_oldest_free_entries_leave_and_held_ones_stay_counted() {
        let cache = ThemeCache::with_limit(4 * KIB);
        let held = get(&cache, file(1), found(2 * KIB)).await;
        for n in [2, 3] {
            get(&cache, file(n), found(1)).await.expect("room");
        }
        assert_eq!(used(&cache), 4 * KIB, "a small entry counts 1 KB");

        get(&cache, file(4), found(KIB)).await.expect("room");
        assert!(!kept(&cache, file(2)).await, "the oldest free one left");
        for n in [1, 3, 4] {
            assert!(kept(&cache, file(n)).await, "{n}");
        }

        // Freeing all the others would not be enough, so none leaves.
        let large = get(&cache, file(5), found(3 * KIB)).await;
        assert_eq!(large, Err(CacheError::Busy));
        assert!(kept(&cache, file(3)).await && kept(&cache, file(4)).await);

        drop(held);
        get(&cache, file(5), found(3 * KIB)).await.expect("room");
        assert_eq!(used(&cache), 4 * KIB);
        assert!(!kept(&cache, file(1)).await);
    }

    #[tokio::test]
    async fn failures_are_kept_and_what_is_missing_is_not() {
        let cache = ThemeCache::with_limit(4 * KIB);
        assert_eq!(get(&cache, file(1), Loaded::Failed).await, Ok(None));
        assert_eq!(get(&cache, file(2), Loaded::Missing).await, Ok(None));
        assert!(kept(&cache, file(1)).await);
        assert!(!kept(&cache, file(2)).await, "nor an error of the database");
        assert!(!kept(&cache, file(2)).await);
        assert_eq!(used(&cache), KIB);
    }

    #[tokio::test]
    async fn a_forgotten_version_is_out_of_reach_and_counted_while_it_is_sent() {
        let cache = ThemeCache::with_limit(4 * KIB);
        let sent = get(&cache, file(1), found(2 * KIB)).await;
        get(&cache, CacheKey::Scene(Uuid::from_u128(1)), found(1))
            .await
            .expect("room");
        get(&cache, file(2), found(1)).await.expect("room");

        cache.forget(Uuid::from_u128(1));
        assert!(!kept(&cache, file(1)).await);
        assert!(!kept(&cache, CacheKey::Scene(Uuid::from_u128(1))).await);
        assert!(kept(&cache, file(2)).await);
        assert_eq!(used(&cache), 3 * KIB);

        let large = get(&cache, file(3), found(3 * KIB)).await;
        assert_eq!(large, Err(CacheError::Busy));
        drop(sent);
        get(&cache, file(3), found(3 * KIB)).await.expect("room");
        assert_eq!(used(&cache), 4 * KIB);
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_that_goes_away_leaves_the_permit_with_its_load() {
        let cache = Arc::new(ThemeCache::default());
        let (release, blocked) = oneshot::channel::<()>();
        let (started, running) = oneshot::channel::<()>();
        let first = {
            let cache = Arc::clone(&cache);
            tokio::spawn(async move {
                let load = async move {
                    started.send(()).expect("started");
                    blocked.await.expect("released");
                    Ok(found(1))
                };
                cache.get_or_load(file(1), || load).await
            })
        };
        running.await.expect("running");
        first.abort();
        assert!(first.await.expect_err("aborted").is_cancelled());

        let other = get(&cache, file(2), found(1)).await;
        assert_eq!(other, Err(CacheError::Busy), "still one load");

        // A page has a permit of its own, and may bring its style and scene with it.
        let page = CacheKey::Page(Uuid::from_u128(3), PathBuf::from("shell"));
        let others = vec![
            (file(3), vec![1]),
            (CacheKey::Scene(Uuid::from_u128(3)), vec![2]),
        ];
        get(&cache, page, Loaded::Found(vec![0], others))
            .await
            .expect("page");
        assert!(kept(&cache, file(3)).await);
        assert!(kept(&cache, CacheKey::Scene(Uuid::from_u128(3))).await);

        release.send(()).expect("release");
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(kept(&cache, file(1)).await, "the load stored what it read");
        get(&cache, file(2), found(1))
            .await
            .expect("the permit is back");
    }

    #[tokio::test]
    async fn a_load_that_a_forget_overtook_is_sent_and_not_kept() {
        let cache = Arc::new(ThemeCache::with_limit(4 * KIB));
        let (release, blocked) = oneshot::channel::<()>();
        let (started, running) = oneshot::channel::<()>();
        let slow = {
            let cache = Arc::clone(&cache);
            tokio::spawn(async move {
                let load = async move {
                    started.send(()).expect("started");
                    blocked.await.expect("released");
                    Ok(found(1))
                };
                cache.get_or_load(file(1), || load).await
            })
        };
        running.await.expect("running");
        cache.forget(Uuid::from_u128(1));
        release.send(()).expect("release");
        let sent = slow.await.expect("joined").expect("answered");
        assert!(sent.is_some());
        assert!(!kept(&cache, file(1)).await);
        assert_eq!(used(&cache), KIB, "counted while it is sent");
    }

    #[tokio::test(start_paused = true)]
    async fn a_load_that_hangs_answers_busy_in_time() {
        let cache = ThemeCache::default();
        let started = tokio::time::Instant::now();
        let hung = cache.get_or_load(file(1), pending).await;
        assert_eq!(hung, Err(CacheError::Busy));
        assert_eq!(started.elapsed(), Duration::from_secs(2));
    }
}
