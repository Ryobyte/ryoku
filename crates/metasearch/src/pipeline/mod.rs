use crate::cache::{CacheError, DualLayerCache};
use crate::config::MetasearchConfig;
use crate::engine::google::GoogleApiStore;
use crate::engine::health::EngineHealth;
use crate::engine::{EngineError, EngineRegistry, SearchContext, SearchEngine};
use crate::models::{
    CacheLayer, EngineStage, EngineState, EngineStatus, SearchEvent, SearchResponse, SearchResult,
};
use crate::prefs::SearchPrefsStore;
use crate::ranking;
use crate::tor::{TorMode, TorTransport};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::sync::mpsc;
use tracing::{debug, warn};

#[derive(Debug, Error)]
pub enum PipelineError {
    #[error("Failed to initialize HTTP client: {0}")]
    HttpClient(#[from] reqwest::Error),

    #[error("Failed to initialize search cache: {0}")]
    Cache(#[from] CacheError),
}

/// Orchestrates dual-layer caching, concurrent two-stage (Fast Direct + Tor) search execution,
/// ranking/deduplication plugins, and progressive SSE streaming.
#[derive(Clone)]
pub struct SearchPipeline {
    context: SearchContext,
    registry: EngineRegistry,
    cache: DualLayerCache,
    google_store: GoogleApiStore,
    config: MetasearchConfig,
    prefs: SearchPrefsStore,
    health: EngineHealth,
    last_active: Arc<Mutex<Option<Instant>>>,
}

/// How long to keep results when some engines failed, so a retry soon gets the full set.
/// Upper bound for a request that the user is no longer waiting for.
const BACKGROUND_LIMIT: Duration = Duration::from_secs(25);
/// How long after the last use to keep connections open, and how often to refresh them.
const WARM_FOR: Duration = Duration::from_secs(600);
const WARM_EVERY: Duration = Duration::from_secs(50);
/// When a search already has plenty, how long it waits for engines that are still silent.
const ENOUGH_AFTER: Duration = Duration::from_millis(3_500);
const ENOUGH_RESULTS: usize = 8;
/// Some networks lose the first packets of a connection, and Windows takes seconds to send them
/// again. While an engine is silent, opening another connection at these times gets around it: the
/// waiting request takes whichever is ready first.
const NUDGE_AT_MS: [u64; 3] = [700, 1_500, 2_700];
const PARTIAL_RESULT_TTL_SECS: u64 = 90;

async fn with_nudges<T>(
    client: &reqwest::Client,
    base: &'static str,
    work: impl std::future::Future<Output = T>,
) -> T {
    let nudges = async {
        if cfg!(test) {
            return;
        }
        let mut before = 0;
        for at in NUDGE_AT_MS {
            tokio::time::sleep(Duration::from_millis(at - before)).await;
            before = at;
            tokio::spawn(ping(client.clone(), base));
        }
    };
    tokio::pin!(work, nudges);
    tokio::select! {
        out = &mut work => out,
        _ = &mut nudges => work.await,
    }
}

/// A small request that leaves an open connection behind.
async fn ping(client: reqwest::Client, base: &'static str) -> bool {
    let reply = client.get(format!("{base}/robots.txt")).timeout(BACKGROUND_LIMIT).send().await;
    match reply {
        // Reading the body returns the connection to the pool.
        Ok(resp) => resp.bytes().await.is_ok(),
        Err(_) => false,
    }
}

impl SearchPipeline {
    /// Builds a full Phase 2 pipeline with Stage 1 (Fast), Stage 2 (Tor), dual-layer cache,
    /// and default ranking/deduplication plugins.
    pub fn new(config: MetasearchConfig) -> Result<Self, PipelineError> {
        let direct_client = reqwest::Client::builder()
            .user_agent(&config.user_agent)
            // Some networks drop the first packets of a connection, so opening one can take 7 s or
            // more; reusing it is instant. Wait for it, then keep it open.
            .connect_timeout(Duration::from_secs(20))
            .pool_idle_timeout(Duration::from_secs(600))
            .tcp_keepalive(Duration::from_secs(30))
            .http2_keep_alive_interval(Duration::from_secs(20))
            .http2_keep_alive_timeout(Duration::from_secs(15))
            .http2_keep_alive_while_idle(true)
            .redirect(reqwest::redirect::Policy::limited(5))
            .build()?;

        let prefs = SearchPrefsStore::load(config.search_prefs_path.clone());
        let mut tor_config = config.tor.clone();
        if !prefs.get().tor_fallback {
            tor_config.mode = TorMode::Disabled;
            tor_config.eager_bootstrap = false;
        }
        let tor_transport = TorTransport::new(tor_config, &config.user_agent);
        let tor_enabled = tor_transport.is_enabled();
        let google_store = GoogleApiStore::load(None);

        let registry = EngineRegistry::with_defaults(
            &config.enabled_stage1_engines,
            &config.enabled_stage2_engines,
            tor_enabled,
            google_store.clone(),
        );
        let cache = DualLayerCache::open(config.cache.clone())?;

        let context = SearchContext {
            direct_client,
            tor_transport,
            user_agent: config.user_agent.clone(),
            stage2_timeout: config.stage2_timeout(),
        };

        Ok(Self {
            context,
            registry,
            cache,
            google_store,
            config,
            prefs,
            health: EngineHealth::default(),
            last_active: Arc::default(),
        })
    }

    /// Builds a pipeline with custom components (ideal for unit tests and custom extensions).
    pub fn with_components(
        config: MetasearchConfig,
        registry: EngineRegistry,
        cache: DualLayerCache,
        tor_transport: TorTransport,
    ) -> Result<Self, PipelineError> {
        let direct_client = reqwest::Client::builder()
            .user_agent(&config.user_agent)
            .connect_timeout(Duration::from_secs(3))
            .build()?;

        let context = SearchContext {
            direct_client,
            tor_transport,
            user_agent: config.user_agent.clone(),
            stage2_timeout: config.stage2_timeout(),
        };

        Ok(Self {
            context,
            registry,
            cache,
            google_store: GoogleApiStore::in_memory(Default::default()),
            prefs: SearchPrefsStore::load(None),
            health: EngineHealth::default(),
            last_active: Arc::default(),
            config,
        })
    }

    pub fn registry(&self) -> &EngineRegistry {
        &self.registry
    }

    pub fn google_store(&self) -> &GoogleApiStore {
        &self.google_store
    }

    pub fn prefs(&self) -> &SearchPrefsStore {
        &self.prefs
    }

    pub fn health(&self) -> &EngineHealth {
        &self.health
    }

    fn engine_active(&self, name: &str) -> bool {
        self.prefs.get().is_enabled(name) && (name != "google" || self.google_store.is_configured())
    }

    /// Runs one engine under a time limit and records the outcome in the health tracker.
    async fn run_engine(
        &self,
        engine: Arc<dyn SearchEngine>,
        query: &str,
        limit: Duration,
    ) -> (EngineStatus, Vec<SearchResult>) {
        let start = Instant::now();
        // Detached: when the search stops waiting, the request still finishes in the background,
        // so the connection it opened is ready for the next search.
        let task = tokio::spawn({
            let (engine, ctx, query, health, max) = (
                engine.clone(),
                self.context.clone(),
                query.to_string(),
                self.health.clone(),
                self.config.max_results_per_engine,
            );
            async move {
                let out = tokio::time::timeout(
                    limit.max(BACKGROUND_LIMIT),
                    engine.search(&ctx, &query, max),
                )
                .await
                .unwrap_or(Err(EngineError::Timeout));
                if out.is_ok() {
                    health.record_success(engine.name());
                }
                out
            }
        });
        let outcome = tokio::time::timeout(limit, task);
        let outcome = match with_nudges(&self.context.direct_client, engine.base_url(), outcome).await {
            Ok(Ok(out)) => out,
            Ok(Err(panicked)) => Err(EngineError::Parse(panicked.to_string())),
            Err(_) => Err(EngineError::Timeout),
        };
        let latency_ms = start.elapsed().as_millis() as u64;

        let (state, message, results) = match outcome {
            Ok(results) => {
                debug!(engine = engine.name(), count = results.len(), latency_ms, "Engine completed");
                (EngineState::Completed, None, results)
            }
            Err(err) => {
                self.health.record_failure(engine.name(), &err);
                warn!(engine = engine.name(), error = %err, latency_ms, "Engine failed");
                let state = match err {
                    EngineError::Timeout => EngineState::Timeout,
                    EngineError::Standby(_) => EngineState::Standby,
                    _ => EngineState::Error,
                };
                (state, Some(err.short_reason().to_string()), Vec::new())
            }
        };
        let status = EngineStatus {
            engine: engine.name().to_string(),
            display_name: engine.display_name().to_string(),
            stage: engine.stage(),
            state,
            result_count: results.len(),
            latency_ms,
            message,
        };
        (status, results)
    }

    /// Queries every engine once, ignoring cache and suspensions (Settings → Test engines).
    pub async fn test_engines(&self, query: &str) -> Vec<EngineStatus> {
        let limit = Duration::from_secs(10);
        let runs = self
            .registry
            .all()
            .iter()
            .filter(|e| e.name() != "google" || self.google_store.is_configured())
            .map(|e| self.run_engine(e.clone(), query, limit));
        futures::future::join_all(runs)
            .await
            .into_iter()
            .map(|(status, _)| status)
            .collect()
    }

    pub fn config(&self) -> &MetasearchConfig {
        &self.config
    }

    pub fn cache(&self) -> &DualLayerCache {
        &self.cache
    }

    pub fn tor_transport(&self) -> &TorTransport {
        &self.context.tor_transport
    }

    /// Opens connections to the enabled engines ahead of the first search, and keeps them open
    /// while the browser is in use.
    pub fn warm_up(&self) {
        let Ok(mut last) = self.last_active.lock() else {
            return;
        };
        let already_running = last.is_some();
        *last = Some(Instant::now());
        drop(last);
        if already_running {
            return;
        }
        let p = self.clone();
        tokio::spawn(async move {
            loop {
                // Engines paused for network trouble too: an answer ends their pause.
                let pings = p
                    .registry
                    .all()
                    .iter()
                    .filter(|e| p.engine_active(e.name()) && !p.health.is_blocked(e.name()))
                    .map(|e| {
                        let (e, p) = (e.clone(), p.clone());
                        async move {
                            let begun = Instant::now();
                            let client = &p.context.direct_client;
                            let up = with_nudges(client, e.base_url(), ping(client.clone(), e.base_url())).await;
                            if up && begun.elapsed() < Duration::from_secs(3) {
                                p.health.record_success(e.name());
                            }
                        }
                    });
                futures::future::join_all(pings).await;
                tokio::time::sleep(WARM_EVERY).await;

                let Ok(mut last) = p.last_active.lock() else {
                    return;
                };
                if last.is_none_or(|t| t.elapsed() > WARM_FOR) {
                    *last = None;
                    return;
                }
            }
        });
    }

    fn fast_timeout(&self) -> Duration {
        Duration::from_millis(self.prefs.get().engine_timeout_ms)
    }

    /// Starts a progressive two-stage search with automatic typo correction enabled.
    pub fn stream_search(&self, raw_query: String) -> mpsc::Receiver<SearchEvent> {
        self.stream_search_with_options(raw_query, false)
    }

    /// Starts a progressive two-stage search; when `skip_spellcheck` is true (`raw=1`),
    /// searches the exact unmodified user input.
    pub fn stream_search_with_options(
        &self,
        raw_query: String,
        skip_spellcheck: bool,
    ) -> mpsc::Receiver<SearchEvent> {
        let (tx, rx) = mpsc::channel::<SearchEvent>(128);
        if !cfg!(test) {
            self.warm_up();
        }
        let pipeline = self.clone();

        tokio::spawn(async move {
            let original_query = raw_query.trim().to_string();
            let started_at = Instant::now();
            let all_meta: Vec<_> = pipeline
                .registry
                .all_meta()
                .into_iter()
                .filter(|m| pipeline.engine_active(&m.name))
                .collect();

            if original_query.is_empty() {
                let _ = tx
                    .send(SearchEvent::Started {
                        query: original_query,
                        engines: all_meta,
                        cache_hit: false,
                        cache_layer: None,
                    })
                    .await;
                let _ = tx
                    .send(SearchEvent::Finished {
                        total_results: 0,
                        elapsed_ms: started_at.elapsed().as_millis() as u64,
                        cache_hit: false,
                        cache_layer: None,
                    })
                    .await;
                return;
            }

            let query = original_query;

            // Step 0: Dual-layer cache lookup (L1 moka -> L2 SQLite) on the effective query.
            if let Some(hit) = pipeline.cache.get(&query).await {
                let elapsed_ms = started_at.elapsed().as_millis() as u64;
                if tx
                    .send(SearchEvent::Started {
                        query: query.clone(),
                        engines: Vec::new(),
                        cache_hit: true,
                        cache_layer: Some(hit.layer),
                    })
                    .await
                    .is_err()
                {
                    return;
                }

                for status in hit.entry.engines {
                    let _ = tx.send(SearchEvent::EngineUpdate(status)).await;
                }

                let total = hit.entry.results.len();
                let _ = tx
                    .send(SearchEvent::ResultsSnapshot {
                        results: hit.entry.results,
                    })
                    .await;
                let _ = tx
                    .send(SearchEvent::Finished {
                        total_results: total,
                        elapsed_ms,
                        cache_hit: true,
                        cache_layer: Some(hit.layer),
                    })
                    .await;
                return;
            }

            // Cache miss -> execute Stage 1 (Fast Direct) and Stage 2 (Tor) concurrently!
            if tx
                .send(SearchEvent::Started {
                    query: query.clone(),
                    engines: all_meta,
                    cache_hit: false,
                    cache_layer: None,
                })
                .await
                .is_err()
            {
                return;
            }

            // Spelling is only ever a suggestion, and it runs beside the search so it costs no time.
            let spell_task = (!skip_spellcheck && pipeline.prefs.get().spell_suggestions).then(|| {
                let (tx, client, q) = (
                    tx.clone(),
                    pipeline.context.direct_client.clone(),
                    query.clone(),
                );
                tokio::spawn(async move {
                    let spell = crate::spellcheck::check_spelling(&client, &q).await;
                    if let Some(corrected_query) = spell.corrected_query {
                        let _ = tx
                            .send(SearchEvent::SpellCorrection {
                                original_query: spell.original_query,
                                corrected_query,
                                suggestions: spell.suggestions,
                            })
                            .await;
                    }
                })
            });

            struct EngineOutcome {
                stage: EngineStage,
                status: EngineStatus,
                results: Vec<SearchResult>,
            }

            let mut waiting = HashMap::new();
            let mut join_set = tokio::task::JoinSet::<EngineOutcome>::new();
            let (mut stage1_remaining, mut stage2_remaining) = (0usize, 0usize);

            for stage in [EngineStage::Fast, EngineStage::Tor] {
                let limit = match stage {
                    EngineStage::Fast => pipeline.fast_timeout(),
                    EngineStage::Tor => pipeline.config.stage2_timeout(),
                };
                for engine in pipeline.registry.engines_for_stage(stage) {
                    if !pipeline.engine_active(engine.name()) {
                        continue;
                    }
                    let mut status = EngineStatus {
                        engine: engine.name().to_string(),
                        display_name: engine.display_name().to_string(),
                        stage,
                        state: EngineState::Searching,
                        result_count: 0,
                        latency_ms: 0,
                        message: None,
                    };
                    if let Some((left, reason)) = pipeline.health.suspension(engine.name()) {
                        let mins = left.as_secs().div_ceil(60);
                        status.state = EngineState::Standby;
                        status.message = Some(format!("{reason}, retrying in {mins} min"));
                        let _ = tx.send(SearchEvent::EngineUpdate(status)).await;
                        continue;
                    }
                    waiting.insert(status.engine.clone(), status.clone());
                    let _ = tx.send(SearchEvent::EngineUpdate(status)).await;
                    match stage {
                        EngineStage::Fast => stage1_remaining += 1,
                        EngineStage::Tor => stage2_remaining += 1,
                    }
                    let (p, q) = (pipeline.clone(), query.clone());
                    join_set.spawn(async move {
                        let (status, results) = p.run_engine(engine, &q, limit).await;
                        EngineOutcome { stage, status, results }
                    });
                }
            }

            let mut raw_accumulated: Vec<SearchResult> = Vec::new();
            let mut latest_ranked: Vec<SearchResult> = Vec::new();
            let mut final_statuses: Vec<EngineStatus> = Vec::new();

            let enough_at = tokio::time::Instant::now() + ENOUGH_AFTER;
            let mut waiting: HashMap<String, EngineStatus> = waiting;
            loop {
                let have_enough = latest_ranked.len() >= ENOUGH_RESULTS;
                let joined = tokio::select! {
                    joined = join_set.join_next() => match joined {
                        Some(joined) => joined,
                        None => break,
                    },
                    _ = tokio::time::sleep_until(enough_at), if have_enough => {
                        // Their requests go on in the background, so they are quicker next time.
                        for (_, mut status) in waiting.drain() {
                            pipeline.health.record_failure(&status.engine, &EngineError::Timeout);
                            status.state = EngineState::Standby;
                            status.message = Some("slow, skipped".to_string());
                            status.latency_ms = started_at.elapsed().as_millis() as u64;
                            final_statuses.push(status.clone());
                            let _ = tx.send(SearchEvent::EngineUpdate(status)).await;
                        }
                        break;
                    }
                };
                let Ok(outcome) = joined else {
                    continue;
                };

                let stage = outcome.stage;
                waiting.remove(&outcome.status.engine);
                final_statuses.push(outcome.status.clone());

                if !outcome.results.is_empty() {
                    let _ = tx
                        .send(SearchEvent::ResultsBatch {
                            engine: outcome.status.engine.clone(),
                            stage,
                            results: outcome.results.clone(),
                        })
                        .await;

                    raw_accumulated.extend(outcome.results);
                    latest_ranked = ranking::rank(&query, raw_accumulated.clone(), &pipeline.prefs.get().sites());

                    let _ = tx
                        .send(SearchEvent::ResultsSnapshot {
                            results: latest_ranked.clone(),
                        })
                        .await;
                }

                let _ = tx.send(SearchEvent::EngineUpdate(outcome.status)).await;

                match stage {
                    EngineStage::Fast => {
                        stage1_remaining = stage1_remaining.saturating_sub(1);
                        if stage1_remaining == 0 {
                            let _ = tx
                                .send(SearchEvent::StageComplete {
                                    stage: EngineStage::Fast,
                                    elapsed_ms: started_at.elapsed().as_millis() as u64,
                                })
                                .await;
                        }
                    }
                    EngineStage::Tor => {
                        stage2_remaining = stage2_remaining.saturating_sub(1);
                        if stage2_remaining == 0 {
                            let _ = tx
                                .send(SearchEvent::StageComplete {
                                    stage: EngineStage::Tor,
                                    elapsed_ms: started_at.elapsed().as_millis() as u64,
                                })
                                .await;
                        }
                    }
                }
            }

            // Cache the results. Failures are never stored as engine status, and a partial result
            // set expires quickly, so one bad moment is not replayed for the next hour.
            if !latest_ranked.is_empty() {
                let partial = final_statuses
                    .iter()
                    .any(|s| s.state != EngineState::Completed);
                final_statuses.retain(|s| s.state == EngineState::Completed);
                let ttl = if partial {
                    PARTIAL_RESULT_TTL_SECS
                } else {
                    pipeline.config.cache.l2_ttl_secs
                };
                pipeline
                    .cache
                    .put_for(&query, latest_ranked.clone(), final_statuses, ttl)
                    .await;
            }
            if let Some(task) = spell_task {
                let _ = task.await;
            }

            let _ = tx
                .send(SearchEvent::Finished {
                    total_results: latest_ranked.len(),
                    elapsed_ms: started_at.elapsed().as_millis() as u64,
                    cache_hit: false,
                    cache_layer: None,
                })
                .await;
        });

        rx
    }

    /// Exposes live autocomplete & spelling suggestions using the pipeline's HTTP client.
    pub async fn suggest(&self, query: &str) -> Vec<String> {
        crate::spellcheck::fetch_suggestions_bounded(
            &self.context.direct_client,
            query,
            Duration::from_millis(450),
        )
        .await
    }

    /// Executes a search and collects all results into a single [`SearchResponse`].
    pub async fn search_all(&self, query: String) -> SearchResponse {
        self.search_all_with_options(query, false).await
    }

    pub async fn search_all_with_options(
        &self,
        query: String,
        skip_spellcheck: bool,
    ) -> SearchResponse {
        let mut rx = self.stream_search_with_options(query.clone(), skip_spellcheck);
        let mut results: Vec<SearchResult> = Vec::new();
        let mut engine_statuses: HashMap<String, EngineStatus> = HashMap::new();
        let mut effective_query = query.trim().to_string();
        let corrected_from: Option<String> = None;
        let mut cache_hit = false;
        let mut cache_layer: Option<CacheLayer> = None;
        let mut elapsed_ms = 0u64;

        while let Some(event) = rx.recv().await {
            match event {
                SearchEvent::Started {
                    query: q,
                    cache_hit: hit,
                    cache_layer: layer,
                    ..
                } => {
                    effective_query = q;
                    cache_hit = hit;
                    cache_layer = layer;
                }
                SearchEvent::SpellCorrection { .. } => {}
                SearchEvent::EngineUpdate(status) => {
                    engine_statuses.insert(status.engine.clone(), status);
                }
                SearchEvent::ResultsBatch { .. } => {}
                SearchEvent::ResultsSnapshot { results: ranked } => {
                    results = ranked;
                }
                SearchEvent::StageComplete { .. } => {}
                SearchEvent::Finished {
                    elapsed_ms: ms,
                    cache_hit: hit,
                    cache_layer: layer,
                    ..
                } => {
                    elapsed_ms = ms;
                    cache_hit = hit;
                    cache_layer = layer;
                }
            }
        }

        let mut engines: Vec<EngineStatus> = engine_statuses.into_values().collect();
        engines.sort_by(|a, b| a.engine.cmp(&b.engine));

        SearchResponse {
            query: effective_query,
            corrected_from,
            cache_hit,
            cache_layer,
            elapsed_ms,
            engines,
            results,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::SearchEngine;
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    struct MockStageEngine {
        name: &'static str,
        stage: EngineStage,
        delay_ms: u64,
        fail: bool,
        url: &'static str,
        title: &'static str,
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl SearchEngine for MockStageEngine {
        fn name(&self) -> &'static str {
            self.name
        }
        fn display_name(&self) -> &'static str {
            self.name
        }
        fn stage(&self) -> EngineStage {
            self.stage
        }
        fn base_url(&self) -> &'static str {
            "https://example.test"
        }

        async fn search(
            &self,
            _ctx: &SearchContext,
            _query: &str,
            _max_results: usize,
        ) -> Result<Vec<SearchResult>, EngineError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(self.delay_ms)).await;
            if self.fail {
                return Err(EngineError::RateLimited);
            }
            Ok(vec![SearchResult::new(
                self.title,
                self.url,
                "Mock snippet description",
                self.name,
                self.stage,
                0,
                1.0,
            )])
        }
    }

    #[tokio::test]
    async fn does_not_wait_for_a_silent_engine_once_there_is_enough() {
        struct Plenty;
        #[async_trait]
        impl SearchEngine for Plenty {
            fn name(&self) -> &'static str {
                "plenty"
            }
            fn display_name(&self) -> &'static str {
                "Plenty"
            }
            fn stage(&self) -> EngineStage {
                EngineStage::Fast
            }
            fn base_url(&self) -> &'static str {
                "https://example.test"
            }
            async fn search(&self, _: &SearchContext, _: &str, _: usize) -> Result<Vec<SearchResult>, EngineError> {
                Ok((0..10)
                    .map(|i| {
                        let (title, url) = (format!("Result {i}"), format!("https://site{i}.test/"));
                        SearchResult::new(title, url, "", "plenty", EngineStage::Fast, i, 1.0)
                    })
                    .collect())
            }
        }
        let mut registry = EngineRegistry::new();
        registry.register(Arc::new(Plenty));
        registry.register(Arc::new(MockStageEngine {
            name: "silent",
            stage: EngineStage::Fast,
            delay_ms: 60_000,
            fail: false,
            url: "https://silent.test/",
            title: "Silent",
            calls: Arc::default(),
        }));
        let pipeline = SearchPipeline::with_components(
            MetasearchConfig::default(),
            registry,
            DualLayerCache::open_in_memory(60, 300).unwrap(),
            TorTransport::disabled(),
        )
        .unwrap();
        let begun = Instant::now();
        let mut events = pipeline.stream_search_with_options("x".to_string(), true);
        let (mut skipped, mut total) = (false, 0);
        while let Some(event) = events.recv().await {
            match event {
                SearchEvent::EngineUpdate(s) if s.engine == "silent" => {
                    skipped = s.message.as_deref() == Some("slow, skipped");
                }
                SearchEvent::Finished { total_results, .. } => total = total_results,
                _ => {}
            }
        }
        assert!(skipped && total == 10);
        assert!(begun.elapsed() < Duration::from_secs(6));
    }

    #[tokio::test]
    async fn two_stage_merges_deduplicates_boosts_official_and_enforces_tor_timeout() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut registry = EngineRegistry::new();
        registry.register(Arc::new(MockStageEngine {
            name: "fast_wiki",
            stage: EngineStage::Fast,
            delay_ms: 15,
            fail: false,
            url: "https://en.wikipedia.org/wiki/Rust_(programming_language)",
            title: "Rust — Wikipedia",
            calls: calls.clone(),
        }));
        registry.register(Arc::new(MockStageEngine {
            name: "fast_brave",
            stage: EngineStage::Fast,
            delay_ms: 25,
            fail: false,
            url: "https://www.rust-lang.org/?utm_source=brave",
            title: "Rust Programming Language",
            calls: calls.clone(),
        }));
        registry.register(Arc::new(MockStageEngine {
            name: "tor_ddg",
            stage: EngineStage::Tor,
            delay_ms: 45,
            fail: false,
            url: "https://rust-lang.org/",
            title: "Rust Programming Language",
            calls: calls.clone(),
        }));
        registry.register(Arc::new(MockStageEngine {
            name: "tor_slow",
            stage: EngineStage::Tor,
            delay_ms: 400,
            fail: false,
            url: "https://slow.example.test/",
            title: "Too Slow",
            calls: calls.clone(),
        }));

        let config = MetasearchConfig {
            stage1_timeout_ms: 500,
            stage2_timeout_ms: 120,
            ..Default::default()
        };

        let cache = DualLayerCache::open_in_memory(60, 300).unwrap();
        let pipeline = SearchPipeline::with_components(
            config,
            registry,
            cache,
            TorTransport::disabled(),
        )
        .unwrap();

        let resp1 = pipeline.search_all("rust programming language".to_string()).await;
        assert!(!resp1.cache_hit);
        assert_eq!(resp1.results.len(), 2, "duplicate rust-lang.org must be merged");
        assert_eq!(resp1.results[0].url, "https://www.rust-lang.org/?utm_source=brave");
        assert!(resp1.results[0].sources.contains(&"fast_brave".to_string()));
        assert!(resp1.results[0].sources.contains(&"tor_ddg".to_string()));
        assert!(resp1
            .engines
            .iter()
            .any(|e| e.engine == "tor_slow" && e.state == EngineState::Timeout));

        let calls_after_first = calls.load(Ordering::SeqCst);
        assert_eq!(calls_after_first, 4);

        // Repeat query must hit L1 cache immediately with ZERO upstream engine calls!
        let resp2 = pipeline.search_all("  RUST   programming language ".to_string()).await;
        assert!(resp2.cache_hit);
        assert_eq!(resp2.cache_layer, Some(CacheLayer::L1Memory));
        assert_eq!(resp2.results.len(), 2);
        assert_eq!(calls.load(Ordering::SeqCst), calls_after_first);

        // Evict L1 -> repeat query must hit L2 SQLite cache with ZERO upstream engine calls!
        pipeline.cache().invalidate_l1().await;
        let resp3 = pipeline.search_all("rust programming language".to_string()).await;
        assert!(resp3.cache_hit);
        assert_eq!(resp3.cache_layer, Some(CacheLayer::L2Sqlite));
        assert_eq!(calls.load(Ordering::SeqCst), calls_after_first);
    }
}
