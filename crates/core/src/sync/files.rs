//! Fill the local file cache.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::sync::{broadcast, watch};
use tokio::time::Instant;

use crate::api::Client;
use crate::store::{files as file_store, Store};
use crate::sync::live::{Bus, Change};
use crate::{files, Result};

/// Batching window for live file downloads triggered by incoming messages.
pub const LIVE_FILES_DEBOUNCE: Duration = Duration::from_secs(1);

/// Token bucket: up to `capacity` requests at once, then one per `refill`.
/// Like a person opening a few files in a row, never a flood.
pub struct TokenBucket {
    capacity: f64,
    refill: Duration,
    tokens: f64,
    last: Instant,
}

impl TokenBucket {
    pub fn new(capacity: u32, refill: Duration) -> Self {
        Self {
            capacity: f64::from(capacity),
            refill,
            tokens: f64::from(capacity),
            last: Instant::now(),
        }
    }

    /// Downloads: bursts of 4, then 2 per second (120/minute at most).
    pub fn for_files() -> Self {
        Self::new(4, Duration::from_millis(500))
    }

    pub async fn acquire(&mut self) {
        let now = Instant::now();
        if !self.refill.is_zero() {
            let gained = now.duration_since(self.last).as_secs_f64() / self.refill.as_secs_f64();
            self.tokens = (self.tokens + gained).min(self.capacity);
        } else {
            self.tokens = self.capacity;
        }
        self.last = now;
        if self.tokens < 1.0 {
            let wait = self.refill.mul_f64(1.0 - self.tokens);
            tokio::time::sleep(wait).await;
            self.tokens = 1.0;
            self.last = Instant::now();
        }
        self.tokens -= 1.0;
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct FileStats {
    pub downloaded: usize,
    pub cached: usize,
    pub failed: usize,
    /// Preview images fetched (PDF first pages, video frames).
    pub previews: usize,
}

/// Downloads one file or preview, recording cache paths or failures in SQLite.
/// Returns `true` when bytes were newly fetched or the stored path changed.
#[allow(clippy::too_many_arguments)]
async fn fetch_one(
    client: &Client,
    store: &Store,
    cache_dir: &Path,
    max_size: Option<i64>,
    bucket: &mut TokenBucket,
    retrying: &HashSet<(String, bool)>,
    f: &file_store::PendingDownload,
    preview: bool,
    stats: &mut FileStats,
) -> Result<bool> {
    let target = if preview {
        files::preview_path(cache_dir, &f.id)
    } else {
        files::cache_path(cache_dir, &f.id, f.name.as_deref())
    };
    if !target.is_file() {
        bucket.acquire().await;
    }
    let result = if preview {
        files::fetch_preview(client, cache_dir, f, max_size).await
    } else {
        files::fetch_bounded(client, cache_dir, f, max_size).await
    };
    match result {
        Ok((path, fresh)) => {
            match (fresh, preview) {
                (true, true) => stats.previews += 1,
                (true, false) => stats.downloaded += 1,
                (false, false) => stats.cached += 1,
                (false, true) => {}
            }
            let path = path.to_string_lossy().into_owned();
            let path_changed = f.local_path.as_deref() != Some(path.as_str());
            if fresh || path_changed || retrying.contains(&(f.id.clone(), preview)) {
                let id = f.id.clone();
                store
                    .call(move |c| {
                        if preview {
                            file_store::set_preview_path(c, &id, &path)
                        } else {
                            file_store::set_local_path(c, &id, &path)
                        }
                    })
                    .await?;
            }
            Ok(fresh || path_changed)
        }
        Err(e) if e.is_auth_error() => Err(e),
        Err(e) => {
            stats.failed += 1;
            let id = f.id.clone();
            let permanent = files::permanent_file_failure(&e);
            store
                .call(move |c| file_store::record_failure(c, &id, preview, permanent))
                .await?;
            tracing::warn!(file = %f.id, preview, error = %e, "file download failed");
            Ok(false)
        }
    }
}

/// Downloads every Slack-hosted, visible file up to `max_size` bytes that is
/// not in the cache yet, then the previews Slack rendered for files (always
/// small), one at a time and paced by [`TokenBucket::for_files`]. One failure
/// does not stop the rest, except an expired session. `progress(done, total)`
/// is called after each item.
pub async fn download_files(
    client: &Client,
    store: &Store,
    cache_dir: &Path,
    max_size: Option<i64>,
    mut progress: impl FnMut(usize, usize),
) -> Result<FileStats> {
    files::prepare_cache(cache_dir)?;
    if max_size == Some(0) {
        return Ok(FileStats::default());
    }
    let (files_list, previews, retrying) = store
        .read(move |c| {
            Ok((
                file_store::downloadable(c, max_size)?,
                file_store::previews_to_fetch(c)?,
                file_store::retrying(c)?,
            ))
        })
        .await?;
    let items = files_list
        .into_iter()
        .map(|f| (f, false))
        .chain(previews.into_iter().map(|f| (f, true)));
    let total = items.size_hint().0;
    let mut stats = FileStats::default();
    let mut bucket = TokenBucket::for_files();
    for (i, (f, preview)) in items.enumerate() {
        fetch_one(
            client,
            store,
            cache_dir,
            max_size,
            &mut bucket,
            &retrying,
            &f,
            preview,
            &mut stats,
        )
        .await?;
        progress(i + 1, total);
    }
    Ok(stats)
}

/// Downloads eligible files and previews attached to `keys` (`(conversation_id, ts)`),
/// paced by `bucket`. Returns download stats and the deduplicated message keys whose
/// cached file or preview path actually changed.
pub async fn download_files_for_messages(
    client: &Client,
    store: &Store,
    cache_dir: &Path,
    max_size: Option<i64>,
    keys: &[(String, String)],
    bucket: &mut TokenBucket,
) -> Result<(FileStats, Vec<(String, String)>)> {
    if keys.is_empty() || max_size == Some(0) {
        return Ok((FileStats::default(), Vec::new()));
    }
    let owned_keys = keys.to_vec();
    let (files_list, previews, retrying) = store
        .read(move |c| {
            let files_list = file_store::downloadable_for_messages(c, &owned_keys, max_size)?;
            let previews = file_store::previews_to_fetch_for_messages(c, &owned_keys)?;
            let retrying = if files_list.is_empty() && previews.is_empty() {
                HashSet::new()
            } else {
                file_store::retrying(c)?
            };
            Ok((files_list, previews, retrying))
        })
        .await?;
    if files_list.is_empty() && previews.is_empty() {
        return Ok((FileStats::default(), Vec::new()));
    }
    files::prepare_cache(cache_dir)?;

    struct GroupedItem {
        file: file_store::PendingDownload,
        preview: bool,
        owners: Vec<(String, String)>,
    }
    let mut grouped: Vec<GroupedItem> = Vec::new();
    let mut index: HashMap<(String, bool), usize> = HashMap::new();
    for (preview, list) in [(false, files_list), (true, previews)] {
        for (conv, ts, file) in list {
            let key = (file.id.clone(), preview);
            if let Some(&pos) = index.get(&key) {
                grouped[pos].owners.push((conv, ts));
            } else {
                index.insert(key, grouped.len());
                grouped.push(GroupedItem {
                    file,
                    preview,
                    owners: vec![(conv, ts)],
                });
            }
        }
    }

    let mut stats = FileStats::default();
    let mut changed = BTreeSet::new();
    for item in grouped {
        if fetch_one(
            client,
            store,
            cache_dir,
            max_size,
            bucket,
            &retrying,
            &item.file,
            item.preview,
            &mut stats,
        )
        .await?
        {
            changed.extend(item.owners);
        }
    }
    Ok((stats, changed.into_iter().collect()))
}

/// Watches `events` for `Change::Message` updates, batches them over `debounce`,
/// downloads newly arrived eligible files and previews, and re-emits
/// `Change::Message` only for messages whose cache paths changed.
///
/// Stops on `shutdown`, bus closure, or an auth error (the follow loop handles
/// auth recovery separately).
pub async fn fetch_live_files<F>(
    client: &Client,
    store: &Store,
    bus: &Bus,
    mut events: broadcast::Receiver<Change>,
    debounce: Duration,
    mut files_config: F,
    mut shutdown: watch::Receiver<bool>,
) where
    F: FnMut() -> Option<(PathBuf, Option<i64>)>,
{
    let mut bucket = TokenBucket::for_files();
    let mut pending: BTreeSet<(String, String)> = BTreeSet::new();
    let timer = tokio::time::sleep(Duration::ZERO);
    tokio::pin!(timer);
    let mut armed = false;

    loop {
        if *shutdown.borrow() {
            return;
        }
        tokio::select! {
            biased;
            _ = wait_shutdown(&mut shutdown) => return,
            _ = &mut timer, if armed => {
                armed = false;
                let batch: Vec<_> = std::mem::take(&mut pending).into_iter().collect();
                if batch.is_empty() {
                    continue;
                }
                let Some((cache_dir, max_size)) = files_config() else {
                    continue;
                };
                if max_size == Some(0) {
                    continue;
                }
                let outcome = tokio::select! {
                    biased;
                    _ = wait_shutdown(&mut shutdown) => return,
                    res = download_files_for_messages(
                        client,
                        store,
                        &cache_dir,
                        max_size,
                        &batch,
                        &mut bucket,
                    ) => res,
                };
                match outcome {
                    Ok((_, changed)) => {
                        for (conversation_id, ts) in changed {
                            let _ = bus.send(Change::Message { conversation_id, ts });
                        }
                    }
                    Err(e) if e.is_auth_error() => {
                        tracing::warn!(error = %e, "live file fetcher stopped on auth error");
                        return;
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "live file download failed");
                    }
                }
            }
            msg = events.recv() => {
                match msg {
                    Ok(Change::Message { conversation_id, ts }) => {
                        pending.insert((conversation_id, ts));
                        if !armed {
                            timer.as_mut().reset(Instant::now() + debounce);
                            armed = true;
                        }
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::debug!(skipped, "live file fetcher lagged behind bus");
                    }
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        }
    }
}

async fn wait_shutdown(shutdown: &mut watch::Receiver<bool>) {
    loop {
        if *shutdown.borrow() {
            return;
        }
        if shutdown.changed().await.is_err() {
            return;
        }
    }
}

/// Link-preview images to fetch in one pass at most.
const LINK_IMAGES_PER_PASS: usize = 300;

/// Caches the images of link previews through Slack's image proxy, paced
/// like files. Uses a client without the session: these are public images.
/// Definitive refusals are remembered; transient failures back off. Returns the fetched count.
pub async fn download_link_images(
    client: &Client,
    store: &Store,
    cache_dir: &Path,
    proxy: &str,
) -> Result<usize> {
    prepare_images(store, cache_dir).await?;
    refresh_media(store).await?;
    let urls = store
        .read(|c| crate::store::unfurls::images_to_fetch(c, LINK_IMAGES_PER_PASS))
        .await?;
    fetch_images(client, store, cache_dir, Some(proxy), urls).await
}

/// Downloads avatars of the people the timeline shows, straight from Slack's
/// CDN (public URLs, no session), like the Slack client does. `on_batch` runs
/// after every few pictures, so that they appear while the rest still load.
pub async fn download_avatars(
    client: &Client,
    store: &Store,
    cache_dir: &Path,
    team_id: &str,
    on_batch: impl Fn(),
) -> Result<usize> {
    prepare_images(store, cache_dir).await?;
    let team = team_id.to_owned();
    let urls = store
        .read(move |c| crate::store::directory::avatars_to_fetch(c, &team, LINK_IMAGES_PER_PASS))
        .await?;
    let mut total = 0;
    for batch in urls.chunks(AVATARS_PER_BATCH) {
        let fetched = fetch_images(client, store, cache_dir, None, batch.to_vec()).await?;
        if fetched > 0 {
            on_batch();
        }
        total += fetched;
    }
    Ok(total)
}

/// Avatars fetched between two UI refreshes.
const AVATARS_PER_BATCH: usize = 8;

/// Custom emoji images to fetch in one pass at most.
const EMOJI_PER_PASS: usize = 100;

/// Downloads images of the custom emoji stored messages and reactions use
/// (never the whole list), from Slack's emoji CDN: public URLs, no session.
pub async fn download_custom_emoji(
    client: &Client,
    store: &Store,
    cache_dir: &Path,
    team_id: &str,
) -> Result<usize> {
    prepare_images(store, cache_dir).await?;
    refresh_media(store).await?;
    let team = team_id.to_owned();
    let urls = store
        .read(move |c| crate::store::emoji::to_fetch(c, &team, EMOJI_PER_PASS))
        .await?;
    fetch_images(client, store, cache_dir, None, urls).await
}

/// The large photo of one person, for the profile panel: fetched on demand
/// straight from Slack's CDN (public URL, no session, like avatars) unless
/// cached. Returns its cache hash, or `None` when the user has no photo.
/// A failure is recorded but retried the next time the panel opens.
pub async fn fetch_profile_photo(
    user_agent: &str,
    store: &Store,
    cache_dir: &Path,
    user_id: &str,
) -> Result<Option<String>> {
    let id = user_id.to_owned();
    let Some(url) = store
        .read(move |c| crate::store::directory::profile_photo_url(c, &id))
        .await?
    else {
        return Ok(None);
    };
    let hash = crate::store::unfurls::url_hash(&url);
    let known = url.clone();
    if store
        .read(move |c| Ok(crate::store::unfurls::is_cached(c, &known)))
        .await?
    {
        return Ok(Some(hash));
    }
    let http = files::ImageClient::new(user_agent)?;
    match files::fetch_link_image(&http, None, cache_dir, &url).await {
        Ok(path) => {
            let path = path.to_string_lossy().into_owned();
            store
                .call(move |c| crate::store::unfurls::set_image(c, &url, Some(&path)))
                .await?;
            Ok(Some(hash))
        }
        Err(error) => {
            let permanent = files::permanent_image_failure(&error);
            store
                .call(move |c| crate::store::unfurls::record_image_failure(c, &url, permanent))
                .await?;
            Err(error)
        }
    }
}

async fn fetch_images(
    client: &Client,
    store: &Store,
    cache_dir: &Path,
    proxy: Option<&str>,
    urls: Vec<String>,
) -> Result<usize> {
    if urls.is_empty() {
        return Ok(0);
    }
    files::prepare_cache(cache_dir)?;
    let http = files::ImageClient::new(&client.profile().user_agent)?;
    let mut bucket = TokenBucket::for_files();
    let mut fetched = 0;
    for url in urls {
        bucket.acquire().await;
        match files::fetch_link_image(&http, proxy, cache_dir, &url).await {
            Ok(path) => {
                fetched += 1;
                let path = path.to_string_lossy().into_owned();
                store
                    .call(move |c| crate::store::unfurls::set_image(c, &url, Some(&path)))
                    .await?;
            }
            Err(error) => {
                tracing::debug!(error = %error, "image download failed");
                let permanent = files::permanent_image_failure(&error);
                store
                    .call(move |c| crate::store::unfurls::record_image_failure(c, &url, permanent))
                    .await?;
            }
        }
    }
    Ok(fetched)
}

/// Workspace icons share the public, session-free avatar image cache.
pub async fn download_team_icon(
    client: &Client,
    store: &Store,
    cache: &Path,
    team: &str,
) -> Result<usize> {
    prepare_images(store, cache).await?;
    let team = team.to_owned();
    let urls = store
        .read(
            move |c| match crate::store::directory::team_icon_url(c, &team)? {
                Some(url) if crate::store::unfurls::image_pending(c, &url)? => Ok(vec![url]),
                _ => Ok(Vec::new()),
            },
        )
        .await?;
    fetch_images(client, store, cache, None, urls).await
}

async fn refresh_media(store: &Store) -> Result<()> {
    let through = store
        .read(|c| {
            Ok(c.query_row(
                "SELECT COALESCE(MAX(position), 0) FROM media_message_changes",
                [],
                |r| r.get::<_, i64>(0),
            )?)
        })
        .await?;
    loop {
        let scanned = store
            .read(move |c| crate::store::unfurls::scan_media_through(c, through))
            .await?;
        if scanned.is_empty() {
            break;
        }
        store
            .call(move |c| crate::store::unfurls::save_media_scan(c, scanned))
            .await?;
        // Each batch releases the writer; newly changed positions are left for
        // the next refresh so an active conversation cannot cause a livelock.
        tokio::task::yield_now().await;
    }
    Ok(())
}

/// Reconcile all public paths once per store/cache per process; afterwards only
/// exact missing-path hints from the display/scheme read paths are examined.
async fn prepare_images(store: &Store, cache: &Path) -> Result<()> {
    files::prepare_cache(cache)?;
    type CacheKey = (Option<std::path::PathBuf>, std::path::PathBuf);
    static CHECKED: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<CacheKey>>> =
        std::sync::OnceLock::new();
    let key = (store.path().map(Path::to_owned), cache.canonicalize()?);
    let checked = CHECKED.get_or_init(Default::default);
    let first = !checked
        .lock()
        .map_err(|_| crate::Error::File("image cache lock poisoned".into()))?
        .contains(&key);
    let cache = cache.to_owned();
    let missing = store
        .read(move |c| {
            let mut missing = crate::store::unfurls::missing_image_hints(c);
            if first {
                let mut stmt = c.prepare(
                    "SELECT hash, local_path FROM link_images WHERE local_path IS NOT NULL",
                )?;
                let paths =
                    stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
                for path in paths {
                    let (hash, path) = path?;
                    if files::inside_cache(&cache, Path::new(&path)).is_none() {
                        missing.push((hash, path));
                    }
                }
            }
            Ok(missing)
        })
        .await?;
    if !missing.is_empty() {
        store
            .call(move |c| crate::store::unfurls::invalidate_missing(c, &missing))
            .await?;
    }
    checked
        .lock()
        .map_err(|_| crate::Error::File("image cache lock poisoned".into()))?
        .insert(key);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn bucket_allows_a_burst_then_paces() {
        let mut b = TokenBucket::new(4, Duration::from_millis(500));
        let start = Instant::now();
        for _ in 0..4 {
            b.acquire().await;
        }
        assert_eq!(start.elapsed(), Duration::ZERO);
        for _ in 0..4 {
            b.acquire().await;
        }
        assert_eq!(start.elapsed(), Duration::from_secs(2));
        // Idle long enough → full burst again.
        tokio::time::sleep(Duration::from_secs(10)).await;
        let t = Instant::now();
        for _ in 0..4 {
            b.acquire().await;
        }
        assert_eq!(t.elapsed(), Duration::ZERO);
    }

    #[tokio::test]
    async fn live_fetcher_reemits_once_on_cache_path_update_and_stops_on_shutdown() {
        let store = Store::open_in_memory().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        let cached = files::cache_path(&cache, "F1", Some("shot.png"));
        std::fs::create_dir_all(cached.parent().unwrap()).unwrap();
        std::fs::write(&cached, b"\x89PNG").unwrap();
        store
            .with_conn(|c| {
                c.execute_batch(
                    "INSERT INTO teams (id, name) VALUES ('T1', 'Team');
                     INSERT INTO conversations (id, team_id, kind, name)
                       VALUES ('C1', 'T1', 'public_channel', 'general');
                     INSERT INTO messages (conversation_id, ts, text, raw_json)
                       VALUES ('C1', '1.000000', 'shot', '{}');
                     INSERT INTO files (id, name, mimetype, size, url_private_download, raw_json)
                       VALUES ('F1', 'shot.png', 'image/png', 4, 'https://files.slack.com/F1', '{}');
                     INSERT INTO message_files (conversation_id, ts, file_id)
                       VALUES ('C1', '1.000000', 'F1');",
                )?;
                Ok(())
            })
            .unwrap();
        let client = Client::with_base_url(
            crate::Secret::new("xoxc-fake"),
            crate::Secret::new("xoxd-fake"),
            "https://slack.com/api",
        )
        .unwrap();
        let bus = crate::sync::live::bus();
        let rx = bus.subscribe();
        let mut observer = bus.subscribe();
        let (stop_tx, stop_rx) = watch::channel(false);

        let cache_for_cfg = cache.clone();
        let fetcher = fetch_live_files(
            &client,
            &store,
            &bus,
            rx,
            Duration::from_millis(20),
            move || Some((cache_for_cfg.clone(), Some(1024))),
            stop_rx,
        );
        let driver = async {
            bus.send(Change::Message {
                conversation_id: "C1".into(),
                ts: "1.000000".into(),
            })
            .unwrap();
            let mut hits = 0;
            while hits < 2 {
                if let Change::Message {
                    conversation_id,
                    ts,
                } = observer.recv().await.unwrap()
                {
                    if conversation_id == "C1" && ts == "1.000000" {
                        hits += 1;
                    }
                }
            }
            let local: Option<String> = store
                .with_read(|c| {
                    Ok(
                        c.query_row("SELECT local_path FROM files WHERE id = 'F1'", [], |r| {
                            r.get(0)
                        })?,
                    )
                })
                .unwrap();
            assert_eq!(local.as_deref(), Some(cached.to_string_lossy().as_ref()));
            // Must not loop after DB local_path matches the cached file.
            let extra = tokio::time::timeout(Duration::from_millis(120), observer.recv()).await;
            assert!(
                extra.is_err(),
                "unexpected looped Change::Message: {extra:?}"
            );
            stop_tx.send(true).unwrap();
        };
        tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(fetcher, driver);
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn copy_into_cache_writes_atomically_with_private_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("staged.bin");
        std::fs::write(&source, b"payload-bytes").unwrap();
        let cache = dir.path().join("cache");
        let dest = files::cache_path(&cache, "F1", Some("shot.png"));
        files::copy_into_cache(&cache, &source, &dest)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"payload-bytes");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&dest).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        // Does not leave any stray temp files behind and does not overwrite an existing file.
        assert_eq!(
            std::fs::read_dir(dest.parent().unwrap()).unwrap().count(),
            1
        );
        std::fs::write(&source, b"different").unwrap();
        files::copy_into_cache(&cache, &source, &dest)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"payload-bytes");
    }
}
