//! Domain knowledge base — cross-session learning that compounds with use.
//!
//! Two subsystems, both persisted in `~/.blade/knowledge/`, both surviving
//! machine restarts, both compounding with use:
//!
//! ## 1. Domain knowledge
//!
//! Per-site consent selectors, block configs, page timing, bot risk level.
//! Learned from successful agent interactions, applied automatically on
//! subsequent visits. Confidence-scored: entries below 0.3 are evicted;
//! entries above 0.7 are trusted and auto-applied.
//!
//! The compounding effect: visit 1 is cold start (agent dismisses consent
//! manually, configures blocking, waits for settle). Visit 10 is near-zero
//! overhead (consent auto-dismissed, blocking pre-configured, settle timeout
//! calibrated). Over hundreds of sessions, this saves thousands of agent
//! turns.
//!
//! ## 2. Behavioral fingerprint
//!
//! Persistent biometric parameters that make the browser's behavioral
//! identity stable across sessions. Same "person" types at the same speed,
//! moves the mouse with the same style, has consistent reaction time.
//! Generated once per installation with small random variations, reused
//! forever. A bot detector tracking behavioral consistency across visits
//! sees the same identity every time.
//!
//! ## Safety
//!
//! - Learn only from success. Never auto-learn from failures.
//! - Confidence scoring: asymmetric (success +0.05, failure -0.15).
//! - Expiry: entries below 0.3 confidence AND older than 30 days evicted.
//! - Fresh observation priority: new data overrides stale stored data.
//! - Graceful degradation: any knowledge failure falls back to cold-start.
//! - Atomic writes: write to `.tmp`, then `rename()`. Never half-written.
//! - Corruption recovery: corrupted file → delete, start fresh.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use serde::{Deserialize, Serialize};

use crate::platform;

// ── Confidence thresholds ─────────────────────────────────────────────

/// Above this, auto-apply stored knowledge.
const TRUST_THRESHOLD: f64 = 0.7;
/// Below this, the entry is a candidate for eviction.
const EVICT_THRESHOLD: f64 = 0.3;
/// Each successful application adds this (cap 1.0).
const SUCCESS_INCREMENT: f64 = 0.05;
/// Each failure subtracts this (asymmetric: failures cost more than successes earn).
const FAIL_DECREMENT: f64 = 0.15;
/// Entries below EVICT_THRESHOLD AND older than this are deleted on prune.
const EVICT_AGE_DAYS: u64 = 30;
/// New entries start here (below trust threshold — must prove itself).
const INITIAL_CONFIDENCE: f64 = 0.6;
/// Cap on number of domain files to prevent unbounded growth.
const MAX_DOMAINS: usize = 2000;
/// EWMA alpha for timing: newer samples weigh more.
const TIMING_ALPHA: f64 = 0.3;
/// Cap on confirmed repeated-chrome link hashes persisted per domain.
const MAX_CHROME_PER_DOMAIN: usize = 128;
/// Cap on in-memory single-visit chrome candidates per domain.
const MAX_CHROME_CANDIDATES: usize = 512;
/// Consecutive misses (on pages with >= 6 links) before a confirmed chrome link is evicted.
const CHROME_EVICT_MISSES: u8 = 4;
/// Consecutive plateaued drains needed before tightening drain grace on chirpy domains.
const CHIRPY_STREAK_THRESHOLD: u32 = 2;
/// Consecutive clean visits AND minimum cooldown since last block before bot risk decays one step.
const CLEAN_DECAY_VISITS: u32 = 10;
const CLEAN_DECAY_COOLDOWN_SECS: u64 = 86_400;
/// Non-hardware learned GL stages expire after 7 days so hardware GL is re-probed periodically.
const SOFTWARE_GL_TTL_SECS: u64 = 7 * 86_400;

// ── Domain knowledge ──────────────────────────────────────────────────

/// One confirmed repeated site-chrome link hash (`role + name + href`) seen
/// identically across multiple distinct paths on a domain.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChromeEntry {
    pub hash: u64,
    #[serde(default)]
    pub last_seen: u64,
    #[serde(default)]
    pub misses: u8,
}

/// Per-site knowledge accumulated across sessions.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DomainKnowledge {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consent: Option<ConsentKnowledge>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_config: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timing: Option<TimingKnowledge>,
    #[serde(default)]
    pub bot_risk: BotRiskLevel,
    /// Consecutive clean navigations (no block/challenge) since last block or decay.
    #[serde(default)]
    pub clean_streak: u32,
    /// Epoch seconds of the most recent observed block wall on this domain.
    #[serde(default)]
    pub last_block_at: u64,
    /// Repeated navigation/sidebar/footer link hashes confirmed across >=2 distinct paths.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chrome: Vec<ChromeEntry>,
    #[serde(default)]
    pub visit_count: u32,
    #[serde(default)]
    pub last_visit: u64,
}

/// A learned consent dialog selector with confidence tracking.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsentKnowledge {
    /// CSS selector that successfully dismissed the banner.
    /// Empty = generic match (not stored, re-discovered each visit).
    pub selector: String,
    /// Framework name: "onetrust", "cookiebot", "didomi", "quantcast", "truste", "generic".
    pub framework: String,
    /// 0.0-1.0. Above TRUST_THRESHOLD → auto-applied. Below EVICT_THRESHOLD → evicted.
    pub confidence: f64,
    /// Epoch seconds of last successful validation.
    pub last_validated: u64,
    #[serde(default)]
    pub success_count: u32,
    #[serde(default)]
    pub fail_count: u32,
}

/// EWMA of page settle time and network-drain profile for a domain.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimingKnowledge {
    /// Exponentially-weighted moving average of settle duration (ms).
    pub settle_ms: u64,
    #[serde(default)]
    pub sample_count: u32,
    /// Consecutive navigations where DOM settled cleanly while `in_flight`
    /// plateaued > 0 with zero completions (persistent WS/SSE/beacons).
    #[serde(default)]
    pub net_plateau_streak: u32,
}

/// Observed bot detection risk for a domain.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum BotRiskLevel {
    #[default]
    Unknown,
    Low,
    Medium,
    Heavy,
}

// ── Global stats ──────────────────────────────────────────────────────

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GlobalStats {
    #[serde(default)]
    pub total_navigations: u32,
    #[serde(default)]
    pub total_consent_dismissed: u32,
    #[serde(default)]
    pub total_blocks_detected: u32,
    #[serde(default)]
    pub total_challenges_solved: u32,
    #[serde(default)]
    pub total_chrome_folded: u64,
}

// ── Behavioral profile ────────────────────────────────────────────────

/// Persistent biometric parameters — the browser's behavioral "personality".
/// Generated once with small random variations around the defaults, stored,
/// reused forever. Makes behavioral identity stable across sessions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BehavioralProfile {
    #[serde(default = "default_click_precision")]
    pub click_precision: f64,
    #[serde(default = "default_curve_factor")]
    pub curve_factor: f64,
    #[serde(default = "default_typing_mean")]
    pub typing_mean_ms: f64,
    #[serde(default = "default_typing_sigma")]
    pub typing_sigma: f64,
    #[serde(default = "default_gap_mean")]
    pub action_gap_mean_ms: f64,
    #[serde(default = "default_gap_sigma")]
    pub action_gap_sigma: f64,
    #[serde(default = "default_overshoot_min")]
    pub overshoot_min: i64,
    #[serde(default = "default_overshoot_max")]
    pub overshoot_max: i64,
    #[serde(default = "default_hum_mean")]
    pub hum_interval_ms: f64,
    /// Timing-profile version. Bumped when the generated speed baseline
    /// changes; older behavior.json files are rescaled on load (see `migrate`).
    #[serde(default)]
    pub version: u32,
}

fn default_click_precision() -> f64 {
    2.5
}
fn default_curve_factor() -> f64 {
    0.15
}
fn default_typing_mean() -> f64 {
    50.0
}
fn default_typing_sigma() -> f64 {
    0.3
}
fn default_gap_mean() -> f64 {
    400.0
}
fn default_gap_sigma() -> f64 {
    0.35
}
fn default_overshoot_min() -> i64 {
    5
}
fn default_overshoot_max() -> i64 {
    15
}
fn default_hum_mean() -> f64 {
    2000.0
}

/// Current timing baseline version. Bump when generated speed parameters
/// change; older behavior.json files are rescaled on load (see `migrate`).
const BEHAVIOR_VERSION: u32 = 2;

/// One-time load. Thread-safe. Read-only after init.
pub static BEHAVIOR: LazyLock<BehavioralProfile> = LazyLock::new(BehavioralProfile::load_or_create);

impl BehavioralProfile {
    fn path() -> PathBuf {
        knowledge_dir().join("behavior.json")
    }

    /// Load from disk, or generate+persist a new one with small random variations.
    /// Validates and clamps all fields to sane ranges.
    fn load_or_create() -> BehavioralProfile {
        let p = Self::path();
        if let Ok(content) = std::fs::read_to_string(&p) {
            if let Ok(bp) = serde_json::from_str::<BehavioralProfile>(&content) {
                let was = bp.version;
                let bp = bp.migrate().clamped();
                if bp.version != was {
                    // Persist the one-time rescale so it doesn't re-run.
                    let _ = crate::platform::secure_write_file(
                        &p,
                        serde_json::to_string_pretty(&bp)
                            .unwrap_or_default()
                            .as_bytes(),
                    );
                }
                return bp;
            }
            eprintln!("[knowledge] corrupted behavior.json — regenerating");
            let _ = std::fs::remove_file(&p);
        }
        let bp = Self::generate();
        let _ = crate::platform::secure_create_dir_all(&knowledge_dir());
        let _ = crate::platform::secure_write_file(
            &p,
            serde_json::to_string_pretty(&bp)
                .unwrap_or_default()
                .as_bytes(),
        );
        eprintln!("[knowledge] generated behavioral profile");
        bp
    }

    /// Generate a new profile with small random variations around defaults.
    /// Each installation gets a slightly different "personality".
    fn generate() -> BehavioralProfile {
        let t = nanos();
        BehavioralProfile {
            click_precision: vary_f64(t, 2.5, 0.5), // 2.0-3.0
            curve_factor: vary_f64(t.wrapping_mul(3), 0.15, 0.03), // 0.12-0.18
            typing_mean_ms: vary_f64(t.wrapping_mul(5), 50.0, 8.0), // 42-58 (fast typist)
            typing_sigma: vary_f64(t.wrapping_mul(7), 0.3, 0.05), // 0.25-0.35
            action_gap_mean_ms: vary_f64(t.wrapping_mul(11), 400.0, 60.0), // 340-460
            action_gap_sigma: vary_f64(t.wrapping_mul(13), 0.35, 0.05), // 0.30-0.40
            overshoot_min: 5,
            overshoot_max: vary_i64(t.wrapping_mul(17), 15, 3), // 12-18
            hum_interval_ms: vary_f64(t.wrapping_mul(19), 2000.0, 300.0), // 1700-2300
            version: BEHAVIOR_VERSION,
        }
    }

    /// Rescale timing fields of pre-v2 profiles onto the fast-human band.
    /// Maps the old generation distribution (75-105ms/char) linearly onto
    /// the new one (42-58) so every install keeps its relative personality
    /// while shedding the old self-imposed slowness.
    fn migrate(mut self) -> BehavioralProfile {
        if self.version < 2 {
            self.typing_mean_ms = 50.0 + (self.typing_mean_ms - 90.0) * (8.0 / 15.0);
            self.version = 2;
        }
        self
    }

    /// Clamp all fields to sane human-like ranges. Protects against corrupted files.
    fn clamped(self) -> BehavioralProfile {
        BehavioralProfile {
            click_precision: self.click_precision.clamp(1.0, 5.0),
            curve_factor: self.curve_factor.clamp(0.05, 0.3),
            typing_mean_ms: self.typing_mean_ms.clamp(38.0, 80.0),
            typing_sigma: self.typing_sigma.clamp(0.1, 0.6),
            action_gap_mean_ms: self.action_gap_mean_ms.clamp(200.0, 800.0),
            action_gap_sigma: self.action_gap_sigma.clamp(0.1, 0.6),
            overshoot_min: self.overshoot_min.clamp(2, 10),
            overshoot_max: self.overshoot_max.clamp(8, 25),
            hum_interval_ms: self.hum_interval_ms.clamp(1000.0, 4000.0),
            version: self.version,
        }
    }
}

fn nanos() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(1)
}

fn vary_f64(seed: u64, base: f64, range: f64) -> f64 {
    let t = ((seed % 10000) as f64) / 10000.0;
    base + (t - 0.5) * 2.0 * range
}

fn vary_i64(seed: u64, base: i64, range: i64) -> i64 {
    let t = (seed % 10000) as i64;
    base + ((t - 5000) * 2 * range) / 10000
}

// ── KnowledgeBase ──────────────────────────────────────────────────────

/// In-memory knowledge base. Loaded at startup, synced on shutdown + periodically.
/// Wrapped in `Arc<Mutex<>>` by the caller for shared access.
#[derive(Debug, Clone, Default)]
pub struct KnowledgeBase {
    pub domains: HashMap<String, DomainKnowledge>,
    pub stats: GlobalStats,
    dirty: bool,
    /// Domains changed since the last sync: the only files sync writes.
    changed: HashSet<String>,
    /// Domains evicted since the last sync: their files are deleted.
    evicted: HashSet<String>,
    /// In-memory single-path chrome candidates per domain: `hash -> first path seen`.
    /// Never persisted; a link only promotes to `DomainKnowledge.chrome` once it
    /// appears identically on a SECOND distinct path of the same domain.
    chrome_candidates: HashMap<String, HashMap<u64, String>>,
}

impl KnowledgeBase {
    /// Load all domain knowledge + stats from disk. Corruption-tolerant:
    /// corrupted files are deleted and skipped. Missing dir → empty KB.
    pub fn load() -> KnowledgeBase {
        Self::load_from(&knowledge_dir())
    }

    fn load_from(root: &Path) -> KnowledgeBase {
        let mut kb = KnowledgeBase::default();
        let dir = root.join("domains");
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => return kb,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("tmp") {
                let _ = std::fs::remove_file(&path);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            match std::fs::read_to_string(&path) {
                Ok(content) => match serde_json::from_str::<DomainKnowledge>(&content) {
                    Ok(dk) => {
                        if let Some(name) = path.file_stem().and_then(|s| s.to_str()) {
                            kb.domains.insert(name.to_string(), dk);
                        }
                    }
                    Err(_) => {
                        eprintln!(
                            "[knowledge] corrupted domain file {} — deleting",
                            path.display()
                        );
                        let _ = std::fs::remove_file(&path);
                    }
                },
                Err(_) => continue,
            }
        }
        // Load stats.
        let stats_path = root.join("stats.json");
        if let Ok(content) = std::fs::read_to_string(&stats_path) {
            if let Ok(stats) = serde_json::from_str::<GlobalStats>(&content) {
                kb.stats = stats;
            }
        }
        kb.pre_seed();
        kb
    }

    /// Pre-seed known domain knowledge for major sites. Only adds entries
    /// that don't already exist — never overwrites user-learned data.
    /// Pre-seeded entries start at TRUST_THRESHOLD so they're auto-applied
    /// immediately. If the selector is wrong or stale, the confidence system
    /// handles it (downgrade, eviction, fallback to full detection).
    fn pre_seed(&mut self) {
        let now = now_secs();
        // Amazon EU cookie consent (same selector across all Amazon EU TLDs).
        for domain in &[
            "amazon.com",
            "amazon.co.uk",
            "amazon.de",
            "amazon.fr",
            "amazon.it",
            "amazon.es",
            "amazon.nl",
        ] {
            let need = match self.domains.get(*domain) {
                None => true,
                Some(dk) => dk.consent.is_none(),
            };
            if need {
                let dk = self.domains.entry(domain.to_string()).or_default();
                dk.consent = Some(ConsentKnowledge {
                    selector: "#sp-cc-rejectall-link".to_string(),
                    framework: "amazon".to_string(),
                    confidence: TRUST_THRESHOLD,
                    last_validated: now,
                    success_count: 0,
                    fail_count: 0,
                });
                dk.last_visit = now;
                self.touch(domain);
            }
        }
    }

    /// Mark a domain for the next sync.
    fn touch(&mut self, domain: &str) {
        if self.domains.contains_key(domain) {
            self.evicted.remove(domain);
            self.changed.insert(domain.to_string());
            self.dirty = true;
        }
    }

    /// Atomically write changed domain knowledge + stats to disk.
    /// Called on shutdown and periodically (every 60s). Best-effort.
    pub fn sync(&mut self) {
        self.sync_to(&knowledge_dir());
    }

    fn sync_to(&mut self, root: &Path) {
        if !self.dirty {
            return;
        }
        let dir = root.join("domains");
        let _ = crate::platform::secure_create_dir_all(&dir);

        // Write only the domains that changed. Pass the final path directly to
        // `secure_write_file` (which already creates a unique temp file, fsyncs,
        // and atomically renames into place) so we avoid double-fsyncs and never
        // race with another process's `load_from` sweeping `*.tmp`.
        let mut failed = HashSet::new();
        for domain in std::mem::take(&mut self.changed) {
            let Some(dk) = self.domains.get(&domain) else {
                continue;
            };
            let safe = sanitize_domain_filename(&domain);
            if safe.is_empty() {
                continue;
            }
            let path = dir.join(format!("{safe}.json"));
            let written = serde_json::to_string_pretty(dk).is_ok_and(|json| {
                crate::platform::secure_write_file(&path, json.as_bytes()).is_ok()
            });
            if !written {
                failed.insert(domain);
            }
        }
        // An evicted domain's file must go too, or it reloads at the next
        // start and MAX_DOMAINS never bounds the store on disk.
        for domain in std::mem::take(&mut self.evicted) {
            let safe = sanitize_domain_filename(&domain);
            if safe.is_empty() {
                continue;
            }
            let path = dir.join(format!("{safe}.json"));
            if let Err(e) = std::fs::remove_file(&path) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    self.evicted.insert(domain);
                }
            }
        }

        // Write stats.
        let stats_path = root.join("stats.json");
        if let Ok(json) = serde_json::to_string_pretty(&self.stats) {
            let _ = crate::platform::secure_write_file(&stats_path, json.as_bytes());
        }
        self.dirty = !failed.is_empty() || !self.evicted.is_empty();
        self.changed = failed;
    }

    /// Evict stale/low-confidence entries. Called during sync.
    pub fn prune(&mut self) {
        let now = now_secs();
        let evict_age = EVICT_AGE_DAYS * 86400;
        let stale_domain_age = 180 * 86400;
        let mut evicted = Vec::new();
        self.domains.retain(|domain, dk| {
            let consent_ok = dk.consent.as_ref().is_some_and(|c| {
                c.confidence >= EVICT_THRESHOLD || now.saturating_sub(c.last_validated) < evict_age
            });
            let domain_fresh = dk.visit_count > 0 && now.saturating_sub(dk.last_visit) < evict_age;
            let timing_fresh = dk.timing.is_some()
                && (dk.last_visit == 0 || now.saturating_sub(dk.last_visit) < stale_domain_age);
            let keep = consent_ok || domain_fresh || dk.block_config.is_some() || timing_fresh;
            if !keep {
                evicted.push(domain.clone());
            }
            keep
        });
        // Hard cap: if still too many, evict lowest-value.
        if self.domains.len() > MAX_DOMAINS {
            let mut entries: Vec<_> = self
                .domains
                .iter()
                .map(|(k, v)| (k.clone(), v.visit_count, v.last_visit))
                .collect();
            entries.sort_by_key(|&(_, visits, last)| (visits, last));
            let to_evict = self.domains.len() - MAX_DOMAINS;
            for (k, _, _) in entries.into_iter().take(to_evict) {
                self.domains.remove(&k);
                evicted.push(k);
            }
        }
        for domain in evicted {
            self.changed.remove(&domain);
            self.evicted.insert(domain);
            self.dirty = true;
        }
    }

    // ── Consent knowledge ─────────────────────────────────────────────

    /// Get trusted consent knowledge for a domain. Returns None if no
    /// consent knowledge or confidence below TRUST_THRESHOLD.
    pub fn get_consent(&self, domain: &str) -> Option<&ConsentKnowledge> {
        self.domains
            .get(domain)
            .and_then(|d| d.consent.as_ref())
            .filter(|c| c.confidence >= TRUST_THRESHOLD && !c.selector.is_empty())
    }

    /// Learn a consent selector from a successful dismissal.
    /// If we already have knowledge for this domain, update it (new selector wins).
    pub fn learn_consent(&mut self, domain: &str, selector: &str, framework: &str) {
        if selector.is_empty() {
            return; // generic match — not stable enough to persist
        }
        let now = now_secs();
        let dk = self.domains.entry(domain.to_string()).or_default();
        match &dk.consent {
            Some(existing) if existing.selector == selector => {
                // Same selector confirmed — bump confidence.
                let mut c = existing.clone();
                c.confidence = (c.confidence + SUCCESS_INCREMENT).min(1.0);
                c.success_count += 1;
                c.last_validated = now;
                dk.consent = Some(c);
            }
            _ => {
                // New or changed selector — start fresh.
                dk.consent = Some(ConsentKnowledge {
                    selector: selector.to_string(),
                    framework: framework.to_string(),
                    confidence: INITIAL_CONFIDENCE,
                    last_validated: now,
                    success_count: 1,
                    fail_count: 0,
                });
            }
        }
        dk.last_visit = now;
        self.touch(domain);
    }

    /// Downgrade consent confidence after a failed application.
    pub fn downgrade_consent(&mut self, domain: &str) {
        let now = now_secs();
        if let Some(dk) = self.domains.get_mut(domain) {
            if let Some(c) = &mut dk.consent {
                c.confidence = (c.confidence - FAIL_DECREMENT).max(0.0);
                c.fail_count += 1;
                c.last_validated = now;
                if c.confidence < EVICT_THRESHOLD {
                    dk.consent = None;
                }
            }
        }
        self.touch(domain);
    }

    // ── Block config knowledge ────────────────────────────────────────

    /// Get stored block config for a domain.
    pub fn get_block_config(&self, domain: &str) -> Option<&str> {
        self.domains
            .get(domain)
            .and_then(|d| d.block_config.as_deref())
            .filter(|s| !s.trim().is_empty())
    }

    /// Learn block config from agent's explicit setting. Empty/whitespace
    /// erases the stored config (`None`) so stale domains can still be pruned.
    pub fn learn_block_config(&mut self, domain: &str, classes: &str) {
        let now = now_secs();
        let dk = self.domains.entry(domain.to_string()).or_default();
        let trimmed = classes.trim();
        dk.block_config = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
        dk.last_visit = now;
        self.touch(domain);
    }

    // ── Timing & network-drain knowledge ──────────────────────────────

    /// Get stored settle time for a domain (only once at least one real sample exists).
    pub fn get_settle_ms(&self, domain: &str) -> Option<u64> {
        self.domains
            .get(domain)
            .and_then(|d| d.timing.as_ref())
            .filter(|t| t.sample_count > 0)
            .map(|t| t.settle_ms)
    }

    /// True when this domain repeatedly holds persistent in-flight connections
    /// (WS/SSE/analytics beacons) after DOM quiet. Callers tighten the drain
    /// plateau grace without skipping active request completions.
    pub fn is_chirpy(&self, domain: &str) -> bool {
        self.domains
            .get(domain)
            .and_then(|d| d.timing.as_ref())
            .is_some_and(|t| t.net_plateau_streak >= CHIRPY_STREAK_THRESHOLD)
    }

    /// Update timing EWMA with a new settle duration sample.
    pub fn update_timing(&mut self, domain: &str, settle_ms: u64) {
        let now = now_secs();
        let dk = self.domains.entry(domain.to_string()).or_default();
        dk.timing = Some(match &dk.timing {
            Some(t) if t.sample_count > 0 => {
                let ewma = (TIMING_ALPHA * settle_ms as f64
                    + (1.0 - TIMING_ALPHA) * t.settle_ms as f64) as u64;
                TimingKnowledge {
                    settle_ms: ewma,
                    sample_count: t.sample_count + 1,
                    net_plateau_streak: t.net_plateau_streak,
                }
            }
            Some(t) => TimingKnowledge {
                // `record_net_drain` may have created a 0-sample placeholder;
                // do not blend the first real sample with 0.
                settle_ms,
                sample_count: 1,
                net_plateau_streak: t.net_plateau_streak,
            },
            None => TimingKnowledge {
                settle_ms,
                sample_count: 1,
                net_plateau_streak: 0,
            },
        });
        dk.last_visit = now;
        self.touch(domain);
    }

    /// Record whether this navigation's network drain plateaued on persistent
    /// open connections (`plateaued = true`) or drained cleanly to zero (`false`).
    pub fn record_net_drain(&mut self, domain: &str, plateaued: bool) {
        if domain.is_empty() {
            return;
        }
        let now = now_secs();
        let dk = self.domains.entry(domain.to_string()).or_default();
        let prev = dk
            .timing
            .as_ref()
            .map(|t| t.net_plateau_streak)
            .unwrap_or(0);
        let next = if plateaued {
            prev.saturating_add(1).min(10)
        } else {
            0
        };
        if next == prev && dk.timing.is_some() {
            return;
        }
        dk.timing = Some(match &dk.timing {
            Some(t) => TimingKnowledge {
                settle_ms: t.settle_ms,
                sample_count: t.sample_count,
                net_plateau_streak: next,
            },
            None => TimingKnowledge {
                settle_ms: 0,
                sample_count: 0,
                net_plateau_streak: next,
            },
        });
        dk.last_visit = now;
        self.touch(domain);
    }

    // ── Site chrome knowledge (zero-staleness live folding) ───────────

    /// Return the currently confirmed repeated-chrome link hashes for a domain.
    pub fn confirmed_chrome_hashes(&self, domain: &str) -> HashSet<u64> {
        self.domains
            .get(domain)
            .map(|dk| dk.chrome.iter().map(|e| e.hash).collect())
            .unwrap_or_default()
    }

    /// Observe live `link` hashes on `url` for `domain`, promote hashes seen
    /// identically across >=2 distinct paths, decay missing confirmed entries
    /// (so redesigned menus never linger), and return the active confirmed set.
    pub fn observe_page_links(
        &mut self,
        domain: &str,
        url: &str,
        live_link_hashes: &[u64],
    ) -> HashSet<u64> {
        if domain.is_empty() || live_link_hashes.is_empty() {
            return HashSet::new();
        }
        let path = normalized_url_path(url);
        let live_set: HashSet<u64> = live_link_hashes.iter().copied().collect();
        let now = now_secs();
        let mut mutated = false;

        let confirmed_existing: HashSet<u64> = self
            .domains
            .get(domain)
            .map(|dk| dk.chrome.iter().map(|e| e.hash).collect())
            .unwrap_or_default();

        // Track candidates across distinct paths in this session.
        let mut newly_confirmed: Vec<u64> = Vec::new();
        {
            let cand_map = self
                .chrome_candidates
                .entry(domain.to_string())
                .or_default();
            for &h in &live_set {
                if confirmed_existing.contains(&h) {
                    cand_map.remove(&h);
                    continue;
                }
                match cand_map.get(&h) {
                    Some(first_path) if first_path != &path => {
                        newly_confirmed.push(h);
                        cand_map.remove(&h);
                    }
                    Some(_) => {}
                    None => {
                        if cand_map.len() < MAX_CHROME_CANDIDATES {
                            cand_map.insert(h, path.clone());
                        }
                    }
                }
            }
        }

        if !newly_confirmed.is_empty() || !confirmed_existing.is_empty() {
            let dk = self.domains.entry(domain.to_string()).or_default();
            // Update hit/miss state on already-confirmed entries.
            // Only charge misses on substantive pages (>=6 links) so an error
            // or login interstitial never wipes a site's real chrome memory.
            let substantive = live_set.len() >= 6;
            for entry in &mut dk.chrome {
                if live_set.contains(&entry.hash) {
                    if entry.misses != 0 || now.saturating_sub(entry.last_seen) > 3600 {
                        mutated = true;
                    }
                    entry.misses = 0;
                    entry.last_seen = now;
                } else if substantive {
                    entry.misses = entry.misses.saturating_add(1);
                    mutated = true;
                }
            }
            let before_len = dk.chrome.len();
            dk.chrome.retain(|e| e.misses < CHROME_EVICT_MISSES);
            if dk.chrome.len() != before_len {
                mutated = true;
            }
            for h in newly_confirmed {
                if !dk.chrome.iter().any(|e| e.hash == h) {
                    dk.chrome.push(ChromeEntry {
                        hash: h,
                        last_seen: now,
                        misses: 0,
                    });
                    mutated = true;
                }
            }
            if dk.chrome.len() > MAX_CHROME_PER_DOMAIN {
                dk.chrome.sort_by_key(|e| std::cmp::Reverse(e.last_seen));
                dk.chrome.truncate(MAX_CHROME_PER_DOMAIN);
                mutated = true;
            }
            if mutated {
                dk.last_visit = now;
                self.touch(domain);
            }
        }

        self.confirmed_chrome_hashes(domain)
    }

    // ── Bot risk ──────────────────────────────────────────────────────

    pub fn set_bot_risk(&mut self, domain: &str, risk: BotRiskLevel) {
        let now = now_secs();
        let dk = self.domains.entry(domain.to_string()).or_default();
        dk.bot_risk = risk;
        dk.last_visit = now;
        self.touch(domain);
    }

    /// Last observed bot-detection risk for a domain.
    pub fn get_bot_risk(&self, domain: &str) -> BotRiskLevel {
        self.domains
            .get(domain)
            .map(|d| d.bot_risk)
            .unwrap_or_default()
    }

    /// Raise (never lower) the recorded bot-detection risk for a domain.
    pub fn raise_bot_risk(&mut self, domain: &str, risk: BotRiskLevel) {
        if risk > self.get_bot_risk(domain) {
            self.set_bot_risk(domain, risk);
        }
    }

    /// Record an observed block wall or challenge: raises risk, resets clean
    /// streak, and timestamps `last_block_at` (used to gate future decay).
    pub fn record_block(&mut self, domain: &str, risk: BotRiskLevel) {
        if domain.is_empty() {
            return;
        }
        let now = now_secs();
        let dk = self.domains.entry(domain.to_string()).or_default();
        if risk > dk.bot_risk {
            dk.bot_risk = risk;
        }
        dk.clean_streak = 0;
        dk.last_block_at = now;
        dk.last_visit = now;
        self.touch(domain);
    }

    /// Record a clean navigation (no block wall, no challenge). After enough
    /// consecutive clean visits AND cooldown since the last block, steps down
    /// `Heavy -> Medium` or `Medium -> Low` so one-time cold-profile blocks do
    /// not permanently penalize a domain.
    pub fn record_clean_visit(&mut self, domain: &str) {
        if domain.is_empty() {
            return;
        }
        let now = now_secs();
        let Some(dk) = self.domains.get_mut(domain) else {
            return;
        };
        if dk.bot_risk <= BotRiskLevel::Low {
            return;
        }
        dk.clean_streak = dk.clean_streak.saturating_add(1);
        if dk.clean_streak >= CLEAN_DECAY_VISITS
            && now.saturating_sub(dk.last_block_at) >= CLEAN_DECAY_COOLDOWN_SECS
        {
            dk.bot_risk = match dk.bot_risk {
                BotRiskLevel::Heavy => BotRiskLevel::Medium,
                BotRiskLevel::Medium => BotRiskLevel::Low,
                other => other,
            };
            dk.clean_streak = 0;
        }
        dk.last_visit = now;
        self.touch(domain);
    }

    // ── Visit tracking ────────────────────────────────────────────────

    pub fn record_visit(&mut self, domain: &str) {
        let now = now_secs();
        let dk = self.domains.entry(domain.to_string()).or_default();
        dk.visit_count += 1;
        dk.last_visit = now;
        self.touch(domain);
    }

    pub fn record_consent_dismissed(&mut self) {
        self.stats.total_consent_dismissed += 1;
        self.dirty = true;
    }

    pub fn record_block_detected(&mut self) {
        self.stats.total_blocks_detected += 1;
        self.dirty = true;
    }

    pub fn record_challenge_solved(&mut self) {
        self.stats.total_challenges_solved += 1;
        self.dirty = true;
    }

    pub fn record_chrome_folded(&mut self, count: usize) {
        if count > 0 {
            self.stats.total_chrome_folded =
                self.stats.total_chrome_folded.saturating_add(count as u64);
            self.dirty = true;
        }
    }

    pub fn record_navigation(&mut self) {
        self.stats.total_navigations += 1;
        self.dirty = true;
    }

    /// Compact summary for `bladebro doctor` (read-only).
    pub fn summary(&self) -> KnowledgeSummary {
        let mut consent_rules = 0usize;
        let mut chirpy_domains = 0usize;
        let mut chrome_domains = 0usize;
        let mut heavy_risk_domains = 0usize;
        for dk in self.domains.values() {
            if dk
                .consent
                .as_ref()
                .is_some_and(|c| c.confidence >= TRUST_THRESHOLD)
            {
                consent_rules += 1;
            }
            if dk
                .timing
                .as_ref()
                .is_some_and(|t| t.net_plateau_streak >= CHIRPY_STREAK_THRESHOLD)
            {
                chirpy_domains += 1;
            }
            if !dk.chrome.is_empty() {
                chrome_domains += 1;
            }
            if dk.bot_risk >= BotRiskLevel::Heavy {
                heavy_risk_domains += 1;
            }
        }
        KnowledgeSummary {
            domains: self.domains.len(),
            consent_rules,
            chirpy_domains,
            chrome_domains,
            heavy_risk_domains,
            total_navigations: self.stats.total_navigations,
            total_chrome_folded: self.stats.total_chrome_folded,
        }
    }
}

/// Read-only summary of what the self-improvement engine has accumulated.
#[derive(Debug, Clone, Default)]
pub struct KnowledgeSummary {
    pub domains: usize,
    pub consent_rules: usize,
    pub chirpy_domains: usize,
    pub chrome_domains: usize,
    pub heavy_risk_domains: usize,
    pub total_navigations: u32,
    pub total_chrome_folded: u64,
}

/// Deterministic FNV-1a 64-bit hash of a live link's `(role, name, href)` for
/// zero-staleness repeated site-chrome detection. Returns `None` for non-links
/// or links missing a name or href, so dynamic/unnamed controls are never folded.
pub fn link_chrome_hash(role: &str, name: &str, href: Option<&str>) -> Option<u64> {
    if role != "link" {
        return None;
    }
    let name = name.trim();
    let href = href?.trim();
    if name.is_empty() || href.is_empty() {
        return None;
    }
    // Strip volatile in-page fragment only; keep full origin/path/query so any
    // link whose destination or text changed today immediately misses the hash.
    let clean_href = href.split('#').next().unwrap_or(href);
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name
        .as_bytes()
        .iter()
        .chain([0u8].iter())
        .chain(clean_href.as_bytes().iter())
    {
        h ^= *byte as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    Some(h)
}

/// Normalized URL path (scheme+host+path, no query or fragment) used to ensure
/// a link is only promoted to site chrome when seen on >=2 distinct paths.
fn normalized_url_path(url: &str) -> String {
    let base = url.split(['?', '#']).next().unwrap_or(url);
    base.trim_end_matches('/').to_ascii_lowercase()
}

/// Pacing multiplier derived from a domain's learned bot-detection risk.
/// Heavy behavioral detectors (DataDome/PerimeterX/Akamai) get extra human
/// patience; low/unknown domains keep the fast human baseline.
pub fn pacing_multiplier(risk: BotRiskLevel) -> f64 {
    match risk {
        BotRiskLevel::Heavy => 1.45,
        BotRiskLevel::Medium => 1.15,
        BotRiskLevel::Low | BotRiskLevel::Unknown => 1.0,
    }
}

/// Vendor → severity for observed block pages. Heavy vendors ring the
/// bell that this domain actively fights automation; the level scales
/// challenge patience and is persisted per domain.
pub fn vendor_risk(vendor: &str) -> BotRiskLevel {
    match vendor {
        "datadome" | "akamai" | "perimeterx" => BotRiskLevel::Heavy,
        "cloudflare" | "recaptcha" | "reddit" | "reddit-humanity" => BotRiskLevel::Medium,
        "js-challenge" | "rate-limit" => BotRiskLevel::Low,
        _ => BotRiskLevel::Medium,
    }
}

/// Navigation settle cap from learned per-domain timing. Unknown domains
/// keep the 2.5s default; known domains get headroom proportional to
/// their observed settle (bounded 2.5-6s) so slow SPAs finish quieting.
pub fn nav_settle_cap_ms(learned: Option<u64>) -> u64 {
    learned
        .map(|ms| ms.saturating_mul(2).clamp(2500, 6000))
        .unwrap_or(2500)
}

/// Infer the consent framework from a CSS selector.
/// Used by `learn_consent_result` — the caller doesn't need to know the framework.
fn infer_consent_framework(selector: &str) -> &'static str {
    let s = selector.to_ascii_lowercase();
    if s.contains("onetrust") {
        "onetrust"
    } else if s.contains("cookiebot") {
        "cookiebot"
    } else if s.contains("didomi") {
        "didomi"
    } else if s.contains("qc-cmp") {
        "quantcast"
    } else if s.contains("truste") {
        "truste"
    } else if s.contains("sp-cc") {
        "amazon"
    } else if s.contains("cky-btn") {
        "cookieyes"
    } else if s.contains("fc-cta") {
        "funding-choices"
    } else if s.contains("cmplz") {
        "complianz"
    } else if s.contains("osano") {
        "osano"
    } else if s.contains("cm-btn") {
        "klaro"
    } else if s.contains("uc-") {
        "usercentrics"
    } else if s.contains("cn-") {
        "cookie-notice"
    } else {
        "generic"
    }
}

// ── Host launch learning (GL stage preference) ────────────────────────

/// Remembered working GL stage for this host + Chrome binary + display mode.
/// Avoids wasting 3-12s on failed GL-stage relaunches on VMs/containers/odd
/// GPU stacks, while auto-invalidating whenever Chrome is upgraded or after
/// 7 days on software fallback (so hardware GL is re-probed periodically).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct HostLaunchKnowledge {
    chrome_path: String,
    chrome_mtime: u64,
    headful: bool,
    gl_stage: String,
    hardware: bool,
    updated_at: u64,
}

fn file_mtime_secs(path: &str) -> u64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn gl_stage_to_str(stage: crate::browser::GlStage) -> &'static str {
    match stage {
        crate::browser::GlStage::NativeGlEgl => "gl-egl",
        crate::browser::GlStage::NativeGl => "gl",
        crate::browser::GlStage::SwiftShader => "swiftshader",
    }
}

fn gl_stage_from_str(s: &str) -> Option<crate::browser::GlStage> {
    match s {
        "gl-egl" => Some(crate::browser::GlStage::NativeGlEgl),
        "gl" => Some(crate::browser::GlStage::NativeGl),
        "swiftshader" => Some(crate::browser::GlStage::SwiftShader),
        _ => None,
    }
}

fn preferred_gl_stage_from(
    root: &Path,
    chrome_path: &str,
    chrome_mtime: u64,
    headful: bool,
    now: u64,
) -> Option<crate::browser::GlStage> {
    let p = root.join("host_launch.json");
    let content = std::fs::read_to_string(&p).ok()?;
    let h: HostLaunchKnowledge = match serde_json::from_str(&content) {
        Ok(v) => v,
        Err(_) => {
            let _ = std::fs::remove_file(&p);
            return None;
        }
    };
    if h.chrome_path != chrome_path || h.chrome_mtime != chrome_mtime || h.headful != headful {
        return None;
    }
    if !h.hardware && now.saturating_sub(h.updated_at) >= SOFTWARE_GL_TTL_SECS {
        return None;
    }
    gl_stage_from_str(&h.gl_stage)
}

fn record_working_gl_stage_to(
    root: &Path,
    chrome_path: &str,
    chrome_mtime: u64,
    headful: bool,
    stage: crate::browser::GlStage,
    hardware: bool,
    now: u64,
) {
    let p = root.join("host_launch.json");
    let stage_str = gl_stage_to_str(stage).to_string();
    if let Ok(existing) = std::fs::read_to_string(&p) {
        if let Ok(cur) = serde_json::from_str::<HostLaunchKnowledge>(&existing) {
            if cur.chrome_path == chrome_path
                && cur.chrome_mtime == chrome_mtime
                && cur.headful == headful
                && cur.gl_stage == stage_str
                && cur.hardware == hardware
                && now.saturating_sub(cur.updated_at) < 86_400
            {
                return;
            }
        }
    }
    let rec = HostLaunchKnowledge {
        chrome_path: chrome_path.to_string(),
        chrome_mtime,
        headful,
        gl_stage: stage_str,
        hardware,
        updated_at: now,
    };
    let _ = crate::platform::secure_create_dir_all(root);
    if let Ok(json) = serde_json::to_string_pretty(&rec) {
        let _ = crate::platform::secure_write_file(&p, json.as_bytes());
    }
}

/// Keep domain filenames safe on Linux, macOS, and Windows (no path separators,
/// query/bracket chars, or `..`).
fn sanitize_domain_filename(domain: &str) -> String {
    let cleaned: String = domain
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." || cleaned.contains("..") {
        String::new()
    } else {
        cleaned
    }
}

/// Return the remembered working GL stage for this Chrome binary + display mode,
/// or `None` if unknown, binary upgraded, or software TTL expired.
pub fn preferred_gl_stage(chrome_path: &str, headful: bool) -> Option<crate::browser::GlStage> {
    preferred_gl_stage_from(
        &knowledge_dir(),
        chrome_path,
        file_mtime_secs(chrome_path),
        headful,
        now_secs(),
    )
}

/// Persist the GL stage that passed the live WebGL healthcheck on this host.
pub fn record_working_gl_stage(
    chrome_path: &str,
    headful: bool,
    stage: crate::browser::GlStage,
    hardware: bool,
) {
    record_working_gl_stage_to(
        &knowledge_dir(),
        chrome_path,
        file_mtime_secs(chrome_path),
        headful,
        stage,
        hardware,
        now_secs(),
    );
}

impl KnowledgeBase {
    /// Learn a consent selector from a successful dismissal.
    /// Infers the framework from the selector. Ignores "generic" results.
    pub fn learn_consent_result(&mut self, domain: &str, selector: &str) {
        if selector.is_empty() || selector == "generic" {
            return;
        }
        let framework = infer_consent_framework(selector);
        self.learn_consent(domain, selector, framework);
    }
}

/// Extract the registrable domain from a full URL.
/// "https://www.example.co.uk/path" → "example.co.uk"
pub fn domain_from_url(url: &str) -> String {
    // Only HTTP(S) URLs have a registrable domain.
    // Non-HTTP schemes (about, data, chrome, file) return empty.
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return String::new();
    }
    let host = crate::page::intercept::url_host(url);
    if host.is_empty() {
        return String::new();
    }
    crate::page::intercept::registrable_domain(&host)
}

fn knowledge_dir() -> PathBuf {
    platform::blade_dir().join("knowledge")
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ── Shared knowledge handle ────────────────────────────────────────────

/// Convenience type for the shared knowledge base used throughout the driver.
pub type SharedKnowledge = Arc<Mutex<KnowledgeBase>>;

/// Load a shared knowledge base from disk. Use at MCP session start.
pub fn load_shared() -> SharedKnowledge {
    Arc::new(Mutex::new(KnowledgeBase::load()))
}

// ── Tests ──────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consent_confidence_increases_on_success() {
        let mut kb = KnowledgeBase::default();
        kb.learn_consent("example.com", "#onetrust-reject-all-handler", "onetrust");
        let c = kb.get_consent("example.com");
        assert!(
            c.is_none(),
            "initial confidence 0.6 is below trust threshold 0.7"
        );
        // Simulate 3 more successes to reach trust threshold.
        for _ in 0..3 {
            kb.learn_consent("example.com", "#onetrust-reject-all-handler", "onetrust");
        }
        let c = kb
            .get_consent("example.com")
            .expect("should be trusted after 4 successes");
        assert!(
            (c.confidence - 0.75).abs() < 0.01,
            "confidence should be 0.75, got {}",
            c.confidence
        );
        assert_eq!(c.success_count, 4);
    }

    #[test]
    fn consent_confidence_decreases_on_failure() {
        let mut kb = KnowledgeBase::default();
        kb.learn_consent("example.com", "#btn", "generic");
        let initial = kb
            .domains
            .get("example.com")
            .unwrap()
            .consent
            .as_ref()
            .unwrap()
            .confidence;
        kb.downgrade_consent("example.com");
        let after = kb
            .domains
            .get("example.com")
            .unwrap()
            .consent
            .as_ref()
            .unwrap()
            .confidence;
        assert!(
            after < initial,
            "confidence should decrease: {initial} → {after}"
        );
        assert_eq!(after, initial - FAIL_DECREMENT);
    }

    #[test]
    fn consent_evicted_on_low_confidence() {
        let mut kb = KnowledgeBase::default();
        kb.learn_consent("example.com", "#btn", "test");
        // Fail enough times to drop below EVICT_THRESHOLD.
        for _ in 0..5 {
            kb.downgrade_consent("example.com");
        }
        assert!(
            kb.domains.get("example.com").unwrap().consent.is_none(),
            "consent should be evicted after repeated failures"
        );
    }

    #[test]
    fn consent_changed_selector_replaces() {
        let mut kb = KnowledgeBase::default();
        kb.learn_consent("example.com", "#old-btn", "onetrust");
        kb.learn_consent("example.com", "#new-btn", "onetrust");
        let c = kb
            .domains
            .get("example.com")
            .unwrap()
            .consent
            .as_ref()
            .unwrap();
        assert_eq!(c.selector, "#new-btn");
        assert_eq!(
            c.success_count, 1,
            "new selector should reset success count"
        );
        assert!(
            (c.confidence - INITIAL_CONFIDENCE).abs() < 0.01,
            "new selector starts at initial confidence"
        );
    }

    #[test]
    fn empty_selector_not_learned() {
        let mut kb = KnowledgeBase::default();
        kb.learn_consent("example.com", "", "generic");
        assert!(
            !kb.domains.contains_key("example.com") || kb.domains["example.com"].consent.is_none(),
            "empty selector should not be stored"
        );
    }

    #[test]
    fn timing_ewma_converges() {
        let mut kb = KnowledgeBase::default();
        // Feed 10 samples of 1000ms; EWMA should converge toward 1000.
        for _ in 0..10 {
            kb.update_timing("example.com", 1000);
        }
        let t = kb.get_settle_ms("example.com").unwrap();
        assert!(
            (t as i64 - 1000).abs() < 50,
            "EWMA should converge to ~1000ms, got {t}"
        );
    }

    #[test]
    fn timing_ewma_weights_recent() {
        let mut kb = KnowledgeBase::default();
        kb.update_timing("example.com", 2000);
        kb.update_timing("example.com", 1000);
        let t = kb.get_settle_ms("example.com").unwrap();
        // Alpha=0.3: 0.3*1000 + 0.7*2000 = 1700
        assert_eq!(
            t, 1700,
            "EWMA should weight recent sample: expected 1700, got {t}"
        );
    }

    #[test]
    fn block_config_learned_and_retrieved() {
        let mut kb = KnowledgeBase::default();
        kb.learn_block_config("example.com", "images,fonts,trackers");
        assert_eq!(
            kb.get_block_config("example.com"),
            Some("images,fonts,trackers")
        );
    }

    #[test]
    fn visit_count_increments() {
        let mut kb = KnowledgeBase::default();
        kb.record_visit("example.com");
        kb.record_visit("example.com");
        kb.record_visit("example.com");
        assert_eq!(kb.domains.get("example.com").unwrap().visit_count, 3);
    }

    #[test]
    fn domain_from_url_extracts_registrable_domain() {
        assert_eq!(
            domain_from_url("https://www.example.com/path"),
            "example.com"
        );
        assert_eq!(
            domain_from_url("https://example.co.uk/page?q=1"),
            "example.co.uk"
        );
        assert_eq!(domain_from_url("https://sub.example.com/"), "example.com");
        assert_eq!(domain_from_url("http://localhost:3000"), "localhost");
        assert_eq!(domain_from_url("about:blank"), "");
        assert_eq!(domain_from_url("data:text/html,<h1>hi</h1>"), "");
    }

    #[test]
    fn behavioral_profile_generates_in_range() {
        let bp = BehavioralProfile::generate();
        assert!(bp.click_precision >= 2.0 && bp.click_precision <= 3.0);
        assert!(bp.curve_factor >= 0.12 && bp.curve_factor <= 0.18);
        assert!(bp.typing_mean_ms >= 42.0 && bp.typing_mean_ms <= 58.0);
        assert_eq!(bp.version, 2);
        assert!(bp.overshoot_max >= 12 && bp.overshoot_max <= 18);
        assert!(bp.hum_interval_ms >= 1700.0 && bp.hum_interval_ms <= 2300.0);
    }

    #[test]
    fn behavioral_profile_clamps_extremes() {
        let bp = BehavioralProfile {
            click_precision: 100.0,
            curve_factor: -1.0,
            typing_mean_ms: 999.0,
            version: 0,
            typing_sigma: 99.0,
            action_gap_mean_ms: 9999.0,
            action_gap_sigma: 99.0,
            overshoot_min: -5,
            overshoot_max: 999,
            hum_interval_ms: 99999.0,
        };
        let c = bp.clamped();
        assert_eq!(c.click_precision, 5.0);
        assert_eq!(c.curve_factor, 0.05);
        assert_eq!(c.typing_mean_ms, 80.0);
        assert_eq!(c.overshoot_max, 25);
        assert_eq!(c.hum_interval_ms, 4000.0);
    }

    #[test]
    fn behavioral_profile_migrates_legacy_timing() {
        // Old range maps linearly: 75 -> 42, 90 -> 50, 105 -> 58.
        let fast = BehavioralProfile {
            typing_mean_ms: 75.0,
            version: 0,
            ..BehavioralProfile::generate()
        };
        let m = fast.migrate();
        assert_eq!(m.version, 2);
        assert!(
            (m.typing_mean_ms - 42.0).abs() < 0.001,
            "got {}",
            m.typing_mean_ms
        );
        let slow = BehavioralProfile {
            typing_mean_ms: 105.0,
            version: 0,
            ..BehavioralProfile::generate()
        };
        assert!((slow.migrate().typing_mean_ms - 58.0).abs() < 0.001);
        // Already-current profiles are untouched.
        let v2 = BehavioralProfile {
            typing_mean_ms: 47.3,
            version: 2,
            ..BehavioralProfile::generate()
        };
        assert!((v2.migrate().typing_mean_ms - 47.3).abs() < 0.001);
        // Migration runs BEFORE clamping: a corrupted 999 comes out clamped, not scaled.
        let corrupt = BehavioralProfile {
            typing_mean_ms: 999.0,
            version: 0,
            ..BehavioralProfile::generate()
        };
        assert_eq!(corrupt.migrate().clamped().typing_mean_ms, 80.0);
    }

    #[test]
    fn prune_evicts_old_low_confidence() {
        let mut kb = KnowledgeBase::default();
        // Domain with low-confidence consent and old last_visit.
        kb.domains.insert(
            "old.com".to_string(),
            DomainKnowledge {
                consent: Some(ConsentKnowledge {
                    selector: "#btn".into(),
                    framework: "test".into(),
                    confidence: 0.1,                         // below EVICT_THRESHOLD
                    last_validated: now_secs() - 60 * 86400, // 60 days ago
                    success_count: 1,
                    fail_count: 5,
                }),
                visit_count: 0,
                last_visit: now_secs() - 60 * 86400,
                ..Default::default()
            },
        );
        // Domain with high-confidence consent — should survive.
        kb.domains.insert(
            "good.com".to_string(),
            DomainKnowledge {
                consent: Some(ConsentKnowledge {
                    selector: "#btn".into(),
                    framework: "test".into(),
                    confidence: 0.9,
                    last_validated: now_secs(),
                    success_count: 10,
                    fail_count: 0,
                }),
                visit_count: 5,
                last_visit: now_secs(),
                ..Default::default()
            },
        );
        kb.prune();
        assert!(
            !kb.domains.contains_key("old.com"),
            "old low-confidence should be evicted"
        );
        assert!(
            kb.domains.contains_key("good.com"),
            "good high-confidence should survive"
        );
    }

    fn scratch_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("blade-kb-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("domains")).unwrap();
        root
    }

    fn domain_files(root: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(root.join("domains"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".json"))
            .collect();
        names.sort();
        names
    }

    /// The MAX_DOMAINS cap was enforced in memory only: evicted domains
    /// kept their files, came back at the next load, and the store grew on
    /// disk without bound.
    #[test]
    fn evicted_domains_do_not_reload() {
        let root = scratch_root("evict");
        let old = now_secs() - 90 * 86400;
        for i in 0..MAX_DOMAINS + 5 {
            let dk = DomainKnowledge {
                timing: Some(TimingKnowledge {
                    settle_ms: 500,
                    sample_count: 1,
                    net_plateau_streak: 0,
                }),
                visit_count: 1,
                last_visit: old + i as u64,
                ..Default::default()
            };
            std::fs::write(
                root.join("domains").join(format!("d{i}.test.json")),
                serde_json::to_vec(&dk).unwrap(),
            )
            .unwrap();
        }
        let mut kb = KnowledgeBase::load_from(&root);
        kb.prune();
        kb.sync_to(&root);
        assert_eq!(kb.domains.len(), MAX_DOMAINS);
        let files = domain_files(&root);
        assert_eq!(files.len(), MAX_DOMAINS, "evicted files must be deleted");
        assert!(!files.contains(&"d0.test.json".to_string()));
        let reloaded = KnowledgeBase::load_from(&root);
        assert!(!reloaded.domains.contains_key("d0.test"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Every sync (each 60 s tick and every stop) rewrote every domain file
    /// with two fsyncs each while holding the knowledge mutex. Only domains
    /// that changed since the last sync may be written.
    #[test]
    fn sync_writes_only_changed_domains() {
        let root = scratch_root("dirty");
        let mut kb = KnowledgeBase::load_from(&root);
        kb.record_visit("a.test");
        kb.record_visit("b.test");
        kb.prune();
        kb.sync_to(&root);
        // Mark b.test on disk; a sync that did not change b.test must not
        // rewrite it.
        let b = root.join("domains").join("b.test.json");
        let marker = DomainKnowledge {
            visit_count: 42,
            ..Default::default()
        };
        std::fs::write(&b, serde_json::to_vec(&marker).unwrap()).unwrap();
        kb.record_visit("a.test");
        kb.prune();
        kb.sync_to(&root);
        let read = |p: &Path| -> DomainKnowledge {
            serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()
        };
        assert_eq!(read(&b).visit_count, 42, "unchanged b.test was rewritten");
        assert_eq!(
            read(&root.join("domains").join("a.test.json")).visit_count,
            2
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn knowledge_base_roundtrip() {
        // NOTE: this test intentionally does NOT touch BLADE_HOME. Env vars
        // are process-global and mutations race with parallel tests reading
        // platform::blade_dir(); the BLADE_HOME resolution is covered by
        // platform::tests (pure resolver) instead.
        let mut kb = KnowledgeBase::default();
        kb.learn_consent("example.com", "#onetrust-reject-all-handler", "onetrust");
        kb.learn_block_config("example.com", "images,fonts");
        kb.update_timing("example.com", 800);
        kb.record_visit("example.com");

        // Verify the knowledge is stored in memory.
        let dk = kb.domains.get("example.com").unwrap();
        assert!(dk.consent.is_some());
        assert_eq!(dk.block_config.as_deref(), Some("images,fonts"));
        assert_eq!(dk.timing.as_ref().unwrap().settle_ms, 800);
        assert_eq!(dk.visit_count, 1);
    }

    #[test]
    fn pre_seed_amazon_consent() {
        let mut kb = KnowledgeBase::default();
        kb.pre_seed();
        // Amazon.com should have consent at trust threshold.
        let c = kb
            .get_consent("amazon.com")
            .expect("amazon.com should be pre-seeded");
        assert_eq!(c.selector, "#sp-cc-rejectall-link");
        assert_eq!(c.framework, "amazon");
        assert!(
            (c.confidence - 0.7).abs() < 0.01,
            "should start at trust threshold"
        );
        // Other Amazon TLDs should also be seeded.
        assert!(kb.get_consent("amazon.co.uk").is_some());
        assert!(kb.get_consent("amazon.de").is_some());
        assert!(kb.get_consent("amazon.fr").is_some());
    }

    #[test]
    fn pre_seed_does_not_overwrite_existing() {
        let mut kb = KnowledgeBase::default();
        // Simulate user-learned consent for amazon.com.
        kb.learn_consent("amazon.com", "#user-learned-btn", "test");
        kb.pre_seed();
        // Pre-seed should NOT overwrite the user-learned selector.
        let dk = kb.domains.get("amazon.com").unwrap();
        let c = dk.consent.as_ref().unwrap();
        assert_eq!(
            c.selector, "#user-learned-btn",
            "pre-seed should not overwrite existing"
        );
    }

    #[test]
    fn bot_risk_raises_but_never_lowers() {
        let mut kb = KnowledgeBase::default();
        kb.raise_bot_risk("example.com", BotRiskLevel::Heavy);
        kb.raise_bot_risk("example.com", BotRiskLevel::Low);
        assert_eq!(kb.get_bot_risk("example.com"), BotRiskLevel::Heavy);
        assert_eq!(kb.get_bot_risk("other.com"), BotRiskLevel::Unknown);
    }

    #[test]
    fn vendor_risk_mapping() {
        assert_eq!(vendor_risk("datadome"), BotRiskLevel::Heavy);
        assert_eq!(vendor_risk("akamai"), BotRiskLevel::Heavy);
        assert_eq!(vendor_risk("perimeterx"), BotRiskLevel::Heavy);
        assert_eq!(vendor_risk("cloudflare"), BotRiskLevel::Medium);
        assert_eq!(vendor_risk("recaptcha"), BotRiskLevel::Medium);
        assert_eq!(vendor_risk("reddit"), BotRiskLevel::Medium);
        assert_eq!(vendor_risk("reddit-humanity"), BotRiskLevel::Medium);
        assert_eq!(vendor_risk("js-challenge"), BotRiskLevel::Low);
        assert_eq!(vendor_risk("rate-limit"), BotRiskLevel::Low);
    }

    #[test]
    fn settle_cap_adapts_and_clamps() {
        assert_eq!(nav_settle_cap_ms(None), 2500);
        assert_eq!(nav_settle_cap_ms(Some(200)), 2500);
        assert_eq!(nav_settle_cap_ms(Some(900)), 2500);
        assert_eq!(nav_settle_cap_ms(Some(1400)), 2800);
        assert_eq!(nav_settle_cap_ms(Some(9000)), 6000);
    }

    #[test]
    fn cleared_block_config_is_not_returned() {
        let mut kb = KnowledgeBase::default();
        kb.learn_block_config("example.com", "images,fonts");
        assert_eq!(kb.get_block_config("example.com"), Some("images,fonts"));
        kb.learn_block_config("example.com", "");
        assert_eq!(
            kb.get_block_config("example.com"),
            None,
            "explicit clear must not read as a config"
        );
        assert!(
            kb.domains
                .get("example.com")
                .and_then(|d| d.block_config.as_ref())
                .is_none(),
            "cleared block_config must store None so prune() can evict"
        );
    }

    #[test]
    fn site_chrome_requires_distinct_paths_and_adapts_to_changes() {
        let mut kb = KnowledgeBase::default();
        let nav_home = link_chrome_hash("link", "Home", Some("https://shop.test/")).unwrap();
        let nav_books = link_chrome_hash("link", "Books", Some("https://shop.test/books")).unwrap();
        let prod_a = link_chrome_hash("link", "Dune", Some("https://shop.test/p/dune")).unwrap();
        let prod_b = link_chrome_hash("link", "1984", Some("https://shop.test/p/1984")).unwrap();

        // Reloading the SAME path must NEVER promote links to site chrome.
        let c1 = kb.observe_page_links(
            "shop.test",
            "https://shop.test/cat/a",
            &[nav_home, nav_books, prod_a],
        );
        assert!(c1.is_empty(), "first visit must not confirm chrome");
        let c2 = kb.observe_page_links(
            "shop.test",
            "https://shop.test/cat/a?page=2",
            &[nav_home, nav_books, prod_a],
        );
        assert!(
            c2.is_empty(),
            "same normalized path must not promote chrome"
        );

        // Visiting a second DISTINCT path promotes only the links repeated identically.
        let c3 = kb.observe_page_links(
            "shop.test",
            "https://shop.test/cat/b",
            &[nav_home, nav_books, prod_b],
        );
        assert!(c3.contains(&nav_home));
        assert!(c3.contains(&nav_books));
        assert!(!c3.contains(&prod_a), "page-specific link must stay live");
        assert!(!c3.contains(&prod_b), "page-specific link must stay live");

        // If a link's label or href changes today, its hash immediately misses!
        let nav_books_renamed =
            link_chrome_hash("link", "All Books (New)", Some("https://shop.test/books")).unwrap();
        assert!(!c3.contains(&nav_books_renamed));

        // Non-links are never hashed as site chrome.
        assert!(link_chrome_hash("button", "Add to cart", Some("/cart")).is_none());
        assert!(link_chrome_hash("textbox", "Search", None).is_none());

        // Redesign eviction: after CHROME_EVICT_MISSES substantive pages without
        // nav_home, it is evicted automatically.
        let other: Vec<u64> = (10..20)
            .map(|i| {
                link_chrome_hash("link", &format!("Item {i}"), Some(&format!("/i/{i}"))).unwrap()
            })
            .collect();
        for i in 0..CHROME_EVICT_MISSES {
            let mut page_links = vec![nav_books];
            page_links.extend_from_slice(&other);
            kb.observe_page_links(
                "shop.test",
                &format!("https://shop.test/redesign/{i}"),
                &page_links,
            );
        }
        let after = kb.confirmed_chrome_hashes("shop.test");
        assert!(
            !after.contains(&nav_home),
            "disappeared chrome link must evict after misses"
        );
        assert!(
            after.contains(&nav_books),
            "still-present chrome link stays"
        );
    }

    #[test]
    fn chirpy_network_streak_activates_and_resets_cleanly() {
        let mut kb = KnowledgeBase::default();
        assert!(!kb.is_chirpy("feed.test"));
        kb.record_net_drain("feed.test", true);
        assert!(
            !kb.is_chirpy("feed.test"),
            "one plateau is not enough to classify chirpy"
        );
        kb.record_net_drain("feed.test", true);
        assert!(
            kb.is_chirpy("feed.test"),
            "two consecutive plateaus confirm chirpy"
        );
        kb.record_net_drain("feed.test", false);
        assert!(
            !kb.is_chirpy("feed.test"),
            "a clean zero drain immediately resets chirpy"
        );
    }

    #[test]
    fn bot_risk_decays_only_after_clean_streak_and_cooldown() {
        let mut kb = KnowledgeBase::default();
        kb.record_block("strict.test", BotRiskLevel::Heavy);
        assert_eq!(kb.get_bot_risk("strict.test"), BotRiskLevel::Heavy);
        assert!((pacing_multiplier(BotRiskLevel::Heavy) - 1.45).abs() < 0.01);

        // Clean visits within 24h cooldown must NOT decay risk yet.
        for _ in 0..CLEAN_DECAY_VISITS {
            kb.record_clean_visit("strict.test");
        }
        assert_eq!(kb.get_bot_risk("strict.test"), BotRiskLevel::Heavy);

        // Simulate cooldown elapsed -> next clean visit steps Heavy -> Medium.
        kb.domains.get_mut("strict.test").unwrap().last_block_at =
            now_secs().saturating_sub(CLEAN_DECAY_COOLDOWN_SECS + 10);
        kb.record_clean_visit("strict.test");
        assert_eq!(kb.get_bot_risk("strict.test"), BotRiskLevel::Medium);
    }

    #[test]
    fn host_launch_gl_stage_persists_invalidates_on_upgrade_and_expires_software() {
        let root = scratch_root("hostgl");
        let now = 1_700_000_000u64;
        record_working_gl_stage_to(
            &root,
            "/usr/bin/chromium",
            12345,
            true,
            crate::browser::GlStage::NativeGl,
            true,
            now,
        );
        assert_eq!(
            preferred_gl_stage_from(&root, "/usr/bin/chromium", 12345, true, now + 100),
            Some(crate::browser::GlStage::NativeGl)
        );
        // Chrome upgrade (different mtime) invalidates immediately.
        assert_eq!(
            preferred_gl_stage_from(&root, "/usr/bin/chromium", 99999, true, now + 100),
            None
        );
        // Display mode change (headful -> headless) invalidates immediately.
        assert_eq!(
            preferred_gl_stage_from(&root, "/usr/bin/chromium", 12345, false, now + 100),
            None
        );
        // Software fallback expires after SOFTWARE_GL_TTL_SECS so hardware is re-probed.
        record_working_gl_stage_to(
            &root,
            "/usr/bin/chromium",
            12345,
            true,
            crate::browser::GlStage::SwiftShader,
            false,
            now,
        );
        assert_eq!(
            preferred_gl_stage_from(&root, "/usr/bin/chromium", 12345, true, now + 100),
            Some(crate::browser::GlStage::SwiftShader)
        );
        assert_eq!(
            preferred_gl_stage_from(
                &root,
                "/usr/bin/chromium",
                12345,
                true,
                now + SOFTWARE_GL_TTL_SECS + 1
            ),
            None
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
