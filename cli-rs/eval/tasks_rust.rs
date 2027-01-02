//! 10 self-contained multi-file Rust benchmark tasks (4 bug fixes, 3 refactors, 3 features).

use super::types::{
    EvalTask, Language, RuntimeGrader, StructuralCheck, TaskCategory, WorkspaceFile,
};

pub const RUST_TASKS: &[EvalTask] = &[
    // 1. Bug Fix: Token Bucket Rate Limiter
    EvalTask {
        id: "rust_01_bug_rate_limiter",
        title: "Fix token bucket refill cap and consumption in rate limiter",
        language: Language::Rust,
        category: TaskCategory::BugFix,
        prompt: "Fix the multi-file token bucket rate limiter in src/bucket.rs and src/limiter.rs. \
                 Bucket::refill(now_ms) must cap tokens at capacity and ignore backwards timestamps, \
                 Bucket::try_take(cost, now_ms) must not deduct tokens when insufficient, and \
                 RateLimiter::check(key, cost, now_ms) must return the accurate remaining token count.",
        files: &[
            WorkspaceFile {
                path: "src/lib.rs",
                content: "pub mod bucket;\npub mod limiter;\n\npub use bucket::TokenBucket;\npub use limiter::{CheckOutcome, RateLimiter};\n",
            },
            WorkspaceFile {
                path: "src/bucket.rs",
                content: r#"#[derive(Debug, Clone)]
pub struct TokenBucket {
    capacity: u64,
    refill_per_sec: u64,
    tokens: u64,
    last_refill_ms: u64,
}

impl TokenBucket {
    pub fn new(capacity: u64, refill_per_sec: u64, start_ms: u64) -> Self {
        Self {
            capacity,
            refill_per_sec,
            tokens: capacity,
            last_refill_ms: start_ms,
        }
    }

    pub fn refill(&mut self, now_ms: u64) {
        let elapsed_ms = now_ms.saturating_sub(self.last_refill_ms);
        let added = (elapsed_ms * self.refill_per_sec) / 1000;
        // BUG: never caps tokens at capacity and updates last_refill_ms even when added == 0
        self.tokens += added;
        self.last_refill_ms = now_ms;
    }

    pub fn try_take(&mut self, cost: u64, now_ms: u64) -> bool {
        self.refill(now_ms);
        // BUG: deducts even when tokens < cost via saturating_sub
        let allowed = self.tokens >= cost;
        self.tokens = self.tokens.saturating_sub(cost);
        allowed
    }

    pub fn remaining(&self) -> u64 {
        self.tokens
    }
}
"#,
            },
            WorkspaceFile {
                path: "src/limiter.rs",
                content: r#"use std::collections::HashMap;
use crate::bucket::TokenBucket;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckOutcome {
    pub allowed: bool,
    pub remaining: u64,
}

pub struct RateLimiter {
    capacity: u64,
    refill_per_sec: u64,
    buckets: HashMap<String, TokenBucket>,
}

impl RateLimiter {
    pub fn new(capacity: u64, refill_per_sec: u64) -> Self {
        Self {
            capacity,
            refill_per_sec,
            buckets: HashMap::new(),
        }
    }

    pub fn check(&mut self, key: &str, cost: u64, now_ms: u64) -> CheckOutcome {
        let cap = self.capacity;
        let rate = self.refill_per_sec;
        let bucket = self
            .buckets
            .entry(key.to_string())
            .or_insert_with(|| TokenBucket::new(cap, rate, now_ms));
        let allowed = bucket.try_take(cost, now_ms);
        // BUG: returns initial capacity instead of current tokens left
        CheckOutcome {
            allowed,
            remaining: self.capacity,
        }
    }
}
"#,
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "src/bucket.rs",
                content: r#"#[derive(Debug, Clone)]
pub struct TokenBucket {
    capacity: u64,
    refill_per_sec: u64,
    tokens: u64,
    last_refill_ms: u64,
}

impl TokenBucket {
    pub fn new(capacity: u64, refill_per_sec: u64, start_ms: u64) -> Self {
        Self {
            capacity,
            refill_per_sec,
            tokens: capacity,
            last_refill_ms: start_ms,
        }
    }

    pub fn refill(&mut self, now_ms: u64) {
        if now_ms <= self.last_refill_ms {
            return;
        }
        let elapsed_ms = now_ms - self.last_refill_ms;
        let added = (elapsed_ms.saturating_mul(self.refill_per_sec)) / 1000;
        if added > 0 {
            self.tokens = self.tokens.saturating_add(added).min(self.capacity);
            self.last_refill_ms = now_ms;
        }
    }

    pub fn try_take(&mut self, cost: u64, now_ms: u64) -> bool {
        self.refill(now_ms);
        if self.tokens < cost {
            return false;
        }
        self.tokens -= cost;
        true
    }

    pub fn remaining(&self) -> u64 {
        self.tokens
    }
}
"#,
            },
            WorkspaceFile {
                path: "src/limiter.rs",
                content: r#"use std::collections::HashMap;
use crate::bucket::TokenBucket;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckOutcome {
    pub allowed: bool,
    pub remaining: u64,
}

pub struct RateLimiter {
    capacity: u64,
    refill_per_sec: u64,
    buckets: HashMap<String, TokenBucket>,
}

impl RateLimiter {
    pub fn new(capacity: u64, refill_per_sec: u64) -> Self {
        Self {
            capacity,
            refill_per_sec,
            buckets: HashMap::new(),
        }
    }

    pub fn check(&mut self, key: &str, cost: u64, now_ms: u64) -> CheckOutcome {
        let cap = self.capacity;
        let rate = self.refill_per_sec;
        let bucket = self
            .buckets
            .entry(key.to_string())
            .or_insert_with(|| TokenBucket::new(cap, rate, now_ms));
        let allowed = bucket.try_take(cost, now_ms);
        CheckOutcome {
            allowed,
            remaining: bucket.remaining(),
        }
    }
}
"#,
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("src/lib.rs"),
            StructuralCheck::Exists("src/bucket.rs"),
            StructuralCheck::Exists("src/limiter.rs"),
            StructuralCheck::Contains {
                path: "src/limiter.rs",
                needle: "bucket.remaining()",
            },
        ],
        runtime_grader: RuntimeGrader::RustLib {
            entry_file: "src/lib.rs",
            crate_name: "rate_limiter_task",
            test_harness: r#"
extern crate rate_limiter_task;
use rate_limiter_task::{CheckOutcome, RateLimiter};

#[test]
fn enforces_capacity_cap_and_no_deduct_on_reject() {
    let mut rl = RateLimiter::new(10, 2);
    assert_eq!(rl.check("a", 6, 1000), CheckOutcome { allowed: true, remaining: 4 });
    // Denied request must not deduct remaining tokens
    assert_eq!(rl.check("a", 5, 1000), CheckOutcome { allowed: false, remaining: 4 });
    // After 10 seconds (+20 tokens), remaining must cap at 10
    assert_eq!(rl.check("a", 3, 11_000), CheckOutcome { allowed: true, remaining: 7 });
    // Backwards timestamp must not corrupt state
    assert_eq!(rl.check("a", 2, 5_000), CheckOutcome { allowed: true, remaining: 5 });
}
"#,
        },
        max_turns: 10,
    },

    // 2. Bug Fix: LRU Cache
    EvalTask {
        id: "rust_02_bug_lru_cache",
        title: "Fix LRU eviction order and recency refresh",
        language: Language::Rust,
        category: TaskCategory::BugFix,
        prompt: "Fix the LRU cache across src/entry.rs and src/cache.rs. `get` must refresh \
                 an entry's recency, `put` on an existing key must update value & recency without \
                 evicting another key, and inserting beyond capacity must evict the least-recently-used key.",
        files: &[
            WorkspaceFile {
                path: "src/lib.rs",
                content: "pub mod cache;\npub mod entry;\n\npub use cache::LruCache;\n",
            },
            WorkspaceFile {
                path: "src/entry.rs",
                content: r#"#[derive(Debug, Clone)]
pub struct CacheEntry<V> {
    pub value: V,
    pub last_used_tick: u64,
}
"#,
            },
            WorkspaceFile {
                path: "src/cache.rs",
                content: r#"use std::collections::HashMap;
use crate::entry::CacheEntry;

pub struct LruCache<V> {
    capacity: usize,
    tick: u64,
    items: HashMap<String, CacheEntry<V>>,
}

impl<V: Clone> LruCache<V> {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            tick: 0,
            items: HashMap::new(),
        }
    }

    pub fn get(&mut self, key: &str) -> Option<V> {
        // BUG: does not update last_used_tick
        self.items.get(key).map(|e| e.value.clone())
    }

    pub fn put(&mut self, key: impl Into<String>, value: V) {
        if self.capacity == 0 {
            return;
        }
        let key = key.into();
        self.tick += 1;
        if self.items.len() >= self.capacity {
            // BUG: evicts max_by_key (most recent) and also evicts when updating existing key
            if let Some(evict_key) = self
                .items
                .iter()
                .max_by_key(|(_, e)| e.last_used_tick)
                .map(|(k, _)| k.clone())
            {
                self.items.remove(&evict_key);
            }
        }
        self.items.insert(
            key,
            CacheEntry {
                value,
                last_used_tick: self.tick,
            },
        );
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}
"#,
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "src/entry.rs",
                content: r#"#[derive(Debug, Clone)]
pub struct CacheEntry<V> {
    pub value: V,
    pub last_used_tick: u64,
}

impl<V> CacheEntry<V> {
    pub fn touch(&mut self, tick: u64) {
        self.last_used_tick = tick;
    }
}
"#,
            },
            WorkspaceFile {
                path: "src/cache.rs",
                content: r#"use std::collections::HashMap;
use crate::entry::CacheEntry;

pub struct LruCache<V> {
    capacity: usize,
    tick: u64,
    items: HashMap<String, CacheEntry<V>>,
}

impl<V: Clone> LruCache<V> {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            tick: 0,
            items: HashMap::new(),
        }
    }

    pub fn get(&mut self, key: &str) -> Option<V> {
        let entry = self.items.get_mut(key)?;
        self.tick += 1;
        entry.touch(self.tick);
        Some(entry.value.clone())
    }

    pub fn put(&mut self, key: impl Into<String>, value: V) {
        if self.capacity == 0 {
            return;
        }
        let key = key.into();
        self.tick += 1;
        if let Some(existing) = self.items.get_mut(&key) {
            existing.value = value;
            existing.touch(self.tick);
            return;
        }
        if self.items.len() >= self.capacity {
            if let Some(evict_key) = self
                .items
                .iter()
                .min_by_key(|(_, e)| e.last_used_tick)
                .map(|(k, _)| k.clone())
            {
                self.items.remove(&evict_key);
            }
        }
        self.items.insert(
            key,
            CacheEntry {
                value,
                last_used_tick: self.tick,
            },
        );
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}
"#,
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("src/lib.rs"),
            StructuralCheck::Exists("src/entry.rs"),
            StructuralCheck::Exists("src/cache.rs"),
            StructuralCheck::Contains {
                path: "src/cache.rs",
                needle: "min_by_key",
            },
        ],
        runtime_grader: RuntimeGrader::RustLib {
            entry_file: "src/lib.rs",
            crate_name: "lru_cache_task",
            test_harness: r#"
extern crate lru_cache_task;
use lru_cache_task::LruCache;

#[test]
fn evicts_least_recently_used_and_preserves_updated_keys() {
    let mut cache = LruCache::new(2);
    cache.put("a", 1);
    cache.put("b", 2);
    // Touch "a" so "b" becomes LRU
    assert_eq!(cache.get("a"), Some(1));
    cache.put("c", 3);
    assert_eq!(cache.get("b"), None);
    assert_eq!(cache.get("a"), Some(1));
    assert_eq!(cache.get("c"), Some(3));
    // Updating existing key "a" must not evict "c"
    cache.put("a", 10);
    assert_eq!(cache.len(), 2);
    assert_eq!(cache.get("a"), Some(10));
    assert_eq!(cache.get("c"), Some(3));
}
"#,
        },
        max_turns: 10,
    },

    // 3. Bug Fix: SemVer Parser and Comparator
    EvalTask {
        id: "rust_03_bug_semver_order",
        title: "Fix numeric and prerelease ordering in SemVer comparator",
        language: Language::Rust,
        category: TaskCategory::BugFix,
        prompt: "Fix SemVer parsing and ordering across src/parser.rs and src/compare.rs. \
                 Major/minor/patch must compare numerically (so 1.10.0 > 1.2.0), and a release \
                 version must sort strictly greater than a prerelease of the same core version \
                 (1.0.0 > 1.0.0-alpha).",
        files: &[
            WorkspaceFile {
                path: "src/lib.rs",
                content: "pub mod compare;\npub mod parser;\n\npub use compare::compare_versions;\npub use parser::{parse_version, SemVer};\n",
            },
            WorkspaceFile {
                path: "src/parser.rs",
                content: r#"#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Option<String>,
}

pub fn parse_version(raw: &str) -> Result<SemVer, String> {
    let trimmed = raw.trim().trim_start_matches('v');
    let (core, prerelease) = match trimmed.split_once('-') {
        Some((c, pre)) if !pre.is_empty() => (c, Some(pre.to_string())),
        Some(_) => return Err("empty prerelease".into()),
        None => (trimmed, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 {
        return Err(format!("invalid semver: {raw}"));
    }
    let major = parts[0].parse::<u64>().map_err(|_| "bad major".to_string())?;
    let minor = parts[1].parse::<u64>().map_err(|_| "bad minor".to_string())?;
    let patch = parts[2].parse::<u64>().map_err(|_| "bad patch".to_string())?;
    Ok(SemVer {
        major,
        minor,
        patch,
        prerelease,
    })
}
"#,
            },
            WorkspaceFile {
                path: "src/compare.rs",
                content: r#"use std::cmp::Ordering;
use crate::parser::SemVer;

pub fn compare_versions(a: &SemVer, b: &SemVer) -> Ordering {
    // BUG: string comparison breaks 1.10.0 vs 1.2.0 and Option ordering puts Some > None
    let a_key = format!("{}.{}.{}", a.major, a.minor, a.patch);
    let b_key = format!("{}.{}.{}", b.major, b.minor, b.patch);
    a_key
        .cmp(&b_key)
        .then_with(|| a.prerelease.cmp(&b.prerelease))
}
"#,
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "src/parser.rs",
                content: r#"#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Option<String>,
}

pub fn parse_version(raw: &str) -> Result<SemVer, String> {
    let trimmed = raw.trim().trim_start_matches('v');
    let without_build = trimmed.split('+').next().unwrap_or(trimmed);
    let (core, prerelease) = match without_build.split_once('-') {
        Some((c, pre)) if !pre.is_empty() => (c, Some(pre.to_string())),
        Some(_) => return Err("empty prerelease".into()),
        None => (without_build, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 {
        return Err(format!("invalid semver: {raw}"));
    }
    let major = parts[0].parse::<u64>().map_err(|_| "bad major".to_string())?;
    let minor = parts[1].parse::<u64>().map_err(|_| "bad minor".to_string())?;
    let patch = parts[2].parse::<u64>().map_err(|_| "bad patch".to_string())?;
    Ok(SemVer {
        major,
        minor,
        patch,
        prerelease,
    })
}
"#,
            },
            WorkspaceFile {
                path: "src/compare.rs",
                content: r#"use std::cmp::Ordering;
use crate::parser::SemVer;

pub fn compare_versions(a: &SemVer, b: &SemVer) -> Ordering {
    (a.major, a.minor, a.patch)
        .cmp(&(b.major, b.minor, b.patch))
        .then_with(|| match (&a.prerelease, &b.prerelease) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(pa), Some(pb)) => pa.cmp(pb),
        })
}
"#,
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("src/lib.rs"),
            StructuralCheck::Exists("src/parser.rs"),
            StructuralCheck::Exists("src/compare.rs"),
            StructuralCheck::Contains {
                path: "src/compare.rs",
                needle: "(a.major, a.minor, a.patch)",
            },
        ],
        runtime_grader: RuntimeGrader::RustLib {
            entry_file: "src/lib.rs",
            crate_name: "semver_order_task",
            test_harness: r#"
extern crate semver_order_task;
use std::cmp::Ordering;
use semver_order_task::{compare_versions, parse_version};

#[test]
fn compares_numerically_and_ranks_release_above_prerelease() {
    let v1_2 = parse_version("1.2.0").unwrap();
    let v1_10 = parse_version("1.10.0").unwrap();
    assert_eq!(compare_versions(&v1_10, &v1_2), Ordering::Greater);

    let pre = parse_version("2.0.0-alpha.1").unwrap();
    let rel = parse_version("2.0.0").unwrap();
    assert_eq!(compare_versions(&rel, &pre), Ordering::Greater);
    assert_eq!(compare_versions(&pre, &rel), Ordering::Less);
}
"#,
        },
        max_turns: 10,
    },

    // 4. Bug Fix: Atomic Double-Entry Ledger Transfer
    EvalTask {
        id: "rust_04_bug_ledger_transfer",
        title: "Fix atomic transfer rollback and validation in double-entry ledger",
        language: Language::Rust,
        category: TaskCategory::BugFix,
        prompt: "Fix the double-entry ledger in src/account.rs and src/ledger.rs. \
                 Transfers must reject amount == 0, self-transfers, missing accounts, and \
                 insufficient funds BEFORE mutating either account balance so total ledger funds \
                 are strictly conserved on failure.",
        files: &[
            WorkspaceFile {
                path: "src/lib.rs",
                content: "pub mod account;\npub mod ledger;\n\npub use account::Account;\npub use ledger::Ledger;\n",
            },
            WorkspaceFile {
                path: "src/account.rs",
                content: r#"#[derive(Debug, Clone)]
pub struct Account {
    pub id: String,
    pub balance: u64,
}

impl Account {
    pub fn new(id: impl Into<String>, balance: u64) -> Self {
        Self {
            id: id.into(),
            balance,
        }
    }

    pub fn debit(&mut self, amount: u64) -> Result<(), String> {
        if self.balance < amount {
            return Err("insufficient funds".into());
        }
        self.balance -= amount;
        Ok(())
    }

    pub fn credit(&mut self, amount: u64) {
        self.balance += amount;
    }
}
"#,
            },
            WorkspaceFile {
                path: "src/ledger.rs",
                content: r#"use std::collections::HashMap;
use crate::account::Account;

pub struct Ledger {
    accounts: HashMap<String, Account>,
}

impl Ledger {
    pub fn new() -> Self {
        Self {
            accounts: HashMap::new(),
        }
    }

    pub fn open(&mut self, id: &str, balance: u64) {
        self.accounts.insert(id.to_string(), Account::new(id, balance));
    }

    pub fn balance(&self, id: &str) -> Option<u64> {
        self.accounts.get(id).map(|a| a.balance)
    }

    pub fn transfer(&mut self, from: &str, to: &str, amount: u64) -> Result<(), String> {
        // BUG: debits source before validating destination exists, allows amount == 0 and self-transfer
        let src = self
            .accounts
            .get_mut(from)
            .ok_or_else(|| format!("missing source account {from}"))?;
        src.debit(amount)?;
        let dst = self
            .accounts
            .get_mut(to)
            .ok_or_else(|| format!("missing destination account {to}"))?;
        dst.credit(amount);
        Ok(())
    }
}
"#,
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "src/account.rs",
                content: r#"#[derive(Debug, Clone)]
pub struct Account {
    pub id: String,
    pub balance: u64,
}

impl Account {
    pub fn new(id: impl Into<String>, balance: u64) -> Self {
        Self {
            id: id.into(),
            balance,
        }
    }

    pub fn can_debit(&self, amount: u64) -> bool {
        self.balance >= amount
    }

    pub fn debit(&mut self, amount: u64) -> Result<(), String> {
        if !self.can_debit(amount) {
            return Err("insufficient funds".into());
        }
        self.balance -= amount;
        Ok(())
    }

    pub fn credit(&mut self, amount: u64) -> Result<(), String> {
        self.balance = self
            .balance
            .checked_add(amount)
            .ok_or_else(|| "balance overflow".to_string())?;
        Ok(())
    }
}
"#,
            },
            WorkspaceFile {
                path: "src/ledger.rs",
                content: r#"use std::collections::HashMap;
use crate::account::Account;

pub struct Ledger {
    accounts: HashMap<String, Account>,
}

impl Default for Ledger {
    fn default() -> Self {
        Self::new()
    }
}

impl Ledger {
    pub fn new() -> Self {
        Self {
            accounts: HashMap::new(),
        }
    }

    pub fn open(&mut self, id: &str, balance: u64) {
        self.accounts.insert(id.to_string(), Account::new(id, balance));
    }

    pub fn balance(&self, id: &str) -> Option<u64> {
        self.accounts.get(id).map(|a| a.balance)
    }

    pub fn transfer(&mut self, from: &str, to: &str, amount: u64) -> Result<(), String> {
        if amount == 0 {
            return Err("transfer amount must be positive".into());
        }
        if from == to {
            return Err("cannot transfer to the same account".into());
        }
        let src_bal = self
            .accounts
            .get(from)
            .ok_or_else(|| format!("missing source account {from}"))?;
        if !src_bal.can_debit(amount) {
            return Err("insufficient funds".into());
        }
        let dst_bal = self
            .accounts
            .get(to)
            .ok_or_else(|| format!("missing destination account {to}"))?;
        if dst_bal.balance.checked_add(amount).is_none() {
            return Err("balance overflow".into());
        }
        self.accounts.get_mut(from).unwrap().debit(amount)?;
        self.accounts.get_mut(to).unwrap().credit(amount)?;
        Ok(())
    }
}
"#,
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("src/lib.rs"),
            StructuralCheck::Exists("src/account.rs"),
            StructuralCheck::Exists("src/ledger.rs"),
            StructuralCheck::Contains {
                path: "src/ledger.rs",
                needle: "from == to",
            },
        ],
        runtime_grader: RuntimeGrader::RustLib {
            entry_file: "src/lib.rs",
            crate_name: "ledger_transfer_task",
            test_harness: r#"
extern crate ledger_transfer_task;
use ledger_transfer_task::Ledger;

#[test]
fn preserves_balances_on_invalid_transfers() {
    let mut ledger = Ledger::new();
    ledger.open("alice", 100);
    ledger.open("bob", 50);

    assert!(ledger.transfer("alice", "missing", 40).is_err());
    assert_eq!(ledger.balance("alice"), Some(100));

    assert!(ledger.transfer("alice", "alice", 10).is_err());
    assert!(ledger.transfer("alice", "bob", 0).is_err());
    assert!(ledger.transfer("alice", "bob", 101).is_err());
    assert_eq!(ledger.balance("alice"), Some(100));
    assert_eq!(ledger.balance("bob"), Some(50));

    assert!(ledger.transfer("alice", "bob", 35).is_ok());
    assert_eq!(ledger.balance("alice"), Some(65));
    assert_eq!(ledger.balance("bob"), Some(85));
}
"#,
        },
        max_turns: 10,
    },

    // 5. Refactor: Typed ConfigBuilder & Rename load_raw -> load_config
    EvalTask {
        id: "rust_05_refactor_config_builder",
        title: "Refactor positional Config constructor to ConfigBuilder across modules",
        language: Language::Rust,
        category: TaskCategory::Refactor,
        prompt: "Refactor src/config.rs, src/loader.rs, and src/lib.rs: introduce `ConfigBuilder` \
                 with fluent `.host(...)`, `.port(...)`, `.tls(...)`, `.retries(...)`, and \
                 `.build() -> Result<Config, String>` (rejecting empty host or port 0), rename \
                 `loader::load_raw` to `loader::load_config`, and re-export `ConfigBuilder` and \
                 `load_config` from src/lib.rs.",
        files: &[
            WorkspaceFile {
                path: "src/lib.rs",
                content: "pub mod config;\npub mod loader;\n\npub use config::Config;\npub use loader::load_raw;\n",
            },
            WorkspaceFile {
                path: "src/config.rs",
                content: r#"#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub tls: bool,
    pub retries: u8,
}

impl Config {
    pub fn from_raw(host: &str, port: u16, tls: bool, retries: u8) -> Self {
        Self {
            host: host.to_string(),
            port,
            tls,
            retries,
        }
    }
}
"#,
            },
            WorkspaceFile {
                path: "src/loader.rs",
                content: r#"use crate::config::Config;

pub fn load_raw(host: &str, port: u16) -> Config {
    Config::from_raw(host, port, true, 3)
}
"#,
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "src/lib.rs",
                content: "pub mod config;\npub mod loader;\n\npub use config::{Config, ConfigBuilder};\npub use loader::load_config;\n",
            },
            WorkspaceFile {
                path: "src/config.rs",
                content: r#"#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub tls: bool,
    pub retries: u8,
}

#[derive(Debug, Clone)]
pub struct ConfigBuilder {
    host: String,
    port: u16,
    tls: bool,
    retries: u8,
}

impl Default for ConfigBuilder {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_string(),
            port: 8080,
            tls: false,
            retries: 3,
        }
    }
}

impl ConfigBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn host(mut self, host: impl Into<String>) -> Self {
        self.host = host.into();
        self
    }

    pub fn port(mut self, port: u16) -> Self {
        self.port = port;
        self
    }

    pub fn tls(mut self, tls: bool) -> Self {
        self.tls = tls;
        self
    }

    pub fn retries(mut self, retries: u8) -> Self {
        self.retries = retries;
        self
    }

    pub fn build(self) -> Result<Config, String> {
        if self.host.trim().is_empty() {
            return Err("host cannot be empty".into());
        }
        if self.port == 0 {
            return Err("port must be greater than 0".into());
        }
        Ok(Config {
            host: self.host,
            port: self.port,
            tls: self.tls,
            retries: self.retries,
        })
    }
}
"#,
            },
            WorkspaceFile {
                path: "src/loader.rs",
                content: r#"use crate::config::{Config, ConfigBuilder};

pub fn load_config(host: &str, port: u16) -> Result<Config, String> {
    ConfigBuilder::new()
        .host(host)
        .port(port)
        .tls(true)
        .retries(3)
        .build()
}
"#,
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("src/lib.rs"),
            StructuralCheck::Exists("src/config.rs"),
            StructuralCheck::Exists("src/loader.rs"),
            StructuralCheck::Contains {
                path: "src/config.rs",
                needle: "pub struct ConfigBuilder",
            },
            StructuralCheck::Contains {
                path: "src/loader.rs",
                needle: "pub fn load_config",
            },
        ],
        runtime_grader: RuntimeGrader::RustLib {
            entry_file: "src/lib.rs",
            crate_name: "config_builder_task",
            test_harness: r#"
extern crate config_builder_task;
use config_builder_task::{load_config, ConfigBuilder};

#[test]
fn builder_and_loader_validate_fields() {
    let cfg = ConfigBuilder::new()
        .host("api.internal")
        .port(443)
        .tls(true)
        .retries(5)
        .build()
        .unwrap();
    assert_eq!(cfg.host, "api.internal");
    assert_eq!(cfg.port, 443);
    assert!(cfg.tls);
    assert_eq!(cfg.retries, 5);

    assert!(ConfigBuilder::new().host("").port(80).build().is_err());
    assert!(ConfigBuilder::new().host("ok").port(0).build().is_err());

    let loaded = load_config("svc.local", 8443).unwrap();
    assert_eq!(loaded.host, "svc.local");
    assert_eq!(loaded.port, 8443);
    assert!(loaded.tls);
    assert!(load_config("", 8443).is_err());
}
"#,
        },
        max_turns: 10,
    },

    // 6. Refactor: Typed StoreError Enum
    EvalTask {
        id: "rust_06_refactor_error_enum",
        title: "Refactor String errors into typed StoreError enum across store modules",
        language: Language::Rust,
        category: TaskCategory::Refactor,
        prompt: "Refactor src/error.rs, src/store.rs, and src/lib.rs so key-value store operations \
                 return `Result<_, StoreError>` with variants `NotFound(String)`, \
                 `InvalidFormat(String)`, and `DuplicateKey(String)` implementing `Debug`, \
                 `Clone`, `PartialEq`, `Eq`, and `std::fmt::Display`.",
        files: &[
            WorkspaceFile {
                path: "src/lib.rs",
                content: "pub mod error;\npub mod store;\n\npub use store::KvStore;\n",
            },
            WorkspaceFile {
                path: "src/error.rs",
                content: "// TODO: replace raw String errors with a typed StoreError enum\npub type LegacyError = String;\n",
            },
            WorkspaceFile {
                path: "src/store.rs",
                content: r#"use std::collections::HashMap;
use crate::error::LegacyError;

#[derive(Default)]
pub struct KvStore {
    map: HashMap<String, String>,
}

impl KvStore {
    pub fn insert_line(&mut self, line: &str) -> Result<(), LegacyError> {
        let Some((k, v)) = line.split_once('=') else {
            return Err(format!("invalid line: {line}"));
        };
        let key = k.trim().to_string();
        if key.is_empty() {
            return Err("empty key".into());
        }
        if self.map.contains_key(&key) {
            return Err(format!("duplicate: {key}"));
        }
        self.map.insert(key, v.trim().to_string());
        Ok(())
    }

    pub fn get_required(&self, key: &str) -> Result<&str, LegacyError> {
        self.map
            .get(key)
            .map(String::as_str)
            .ok_or_else(|| format!("missing: {key}"))
    }
}
"#,
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "src/lib.rs",
                content: "pub mod error;\npub mod store;\n\npub use error::StoreError;\npub use store::KvStore;\n",
            },
            WorkspaceFile {
                path: "src/error.rs",
                content: r#"use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    NotFound(String),
    InvalidFormat(String),
    DuplicateKey(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(k) => write!(f, "key not found: {k}"),
            Self::InvalidFormat(raw) => write!(f, "invalid entry format: {raw}"),
            Self::DuplicateKey(k) => write!(f, "duplicate key: {k}"),
        }
    }
}

impl std::error::Error for StoreError {}
"#,
            },
            WorkspaceFile {
                path: "src/store.rs",
                content: r#"use std::collections::HashMap;
use crate::error::StoreError;

#[derive(Default)]
pub struct KvStore {
    map: HashMap<String, String>,
}

impl KvStore {
    pub fn insert_line(&mut self, line: &str) -> Result<(), StoreError> {
        let Some((k, v)) = line.split_once('=') else {
            return Err(StoreError::InvalidFormat(line.to_string()));
        };
        let key = k.trim().to_string();
        if key.is_empty() {
            return Err(StoreError::InvalidFormat(line.to_string()));
        }
        if self.map.contains_key(&key) {
            return Err(StoreError::DuplicateKey(key));
        }
        self.map.insert(key, v.trim().to_string());
        Ok(())
    }

    pub fn get_required(&self, key: &str) -> Result<&str, StoreError> {
        self.map
            .get(key)
            .map(String::as_str)
            .ok_or_else(|| StoreError::NotFound(key.to_string()))
    }
}
"#,
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("src/lib.rs"),
            StructuralCheck::Exists("src/error.rs"),
            StructuralCheck::Exists("src/store.rs"),
            StructuralCheck::Contains {
                path: "src/error.rs",
                needle: "pub enum StoreError",
            },
        ],
        runtime_grader: RuntimeGrader::RustLib {
            entry_file: "src/lib.rs",
            crate_name: "error_enum_task",
            test_harness: r#"
extern crate error_enum_task;
use error_enum_task::{KvStore, StoreError};

#[test]
fn returns_typed_store_errors() {
    let mut store = KvStore::default();
    assert!(matches!(
        store.insert_line("no_equals"),
        Err(StoreError::InvalidFormat(_))
    ));
    store.insert_line("region = us-east-1").unwrap();
    assert_eq!(
        store.insert_line("region = eu-west-1"),
        Err(StoreError::DuplicateKey("region".into()))
    );
    assert_eq!(store.get_required("region").unwrap(), "us-east-1");
    assert_eq!(
        store.get_required("missing"),
        Err(StoreError::NotFound("missing".into()))
    );
    assert!(StoreError::NotFound("x".into()).to_string().contains("x"));
}
"#,
        },
        max_turns: 10,
    },

    // 7. Refactor: Extract Exponential BackoffPolicy
    EvalTask {
        id: "rust_07_refactor_retry_policy",
        title: "Extract capped exponential BackoffPolicy from executor into backoff module",
        language: Language::Rust,
        category: TaskCategory::Refactor,
        prompt: "Refactor src/backoff.rs, src/executor.rs, and src/lib.rs: define `BackoffPolicy` \
                 in src/backoff.rs with `base_ms`, `max_ms`, `max_attempts`, and `delay_ms(attempt)` \
                 computing `min(base_ms * 2^attempt, max_ms)` (using saturating arithmetic). \
                 Update `execute_with_backoff` in src/executor.rs to accept `&BackoffPolicy` and \
                 return `(Result<T, String>, Vec<u64>)` recording delays between retries.",
        files: &[
            WorkspaceFile {
                path: "src/lib.rs",
                content: "pub mod backoff;\npub mod executor;\n\npub use executor::execute_linear;\n",
            },
            WorkspaceFile {
                path: "src/backoff.rs",
                content: "// Extract BackoffPolicy here\n",
            },
            WorkspaceFile {
                path: "src/executor.rs",
                content: r#"pub fn execute_linear<T, F>(mut op: F) -> Result<T, String>
where
    F: FnMut(u32) -> Result<T, String>,
{
    for attempt in 0..3 {
        if let Ok(v) = op(attempt) {
            return Ok(v);
        }
    }
    Err("exhausted".into())
}
"#,
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "src/lib.rs",
                content: "pub mod backoff;\npub mod executor;\n\npub use backoff::BackoffPolicy;\npub use executor::execute_with_backoff;\n",
            },
            WorkspaceFile {
                path: "src/backoff.rs",
                content: r#"#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackoffPolicy {
    pub base_ms: u64,
    pub max_ms: u64,
    pub max_attempts: u32,
}

impl BackoffPolicy {
    pub fn new(base_ms: u64, max_ms: u64, max_attempts: u32) -> Self {
        Self {
            base_ms,
            max_ms,
            max_attempts: max_attempts.max(1),
        }
    }

    pub fn delay_ms(&self, attempt: u32) -> u64 {
        let shift = attempt.min(62);
        let factor = 1u64 << shift;
        self.base_ms.saturating_mul(factor).min(self.max_ms)
    }
}
"#,
            },
            WorkspaceFile {
                path: "src/executor.rs",
                content: r#"use crate::backoff::BackoffPolicy;

pub fn execute_with_backoff<T, F>(
    policy: &BackoffPolicy,
    mut op: F,
) -> (Result<T, String>, Vec<u64>)
where
    F: FnMut(u32) -> Result<T, String>,
{
    let mut delays = Vec::new();
    let mut last_err = String::from("no attempts executed");
    for attempt in 0..policy.max_attempts {
        match op(attempt) {
            Ok(val) => return (Ok(val), delays),
            Err(err) => {
                last_err = err;
                if attempt + 1 < policy.max_attempts {
                    delays.push(policy.delay_ms(attempt));
                }
            }
        }
    }
    (Err(last_err), delays)
}
"#,
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("src/lib.rs"),
            StructuralCheck::Exists("src/backoff.rs"),
            StructuralCheck::Exists("src/executor.rs"),
            StructuralCheck::Contains {
                path: "src/backoff.rs",
                needle: "pub struct BackoffPolicy",
            },
            StructuralCheck::Contains {
                path: "src/executor.rs",
                needle: "pub fn execute_with_backoff",
            },
        ],
        runtime_grader: RuntimeGrader::RustLib {
            entry_file: "src/lib.rs",
            crate_name: "retry_policy_task",
            test_harness: r#"
extern crate retry_policy_task;
use retry_policy_task::{execute_with_backoff, BackoffPolicy};

#[test]
fn applies_capped_exponential_delays() {
    let policy = BackoffPolicy::new(100, 350, 5);
    assert_eq!(policy.delay_ms(0), 100);
    assert_eq!(policy.delay_ms(1), 200);
    assert_eq!(policy.delay_ms(2), 350);
    assert_eq!(policy.delay_ms(10), 350);

    let (res, delays) = execute_with_backoff(&policy, |attempt| {
        if attempt < 3 {
            Err(format!("fail {attempt}"))
        } else {
            Ok("ok")
        }
    });
    assert_eq!(res.unwrap(), "ok");
    assert_eq!(delays, vec![100, 200, 350]);
}
"#,
        },
        max_turns: 10,
    },

    // 8. Feature: Deterministic DAG Topological Sort with Cycle Detection
    EvalTask {
        id: "rust_08_feature_dag_toposort",
        title: "Implement deterministic DAG topological scheduler with cycle detection",
        language: Language::Rust,
        category: TaskCategory::Feature,
        prompt: "Implement topological sorting in src/graph.rs and src/scheduler.rs. \
                 `Dag::add_dependency(task, depends_on)` means `depends_on` must run before `task`. \
                 `schedule(&dag)` must return `Ok(Vec<String>)` in valid execution order breaking \
                 ties lexicographically, or `Err(String)` when a dependency cycle exists.",
        files: &[
            WorkspaceFile {
                path: "src/lib.rs",
                content: "pub mod graph;\npub mod scheduler;\n\npub use graph::Dag;\npub use scheduler::schedule;\n",
            },
            WorkspaceFile {
                path: "src/graph.rs",
                content: r#"use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Dag {
    pub nodes: BTreeSet<String>,
    pub deps: BTreeMap<String, BTreeSet<String>>,
}

impl Dag {
    pub fn add_node(&mut self, name: &str) {
        self.nodes.insert(name.to_string());
    }

    pub fn add_dependency(&mut self, task: &str, depends_on: &str) {
        self.nodes.insert(task.to_string());
        self.nodes.insert(depends_on.to_string());
        self.deps
            .entry(task.to_string())
            .or_default()
            .insert(depends_on.to_string());
    }
}
"#,
            },
            WorkspaceFile {
                path: "src/scheduler.rs",
                content: r#"use crate::graph::Dag;

pub fn schedule(_dag: &Dag) -> Result<Vec<String>, String> {
    // TODO: implement deterministic Kahn's topological sort with cycle detection
    Ok(Vec::new())
}
"#,
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "src/graph.rs",
                content: r#"use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Dag {
    pub nodes: BTreeSet<String>,
    pub deps: BTreeMap<String, BTreeSet<String>>,
}

impl Dag {
    pub fn add_node(&mut self, name: &str) {
        self.nodes.insert(name.to_string());
    }

    pub fn add_dependency(&mut self, task: &str, depends_on: &str) {
        self.nodes.insert(task.to_string());
        self.nodes.insert(depends_on.to_string());
        self.deps
            .entry(task.to_string())
            .or_default()
            .insert(depends_on.to_string());
    }

    pub fn dependents(&self) -> BTreeMap<String, Vec<String>> {
        let mut rev: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (task, prereqs) in &self.deps {
            for pre in prereqs {
                rev.entry(pre.clone()).or_default().push(task.clone());
            }
        }
        rev
    }
}
"#,
            },
            WorkspaceFile {
                path: "src/scheduler.rs",
                content: r#"use std::collections::{BTreeMap, BTreeSet};
use crate::graph::Dag;

pub fn schedule(dag: &Dag) -> Result<Vec<String>, String> {
    let mut indegree: BTreeMap<String, usize> = BTreeMap::new();
    for node in &dag.nodes {
        let count = dag.deps.get(node).map(|s| s.len()).unwrap_or(0);
        indegree.insert(node.clone(), count);
    }

    let rev = dag.dependents();
    let mut ready: BTreeSet<String> = indegree
        .iter()
        .filter_map(|(k, &deg)| if deg == 0 { Some(k.clone()) } else { None })
        .collect();

    let mut order = Vec::with_capacity(dag.nodes.len());
    while let Some(next) = ready.pop_first() {
        order.push(next.clone());
        if let Some(children) = rev.get(&next) {
            for child in children {
                if let Some(deg) = indegree.get_mut(child) {
                    *deg -= 1;
                    if *deg == 0 {
                        ready.insert(child.clone());
                    }
                }
            }
        }
    }

    if order.len() != dag.nodes.len() {
        return Err("cycle detected in task dependency graph".into());
    }
    Ok(order)
}
"#,
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("src/lib.rs"),
            StructuralCheck::Exists("src/graph.rs"),
            StructuralCheck::Exists("src/scheduler.rs"),
            StructuralCheck::NotContains {
                path: "src/scheduler.rs",
                needle: "Ok(Vec::new())",
            },
        ],
        runtime_grader: RuntimeGrader::RustLib {
            entry_file: "src/lib.rs",
            crate_name: "dag_toposort_task",
            test_harness: r#"
extern crate dag_toposort_task;
use dag_toposort_task::{schedule, Dag};

#[test]
fn sorts_deterministically_and_detects_cycles() {
    let mut dag = Dag::default();
    dag.add_dependency("deploy", "build");
    dag.add_dependency("test", "build");
    dag.add_dependency("build", "fetch");
    dag.add_node("audit");

    let order = schedule(&dag).unwrap();
    assert_eq!(order, vec!["audit", "fetch", "build", "deploy", "test"]);

    let mut cyclic = Dag::default();
    cyclic.add_dependency("a", "b");
    cyclic.add_dependency("b", "a");
    assert!(schedule(&cyclic).is_err());
}
"#,
        },
        max_turns: 10,
    },

    // 9. Feature: Circuit Breaker with Half-Open Recovery
    EvalTask {
        id: "rust_09_feature_circuit_breaker",
        title: "Add HalfOpen recovery state transitions to CircuitBreaker",
        language: Language::Rust,
        category: TaskCategory::Feature,
        prompt: "Implement full Closed -> Open -> HalfOpen -> Closed/Open circuit breaker \
                 transitions across src/state.rs and src/breaker.rs. After `failure_threshold` \
                 consecutive failures, open the circuit for `cooldown_ms`. After cooldown elapses, \
                 allow a probe request in `HalfOpen`; a success closes the circuit and resets \
                 failures, while a failure re-opens it.",
        files: &[
            WorkspaceFile {
                path: "src/lib.rs",
                content: "pub mod breaker;\npub mod state;\n\npub use breaker::CircuitBreaker;\npub use state::BreakerState;\n",
            },
            WorkspaceFile {
                path: "src/state.rs",
                content: r#"#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakerState {
    Closed,
    Open,
}
"#,
            },
            WorkspaceFile {
                path: "src/breaker.rs",
                content: r#"use crate::state::BreakerState;

pub struct CircuitBreaker {
    failure_threshold: u32,
    cooldown_ms: u64,
    failures: u32,
    state: BreakerState,
    opened_at_ms: Option<u64>,
}

impl CircuitBreaker {
    pub fn new(failure_threshold: u32, cooldown_ms: u64) -> Self {
        Self {
            failure_threshold: failure_threshold.max(1),
            cooldown_ms,
            failures: 0,
            state: BreakerState::Closed,
            opened_at_ms: None,
        }
    }

    pub fn state(&self) -> BreakerState {
        self.state
    }

    pub fn allow_request(&mut self, _now_ms: u64) -> bool {
        self.state == BreakerState::Closed
    }

    pub fn record_success(&mut self) {
        self.failures = 0;
        self.state = BreakerState::Closed;
        self.opened_at_ms = None;
    }

    pub fn record_failure(&mut self, now_ms: u64) {
        self.failures += 1;
        if self.failures >= self.failure_threshold {
            self.state = BreakerState::Open;
            self.opened_at_ms = Some(now_ms);
        }
    }
}
"#,
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "src/state.rs",
                content: r#"#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakerState {
    Closed,
    Open,
    HalfOpen,
}
"#,
            },
            WorkspaceFile {
                path: "src/breaker.rs",
                content: r#"use crate::state::BreakerState;

pub struct CircuitBreaker {
    failure_threshold: u32,
    cooldown_ms: u64,
    failures: u32,
    state: BreakerState,
    opened_at_ms: Option<u64>,
    probe_in_flight: bool,
}

impl CircuitBreaker {
    pub fn new(failure_threshold: u32, cooldown_ms: u64) -> Self {
        Self {
            failure_threshold: failure_threshold.max(1),
            cooldown_ms,
            failures: 0,
            state: BreakerState::Closed,
            opened_at_ms: None,
            probe_in_flight: false,
        }
    }

    pub fn state(&self) -> BreakerState {
        self.state
    }

    pub fn allow_request(&mut self, now_ms: u64) -> bool {
        match self.state {
            BreakerState::Closed => true,
            BreakerState::Open => {
                if let Some(opened_at) = self.opened_at_ms {
                    if now_ms.saturating_sub(opened_at) >= self.cooldown_ms {
                        self.state = BreakerState::HalfOpen;
                        self.probe_in_flight = true;
                        return true;
                    }
                }
                false
            }
            BreakerState::HalfOpen => {
                if self.probe_in_flight {
                    false
                } else {
                    self.probe_in_flight = true;
                    true
                }
            }
        }
    }

    pub fn record_success(&mut self) {
        self.failures = 0;
        self.state = BreakerState::Closed;
        self.opened_at_ms = None;
        self.probe_in_flight = false;
    }

    pub fn record_failure(&mut self, now_ms: u64) {
        self.failures += 1;
        if self.state == BreakerState::HalfOpen || self.failures >= self.failure_threshold {
            self.state = BreakerState::Open;
            self.opened_at_ms = Some(now_ms);
            self.probe_in_flight = false;
        }
    }
}
"#,
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("src/lib.rs"),
            StructuralCheck::Exists("src/state.rs"),
            StructuralCheck::Exists("src/breaker.rs"),
            StructuralCheck::Contains {
                path: "src/state.rs",
                needle: "HalfOpen",
            },
        ],
        runtime_grader: RuntimeGrader::RustLib {
            entry_file: "src/lib.rs",
            crate_name: "circuit_breaker_task",
            test_harness: r#"
extern crate circuit_breaker_task;
use circuit_breaker_task::{BreakerState, CircuitBreaker};

#[test]
fn transitions_through_open_half_open_and_closed() {
    let mut cb = CircuitBreaker::new(2, 500);
    assert!(cb.allow_request(0));
    cb.record_failure(100);
    assert_eq!(cb.state(), BreakerState::Closed);
    cb.record_failure(200);
    assert_eq!(cb.state(), BreakerState::Open);
    assert!(!cb.allow_request(699));

    // Cooldown elapsed -> HalfOpen allows single probe
    assert!(cb.allow_request(700));
    assert_eq!(cb.state(), BreakerState::HalfOpen);
    assert!(!cb.allow_request(701));

    // Probe failure re-opens circuit
    cb.record_failure(710);
    assert_eq!(cb.state(), BreakerState::Open);
    assert!(!cb.allow_request(1_209));

    // Cooldown elapsed again -> probe succeeds -> Closed
    assert!(cb.allow_request(1_210));
    assert_eq!(cb.state(), BreakerState::HalfOpen);
    cb.record_success();
    assert_eq!(cb.state(), BreakerState::Closed);
    assert!(cb.allow_request(1_211));
}
"#,
        },
        max_turns: 10,
    },

    // 10. Feature: Compound Record Query Engine
    EvalTask {
        id: "rust_10_feature_query_filter",
        title: "Add compound And/Or/TagEquals filters and priority sorting to query engine",
        language: Language::Rust,
        category: TaskCategory::Feature,
        prompt: "Extend src/record.rs, src/query.rs, and src/lib.rs with `Filter` variants \
                 `MinPriority(u8)`, `TagEquals(String)`, `And(Vec<Filter>)`, and `Or(Vec<Filter>)`, \
                 plus `execute_query(records, filter)` returning matching records sorted by \
                 descending priority then ascending id.",
        files: &[
            WorkspaceFile {
                path: "src/lib.rs",
                content: "pub mod query;\npub mod record;\n\npub use query::{execute_query, Filter};\npub use record::Record;\n",
            },
            WorkspaceFile {
                path: "src/record.rs",
                content: r#"#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub id: String,
    pub priority: u8,
    pub tags: Vec<String>,
}
"#,
            },
            WorkspaceFile {
                path: "src/query.rs",
                content: r#"use crate::record::Record;

pub enum Filter {
    MinPriority(u8),
}

pub fn execute_query<'a>(records: &'a [Record], filter: &Filter) -> Vec<&'a Record> {
    match filter {
        Filter::MinPriority(min) => records.iter().filter(|r| r.priority >= *min).collect(),
    }
}
"#,
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "src/record.rs",
                content: r#"#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub id: String,
    pub priority: u8,
    pub tags: Vec<String>,
}

impl Record {
    pub fn has_tag(&self, tag: &str) -> bool {
        self.tags.iter().any(|t| t == tag)
    }
}
"#,
            },
            WorkspaceFile {
                path: "src/query.rs",
                content: r#"use crate::record::Record;

pub enum Filter {
    MinPriority(u8),
    TagEquals(String),
    And(Vec<Filter>),
    Or(Vec<Filter>),
}

impl Filter {
    pub fn matches(&self, record: &Record) -> bool {
        match self {
            Filter::MinPriority(min) => record.priority >= *min,
            Filter::TagEquals(tag) => record.has_tag(tag),
            Filter::And(items) => items.iter().all(|f| f.matches(record)),
            Filter::Or(items) => items.iter().any(|f| f.matches(record)),
        }
    }
}

pub fn execute_query<'a>(records: &'a [Record], filter: &Filter) -> Vec<&'a Record> {
    let mut matched: Vec<&'a Record> = records.iter().filter(|r| filter.matches(r)).collect();
    matched.sort_by(|a, b| b.priority.cmp(&a.priority).then_with(|| a.id.cmp(&b.id)));
    matched
}
"#,
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("src/lib.rs"),
            StructuralCheck::Exists("src/record.rs"),
            StructuralCheck::Exists("src/query.rs"),
            StructuralCheck::Contains {
                path: "src/query.rs",
                needle: "TagEquals",
            },
        ],
        runtime_grader: RuntimeGrader::RustLib {
            entry_file: "src/lib.rs",
            crate_name: "query_filter_task",
            test_harness: r#"
extern crate query_filter_task;
use query_filter_task::{execute_query, Filter, Record};

#[test]
fn evaluates_compound_filters_and_sorts_by_priority() {
    let records = vec![
        Record { id: "b".into(), priority: 5, tags: vec!["ops".into()] },
        Record { id: "a".into(), priority: 5, tags: vec!["sec".into()] },
        Record { id: "c".into(), priority: 9, tags: vec!["sec".into()] },
        Record { id: "d".into(), priority: 2, tags: vec!["sec".into()] },
    ];
    let filter = Filter::And(vec![
        Filter::MinPriority(4),
        Filter::Or(vec![
            Filter::TagEquals("sec".into()),
            Filter::TagEquals("ops".into()),
        ]),
    ]);
    let ids: Vec<&str> = execute_query(&records, &filter)
        .into_iter()
        .map(|r| r.id.as_str())
        .collect();
    assert_eq!(ids, vec!["c", "a", "b"]);
}
"#,
        },
        max_turns: 10,
    },
];
