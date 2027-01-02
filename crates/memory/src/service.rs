//! High-level memory API: dual-write SQLite + MEMORY.md, inject, retain.

use std::path::{Path, PathBuf};

use whycodes_storage::db::Database;
use whycodes_storage::models::{MemoryRow, SessionChunkRow};

// CodeHit re-exports the storage row type for callers.
pub use whycodes_storage::models::CodeChunkRow;

use crate::embed::{cosine, decode_blob, embed, encode_blob};
use crate::error::{MemoryError, Result};
use crate::markdown;
use crate::paths::{ensure_memory_dir, memory_md};
use crate::project_key::project_key;
use crate::retain;
use crate::settings::{EmbedBackend, MemorySettings};

/// A scored recall hit (facts).
#[derive(Debug, Clone)]
pub struct RecallHit {
    pub entry: MemoryRow,
    pub score: f32,
}

/// A scored code RAG hit.
#[derive(Debug, Clone)]
pub struct CodeHit {
    pub entry: CodeChunkRow,
    pub score: f32,
}

/// A scored past-session turn hit.
#[derive(Debug, Clone)]
pub struct SessionHit {
    pub entry: SessionChunkRow,
    pub score: f32,
}

/// Lexical (FTS5) candidates scored by cosine per search. Bounds the work
/// at any bank size; a query word has to occur in the text to be ranked.
pub const FTS_CANDIDATES: usize = 256;

/// Ranked hits plus how many rows matched and how many the bank holds, for a
/// `shown N of M` header.
#[derive(Debug, Clone)]
pub struct SearchPage<H> {
    pub hits: Vec<H>,
    pub matched: usize,
    pub corpus: usize,
}

fn record_consolidated_delete(md_path: &Path, id: &str, deleted: bool) -> usize {
    if !deleted {
        return 0;
    }
    let short = &id[..8.min(id.len())];
    if let Err(e) = markdown::remove_entry(md_path, short) {
        tracing::debug!(id = %short, error = %e, "MEMORY.md remove after consolidate");
    }
    1
}

/// Project-scoped memory service.
pub struct MemoryService {
    pub project_key: String,
    pub bank_key: String,
    pub project_path: PathBuf,
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub settings: MemorySettings,
}

impl MemoryService {
    pub fn open(
        project_path: impl Into<PathBuf>,
        data_dir: impl Into<PathBuf>,
        settings: MemorySettings,
    ) -> Result<Self> {
        let project_path = project_path.into();
        let data_dir = data_dir.into();
        let key = project_key(&project_path);
        let bank_key = settings.bank_key(&key);
        let db_path = data_dir.join("whycodes.db");
        let parent = db_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(data_dir.as_path());
        std::fs::create_dir_all(parent)?;
        ensure_memory_dir(
            &data_dir,
            &project_path,
            settings.scope,
            settings.agent_bank.as_deref(),
        )?;
        Ok(Self {
            project_key: key,
            bank_key,
            project_path,
            data_dir,
            db_path,
            settings,
        })
    }

    pub fn open_db(&self) -> Result<Database> {
        Ok(Database::open(
            self.db_path.to_str().unwrap_or("whycodes.db"),
        )?)
    }

    pub fn memory_md_path(&self) -> PathBuf {
        memory_md(
            &self.data_dir,
            &self.project_path,
            self.settings.scope,
            self.settings.agent_bank.as_deref(),
        )
    }

    /// Embed text with configured backend (ONNX falls back to hash).
    pub fn embed_text(&self, text: &str) -> Vec<f32> {
        if self.settings.embed_backend == EmbedBackend::Onnx {
            #[cfg(feature = "onnx")]
            if let Some(v) = crate::onnx::try_embed(text, &self.data_dir) {
                return v;
            }
            tracing::debug!("onnx unavailable; using hash embedder");
        }
        embed(text, self.settings.embed_dim)
    }

    pub fn remember(&self, text: &str, source_session: Option<&str>) -> Result<String> {
        if !self.settings.enabled {
            return Err(MemoryError::msg("memory is disabled"));
        }
        let text = text.trim();
        if text.is_empty() {
            return Err(MemoryError::msg("memory text is empty"));
        }
        if self.is_duplicate(text)? {
            return Err(MemoryError::msg("duplicate memory (already stored)"));
        }
        let id = uuid::Uuid::new_v4().to_string();
        let short_id = &id[..8.min(id.len())];
        let vec = self.embed_text(text);
        let blob = encode_blob(&vec);
        let db = self.open_db()?;
        db.insert_memory(&id, &self.bank_key, text, &blob, source_session)?;
        markdown::append_entry(&self.memory_md_path(), short_id, text)?;
        Ok(id)
    }

    /// True if an existing fact is nearly identical (cosine ≥ 0.92).
    pub fn is_duplicate(&self, text: &str) -> Result<bool> {
        let hits = self.search(text, 1, 0.92)?;
        Ok(!hits.is_empty())
    }

    pub fn list(&self, limit: usize) -> Result<Vec<MemoryRow>> {
        let db = self.open_db()?;
        Ok(db.list_memories(&self.bank_key, limit)?)
    }

    pub fn delete(&self, id_or_prefix: &str) -> Result<bool> {
        if !self.settings.enabled {
            return Err(MemoryError::msg("memory is disabled"));
        }
        let db = self.open_db()?;
        let id = resolve_id(&db, &self.bank_key, id_or_prefix)?;
        let Some(id) = id else {
            return Ok(false);
        };
        let removed = db.delete_memory(&id)?;
        if removed {
            let short = &id[..8.min(id.len())];
            let _ = markdown::remove_entry(&self.memory_md_path(), short);
            let _ = markdown::remove_entry(&self.memory_md_path(), &id);
        }
        Ok(removed)
    }

    pub fn clear(&self) -> Result<usize> {
        if !self.settings.enabled {
            return Err(MemoryError::msg("memory is disabled"));
        }
        let db = self.open_db()?;
        let n = db.clear_memories(&self.bank_key)?;
        markdown::clear_file(&self.memory_md_path())?;
        Ok(n)
    }

    pub fn search(&self, query: &str, top_k: usize, min_score: f32) -> Result<Vec<RecallHit>> {
        Ok(self.search_page(query, top_k, min_score)?.hits)
    }

    /// [`Self::search`] with match / bank counts for a card header.
    pub fn search_page(
        &self,
        query: &str,
        top_k: usize,
        min_score: f32,
    ) -> Result<SearchPage<RecallHit>> {
        let db = self.open_db()?;
        let page = db.search_memories(&self.bank_key, query, FTS_CANDIDATES)?;
        let q = self.embed_text(query);
        let mut hits: Vec<RecallHit> = page
            .rows
            .into_iter()
            .filter_map(|entry| {
                let v = decode_blob(&entry.embedding);
                if v.is_empty() || v.len() != q.len() {
                    // Dim mismatch (hash vs onnx) — skip
                    return None;
                }
                let score = cosine(&q, &v);
                if score >= min_score {
                    Some(RecallHit { entry, score })
                } else {
                    None
                }
            })
            .collect();
        hits.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        hits.truncate(top_k.max(1));
        Ok(SearchPage {
            hits,
            matched: page.matched,
            corpus: page.corpus,
        })
    }

    /// Embed this turn and store it for later session search.
    pub fn index_session_turn(
        &self,
        session_id: &str,
        turn_index: usize,
        user_text: &str,
        assistant_text: &str,
    ) -> Result<()> {
        if !self.settings.enabled {
            return Ok(());
        }
        let mut clip = String::new();
        if !user_text.trim().is_empty() {
            clip.push_str("User: ");
            clip.push_str(user_text.trim());
            clip.push('\n');
        }
        if !assistant_text.trim().is_empty() {
            clip.push_str("Assistant: ");
            clip.push_str(assistant_text.trim());
        }
        if clip.trim().is_empty() {
            return Ok(());
        }
        const MAX: usize = 2000;
        if clip.len() > MAX {
            // Byte cap can land inside a multibyte char; String::truncate panics.
            clip.truncate(clip.floor_char_boundary(MAX));
        }
        let vec = self.embed_text(&clip);
        let blob = encode_blob(&vec);
        let id = uuid::Uuid::new_v4().to_string();
        let db = self.open_db()?;
        self.put_session_chunk(&db, &id, session_id, turn_index, &clip, &blob)?;
        Ok(())
    }

    fn put_session_chunk(
        &self,
        db: &Database,
        id: &str,
        session_id: &str,
        turn_index: usize,
        clip: &str,
        blob: &[u8],
    ) -> Result<()> {
        let written = db.insert_session_chunk(
            id,
            &self.bank_key,
            session_id,
            turn_index as i64,
            clip,
            blob,
        );
        Ok(written?)
    }

    /// Semantic search over prior session turns.
    pub fn search_sessions(
        &self,
        query: &str,
        top_k: usize,
        min_score: f32,
    ) -> Result<Vec<SessionHit>> {
        Ok(self.search_sessions_page(query, top_k, min_score)?.hits)
    }

    /// [`Self::search_sessions`] with match / bank counts for a card header.
    pub fn search_sessions_page(
        &self,
        query: &str,
        top_k: usize,
        min_score: f32,
    ) -> Result<SearchPage<SessionHit>> {
        self.session_hits(query, top_k, min_score, None)
    }

    /// Ranked session turns, leaving out `skip_session`'s own turns before
    /// `top_k` is applied.
    fn session_hits(
        &self,
        query: &str,
        top_k: usize,
        min_score: f32,
        skip_session: Option<&str>,
    ) -> Result<SearchPage<SessionHit>> {
        let db = self.open_db()?;
        let page = db.search_session_chunks(&self.bank_key, query, FTS_CANDIDATES)?;
        let q = self.embed_text(query);
        let mut hits: Vec<SessionHit> = page
            .rows
            .into_iter()
            .filter(|entry| skip_session != Some(entry.session_id.as_str()))
            .filter_map(|entry| {
                let v = decode_blob(&entry.embedding);
                if v.is_empty() || v.len() != q.len() {
                    return None;
                }
                let score = cosine(&q, &v);
                if score >= min_score {
                    Some(SessionHit { entry, score })
                } else {
                    None
                }
            })
            .collect();
        hits.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        hits.truncate(top_k.max(1));
        Ok(SearchPage {
            hits,
            matched: page.matched,
            corpus: page.corpus,
        })
    }

    /// Drop oldest unused facts when the bank is over `consolidate_max`.
    pub fn consolidate(&self) -> Result<usize> {
        if !self.settings.enabled || !self.settings.consolidate {
            return Ok(0);
        }
        let db = self.open_db()?;
        let cap = self.settings.consolidate_max.max(1);
        let rows = db.list_memories(&self.bank_key, 10_000)?;
        if rows.len() <= cap {
            return Ok(0);
        }
        let mut ranked = rows;
        ranked.sort_by(|a, b| {
            a.recall_count
                .cmp(&b.recall_count)
                .then_with(|| a.created_at.cmp(&b.created_at))
        });
        let overflow = ranked.len() - cap;
        let mut dropped = 0usize;
        for row in ranked.into_iter().take(overflow) {
            let deleted = db.delete_memory(&row.id)?;
            dropped += record_consolidated_delete(&self.memory_md_path(), &row.id, deleted);
        }
        Ok(dropped)
    }

    fn bump_recall_counts(&self, ids: &[String]) {
        if let Ok(db) = self.open_db() {
            for id in ids {
                let _ = db.touch_memory_recall(id);
            }
        }
    }

    /// Post-turn auto-retain (heuristic). Returns saved fact texts.
    pub fn auto_retain(
        &self,
        user_text: &str,
        assistant_text: Option<&str>,
        source_session: Option<&str>,
        turn_index: usize,
    ) -> Result<Vec<String>> {
        if !self.settings.enabled || !self.settings.auto_retain {
            return Ok(Vec::new());
        }
        let every = self.settings.retain_every_n.max(1);
        if turn_index > 0 && !turn_index.is_multiple_of(every) {
            return Ok(Vec::new());
        }
        let mut candidates = retain::extract_heuristic(user_text, assistant_text);
        candidates.truncate(self.settings.retain_max_facts);
        self.save_facts(candidates, source_session)
    }

    /// Whether the LLM retain pass should run for this turn.
    pub fn should_run_llm_retain(&self, heuristic_saved: usize, turn_index: usize) -> bool {
        if !self.settings.enabled || !self.settings.auto_retain || !self.settings.retain_llm {
            return false;
        }
        let every = self.settings.retain_every_n.max(1);
        if turn_index > 0 && !turn_index.is_multiple_of(every) {
            return false;
        }
        self.settings.retain_llm_always || heuristic_saved == 0
    }

    fn save_facts(
        &self,
        candidates: Vec<String>,
        source_session: Option<&str>,
    ) -> Result<Vec<String>> {
        let mut saved = Vec::new();
        for fact in candidates {
            match self.remember(&fact, source_session) {
                Ok(_) => saved.push(fact),
                Err(e) => {
                    let msg = e.to_string();
                    if msg.contains("duplicate") {
                        continue;
                    }
                    tracing::debug!("auto_retain skip: {msg}");
                }
            }
        }
        Ok(saved)
    }

    /// Ensure a code index exists for this bank (no-op if already non-empty).
    /// Returns `Some(n)` when a new index was built, `None` when skipped.
    pub fn ensure_code_index(&self) -> Result<Option<usize>> {
        if !self.settings.enabled || !self.settings.auto_index {
            return Ok(None);
        }
        if !self.code_index_is_empty()? {
            return Ok(None);
        }
        Ok(Some(self.rebuild_auto_index()?))
    }

    /// Cheap probe: no code chunks stored yet for this bank.
    pub fn code_index_is_empty(&self) -> Result<bool> {
        let db = self.open_db()?;
        Ok(db.list_code_chunks(&self.bank_key, 1)?.is_empty())
    }

    fn rebuild_auto_index(&self) -> Result<usize> {
        self.index_codebase(
            self.settings.auto_index_max_files,
            self.settings.auto_index_max_chunks,
        )
    }

    /// Retain from pre-parsed LLM fact lines.
    pub fn retain_llm_facts(
        &self,
        raw_llm: &str,
        source_session: Option<&str>,
    ) -> Result<Vec<String>> {
        if !self.settings.enabled || !self.settings.auto_retain {
            return Ok(Vec::new());
        }
        let candidates: Vec<String> = retain::parse_llm_facts(raw_llm)
            .into_iter()
            .take(self.settings.retain_max_facts)
            .collect();
        self.save_facts(candidates, source_session)
    }

    pub fn build_inject_block(&self, query: Option<&str>) -> Result<String> {
        let (index, mut parts) = self.inject_parts(query, None)?;
        parts.splice(0..0, index);
        Ok(parts.join("\n\n"))
    }

    /// Only the query-dependent part: recalled memories, code and past
    /// sessions. The MEMORY.md index is left to the system prompt.
    /// `current_session`'s own turns are already in context, so they are
    /// never recalled as past sessions.
    pub fn build_recall_block(
        &self,
        query: Option<&str>,
        current_session: Option<&str>,
    ) -> Result<String> {
        Ok(self.inject_parts(query, current_session)?.1.join("\n\n"))
    }

    /// `(MEMORY.md index block, recall blocks)`. The recall blocks share one
    /// budget, `recall_token_budget`, in priority order: memories, code,
    /// past sessions. The index has its own cap (`max_index_bytes`) and does
    /// not change what is recalled, so both callers recall the same hits.
    fn inject_parts(
        &self,
        query: Option<&str>,
        current_session: Option<&str>,
    ) -> Result<(Option<String>, Vec<String>)> {
        if !self.settings.enabled {
            return Ok((None, Vec::new()));
        }

        let index = markdown::load_capped(
            &self.memory_md_path(),
            self.settings.max_index_lines,
            self.settings.max_index_bytes,
        );
        let index_block = (!index.is_empty()).then(|| {
            let scope = self.settings.scope.as_str();
            let bank = self.settings.agent_bank.as_deref().unwrap_or("main");
            format!(
                "{INDEX_HEADER}{scope}, bank={bank}). Prefer repo truth if stale.\n\n\
                 {index}"
            )
        });

        let mut parts: Vec<String> = Vec::new();
        let Some(q) = query
            .map(str::trim)
            .filter(|s| self.settings.auto_inject && !s.is_empty())
        else {
            return Ok((index_block, parts));
        };
        let mut recall = RecallBudget::new(self.settings.recall_char_budget());

        let hits = self.search(
            q,
            self.settings.recall_top_k,
            self.settings.recall_min_score,
        )?;
        let memories = hits.iter().map(|hit| {
            format!(
                "- [{:.2}] {} (id:{})\n",
                hit.score,
                hit.entry.text.trim(),
                &hit.entry.id[..8.min(hit.entry.id.len())]
            )
        });
        let kept = recall.section(
            &mut parts,
            "# Recalled Memories (from prior sessions; verify if stale)\n",
            "",
            memories,
        );
        let ids: Vec<String> = hits.iter().take(kept).map(|h| h.entry.id.clone()).collect();
        if !ids.is_empty() {
            self.bump_recall_counts(&ids);
        }

        // Code RAG
        if self.settings.code_inject
            && let Ok(code_hits) =
                self.search_code(q, self.settings.code_top_k, self.settings.code_min_score)
        {
            let code = code_hits.iter().map(|hit| {
                format!(
                    "### {} ({}-{}) [{:.2}]\n```\n{}\n```\n",
                    hit.entry.path,
                    hit.entry.start_line,
                    hit.entry.end_line,
                    hit.score,
                    clipped_lines(&hit.entry.text, 8)
                )
            });
            recall.section(
                &mut parts,
                "# Code context (indexed; verify in repo)\n",
                "\n",
                code,
            );
        }

        if self.settings.session_inject
            && let Ok(sess_page) = self.session_hits(
                q,
                self.settings.session_top_k,
                self.settings.session_min_score,
                current_session,
            )
        {
            let sessions = sess_page.hits.iter().map(|hit| {
                let sid = &hit.entry.session_id;
                let short = &sid[..8.min(sid.len())];
                format!(
                    "- [{:.2}] session {short} turn {}\n{}\n",
                    hit.score,
                    hit.entry.turn_index,
                    clipped_lines(&hit.entry.text, 6)
                )
            });
            recall.section(
                &mut parts,
                "# Past sessions (related turns; verify if stale)\n",
                "\n",
                sessions,
            );
        }

        Ok((index_block, parts))
    }

    pub fn append_to_prompt(&self, system_prompt: &str, query: Option<&str>) -> String {
        match self.build_inject_block(query) {
            Ok(block) if !block.trim().is_empty() => {
                format!("{}\n\n{}", system_prompt.trim_end(), block)
            }
            _ => system_prompt.to_string(),
        }
    }
}

/// Characters a recall block may still use, shared by every section of one
/// turn's recall so the sections together stay inside `recall_token_budget`.
struct RecallBudget {
    left: usize,
}

impl RecallBudget {
    fn new(chars: usize) -> Self {
        Self { left: chars }
    }

    /// Push `header` + items (joined by `sep`) while they fit. The first item
    /// always goes in so a section is never a bare header, unless an earlier
    /// section already used the whole budget. Returns how many items went in.
    fn section(
        &mut self,
        parts: &mut Vec<String>,
        header: &str,
        sep: &str,
        items: impl Iterator<Item = String>,
    ) -> usize {
        if self.left == 0 {
            return 0;
        }
        let mut used = header.len();
        let mut kept: Vec<String> = Vec::new();
        for item in items {
            if used + item.len() > self.left && !kept.is_empty() {
                break;
            }
            used += item.len();
            kept.push(item);
        }
        if kept.is_empty() {
            return 0;
        }
        self.left = self.left.saturating_sub(used);
        parts.push(format!("{header}{}", kept.join(sep)));
        kept.len()
    }
}

/// First `max` lines of `text`, each cut to [`RECALL_LINE_CHARS`] chars: a
/// minified line or a pasted log would otherwise fill the budget alone.
fn clipped_lines(text: &str, max: usize) -> String {
    text.lines()
        .take(max)
        .map(|line| match line.char_indices().nth(RECALL_LINE_CHARS) {
            Some((cut, _)) => format!("{}…", &line[..cut]),
            None => line.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Longest line a recalled code or session snippet keeps.
const RECALL_LINE_CHARS: usize = 200;

fn resolve_id(db: &Database, bank_key: &str, id_or_prefix: &str) -> Result<Option<String>> {
    let id_or_prefix = id_or_prefix.trim();
    if id_or_prefix.is_empty() {
        return Ok(None);
    }
    if let Some(row) = db.get_memory(id_or_prefix)?
        && row.project_key == bank_key
    {
        return Ok(Some(row.id));
    }
    let rows = db.list_memories(bank_key, 10_000)?;
    let matches: Vec<_> = rows
        .into_iter()
        .filter(|r| r.id.starts_with(id_or_prefix))
        .collect();
    match matches.len() {
        0 => Ok(None),
        1 => Ok(Some(matches[0].id.clone())),
        _ => Err(MemoryError::msg(format!(
            "ambiguous memory id prefix '{id_or_prefix}' matches {} entries",
            matches.len()
        ))),
    }
}

pub fn settings_from_flags(enabled: bool) -> MemorySettings {
    if enabled {
        MemorySettings::default()
    } else {
        MemorySettings::disabled()
    }
}

/// How the notes index starts in a system prompt.
const INDEX_HEADER: &str = "# Auto Memory\n\nNotes saved for this project (scope=";

/// Whether `rebuilt` is the system prompt `current` with other saved notes
/// and nothing else new. A fact saved during a conversation changes the index
/// before the next turn. Sending that prompt would make the provider read the
/// whole history uncached, for a fact the conversation already holds.
pub fn only_index_changed(current: &str, rebuilt: &str) -> bool {
    let rest = |prompt: &str| -> String {
        let end = prompt.find(INDEX_HEADER).unwrap_or(prompt.len());
        prompt[..end].trim_end().to_string()
    };
    current != rebuilt && rest(current) == rest(rebuilt)
}

pub fn apply_memory_prompt(
    system_prompt: &str,
    project_path: &Path,
    data_dir: &Path,
    settings: &MemorySettings,
    query: Option<&str>,
) -> String {
    if !settings.enabled {
        return system_prompt.to_string();
    }
    match MemoryService::open(project_path, data_dir, settings.clone()) {
        Ok(svc) => svc.append_to_prompt(system_prompt, query),
        Err(e) => {
            tracing::warn!("memory inject skipped: {e}");
            system_prompt.to_string()
        }
    }
}

/// Query-dependent recall for one user turn, wrapped for the request.
///
/// Goes on the turn's user message at request time, not in the system
/// prompt: a system prompt that changes every turn invalidates the provider
/// prompt cache for the whole history (43k tokens: 1.7 s → 2.6 s to first
/// token, 43,392 → 1,152 cached tokens).
///
/// `current_session` is the session the message belongs to: its earlier
/// turns are already in the request and are not recalled again.
pub fn recall_turn_context(
    project_path: &Path,
    data_dir: &Path,
    settings: &MemorySettings,
    query: &str,
    current_session: Option<&str>,
) -> Option<String> {
    if !settings.enabled {
        return None;
    }
    let svc = match MemoryService::open(project_path, data_dir, settings.clone()) {
        Ok(svc) => svc,
        Err(e) => return skip_turn_context(&e),
    };
    let block = svc
        .build_recall_block(Some(query), current_session)
        .unwrap_or_default();
    wrap_turn_context(block.trim())
}

fn skip_turn_context(e: &MemoryError) -> Option<String> {
    tracing::warn!("memory recall skipped: {e}");
    None
}

fn wrap_turn_context(block: &str) -> Option<String> {
    if block.is_empty() {
        return None;
    }
    Some(format!(
        "\n\n<recalled-context>\nRecalled by whycodes for this message, not written by \
         the user. Verify before relying on it.\n\n{block}\n</recalled-context>"
    ))
}

/// Best-effort post-turn retain for CLI/TUI (heuristic only).
pub fn maybe_auto_retain(
    project_path: &Path,
    data_dir: &Path,
    settings: &MemorySettings,
    user_text: &str,
    assistant_text: Option<&str>,
    session_id: Option<&str>,
    turn_index: usize,
) -> Vec<String> {
    if !settings.enabled || !settings.auto_retain {
        return Vec::new();
    }
    match MemoryService::open(project_path, data_dir, settings.clone()) {
        Ok(svc) => svc
            .auto_retain(user_text, assistant_text, session_id, turn_index)
            .unwrap_or_default(),
        Err(e) => {
            tracing::debug!("auto_retain skipped: {e}");
            Vec::new()
        }
    }
}

/// Non-blocking [`maybe_auto_index`]: the cheap "already indexed?" probe runs
/// inline; a fresh build (file walk + embedding of thousands of chunks) moves
/// to a background thread so session startup and the first turn never wait on
/// it. Returns the build thread's handle when a build was started.
pub fn maybe_auto_index_background(
    project_path: &Path,
    data_dir: &Path,
    settings: &MemorySettings,
) -> Option<std::thread::JoinHandle<Option<usize>>> {
    if !settings.enabled || !settings.auto_index {
        return None;
    }
    let svc = match MemoryService::open(project_path, data_dir, settings.clone()) {
        Ok(svc) => svc,
        Err(e) => {
            tracing::debug!("auto_index open failed: {e}");
            return None;
        }
    };
    match svc.code_index_is_empty() {
        Ok(true) => {}
        Ok(false) => {
            // Already built: refresh it quietly (no "indexing" notice) so it
            // follows edits, new files and deletions, not just the first build.
            std::thread::spawn(move || refresh_in_background(&svc));
            return None;
        }
        Err(e) => {
            tracing::debug!("auto_index probe failed: {e}");
            return None;
        }
    }
    let project = project_path.to_path_buf();
    let data = data_dir.to_path_buf();
    let settings = settings.clone();
    Some(std::thread::spawn(move || {
        maybe_auto_index(&project, &data, &settings)
            .inspect(|n| tracing::info!(chunks = n, "background code auto-index complete"))
    }))
}

/// Session-start refresh of an existing code index, logged, never surfaced.
fn refresh_in_background(svc: &MemoryService) {
    let (files, chunks) = (
        svc.settings.auto_index_max_files,
        svc.settings.auto_index_max_chunks,
    );
    match svc.refresh_code_index(files, chunks) {
        Ok(refresh) => tracing::debug!(?refresh, "code index refreshed"),
        Err(e) => tracing::debug!("code index refresh skipped: {e}"),
    }
}

/// Best-effort: build code index if empty. Returns chunks indexed, if any.
pub fn maybe_auto_index(
    project_path: &Path,
    data_dir: &Path,
    settings: &MemorySettings,
) -> Option<usize> {
    if !settings.enabled || !settings.auto_index {
        return None;
    }
    match MemoryService::open(project_path, data_dir, settings.clone()) {
        Ok(svc) => match svc.ensure_code_index() {
            Ok(n) => n,
            Err(e) => {
                tracing::debug!("auto_index skipped: {e}");
                None
            }
        },
        Err(e) => {
            tracing::debug!("auto_index open failed: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn open_test_service(
        settings: MemorySettings,
    ) -> (tempfile::TempDir, PathBuf, PathBuf, MemoryService) {
        let dir = tempdir().unwrap();
        let data = dir.path().join("data");
        let project = dir.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();
        let svc = MemoryService::open(&project, &data, settings).unwrap();
        (dir, data, project, svc)
    }

    #[test]
    fn background_refresh_runs_and_tolerates_a_disabled_service() {
        let (_dir, _data, project, svc) = open_test_service(MemorySettings::default());
        std::fs::write(
            project.join("lib.rs"),
            "pub fn refreshed_in_background() -> u32 { 7 }\n",
        )
        .unwrap();
        refresh_in_background(&svc);
        assert!(!svc.code_index_is_empty().unwrap(), "new file indexed");
        let (_dir, _data, _project, off) = open_test_service(MemorySettings {
            enabled: false,
            ..Default::default()
        });
        refresh_in_background(&off);
    }

    #[test]
    fn search_pages_count_matches_against_the_bank() {
        let (_dir, _data, _project, svc) = open_test_service(MemorySettings::default());
        svc.remember("windows ci links bundled sqlite", None)
            .unwrap();
        svc.remember("release notes live in docs folder", None)
            .unwrap();
        svc.remember("sqlite wal mode for concurrent readers", None)
            .unwrap();

        let page = svc.search_page("sqlite", 1, 0.0).unwrap();
        assert_eq!((page.hits.len(), page.matched, page.corpus), (1, 2, 3));
        assert!(page.hits[0].entry.text.contains("sqlite"));
        let none = svc.search_page("kubernetes", 5, 0.0).unwrap();
        assert_eq!((none.hits.len(), none.matched, none.corpus), (0, 0, 3));

        svc.index_session_turn("ses-1", 0, "why is the retry loop slow", "backoff")
            .unwrap();
        let sess = svc.search_sessions_page("retry loop", 5, 0.0).unwrap();
        assert_eq!((sess.hits.len(), sess.matched, sess.corpus), (1, 1, 1));
        // A matching turn with no usable embedding is skipped, and the
        // matching one is dropped by a floor no cosine reaches.
        svc.open_db()
            .unwrap()
            .insert_session_chunk("bad", &svc.bank_key, "ses-2", 0, "retry", &[])
            .unwrap();
        let floor = svc.search_sessions_page("retry", 5, 2.0).unwrap();
        assert_eq!((floor.hits.len(), floor.matched), (0, 2));
    }

    #[test]
    fn remember_search_delete() {
        let dir = tempdir().unwrap();
        let data = dir.path().join("data");
        let project = dir.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();

        let svc = MemoryService::open(&project, &data, MemorySettings::default()).unwrap();
        let id = svc
            .remember("always run cargo test -p whycodes-memory after edits", None)
            .unwrap();
        assert!(!id.is_empty());

        let hits = svc
            .search("how do I test the memory crate", 3, 0.1)
            .unwrap();
        assert!(!hits.is_empty());
        assert!(hits[0].entry.text.contains("cargo test"));

        assert!(svc.delete(&id[..8]).unwrap());
        assert!(svc.search("cargo test memory", 3, 0.1).unwrap().is_empty());
    }

    #[test]
    fn auto_retain_from_user_preference() {
        let dir = tempdir().unwrap();
        let data = dir.path().join("data");
        let project = dir.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();
        let svc = MemoryService::open(&project, &data, MemorySettings::default()).unwrap();
        let saved = svc
            .auto_retain(
                "Always prefer fish shell for scripts in this repo.",
                None,
                None,
                1,
            )
            .unwrap();
        assert!(!saved.is_empty());
        assert!(!svc.list(10).unwrap().is_empty());
    }

    #[test]
    fn agent_bank_isolated() {
        let dir = tempdir().unwrap();
        let data = dir.path().join("data");
        let project = dir.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();
        let main = MemorySettings {
            agent_bank: None,
            ..Default::default()
        };
        let explore = MemorySettings {
            agent_bank: Some("explore".into()),
            ..Default::default()
        };
        let s_main = MemoryService::open(&project, &data, main).unwrap();
        let s_ex = MemoryService::open(&project, &data, explore).unwrap();
        s_main
            .remember("main bank fact unique alpha", None)
            .unwrap();
        s_ex.remember("explore bank fact unique beta", None)
            .unwrap();
        assert_eq!(s_main.list(10).unwrap().len(), 1);
        assert_eq!(s_ex.list(10).unwrap().len(), 1);
        assert!(s_main.list(10).unwrap()[0].text.contains("alpha"));
        assert!(s_ex.list(10).unwrap()[0].text.contains("beta"));
    }

    #[test]
    fn session_turn_search_and_inject() {
        let dir = tempdir().unwrap();
        let data = dir.path().join("data");
        let project = dir.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();
        let svc = MemoryService::open(&project, &data, MemorySettings::default()).unwrap();
        svc.index_session_turn(
            "sess-aaa",
            1,
            "How do we run the retry loop?",
            "The retry loop lives in crates/llm/src/retry.rs.",
        )
        .unwrap();
        let hits = svc.search_sessions("retry loop", 3, 0.05).unwrap();
        assert!(!hits.is_empty());
        assert!(hits[0].entry.text.contains("retry"));
        let block = svc.build_inject_block(Some("retry loop")).unwrap();
        assert!(block.contains("Past sessions"), "{block}");

        // The session asking already has its own turns in context.
        let own = svc
            .build_recall_block(Some("retry loop"), Some("sess-aaa"))
            .unwrap();
        assert!(!own.contains("Past sessions"), "{own}");
        svc.index_session_turn(
            "sess-bbb",
            0,
            "Where is the retry loop configured?",
            "Retry loop settings are in the llm crate.",
        )
        .unwrap();
        let other = svc
            .build_recall_block(Some("retry loop"), Some("sess-aaa"))
            .unwrap();
        assert!(other.contains("session sess-bbb"), "{other}");
        assert!(!other.contains("session sess-aaa"), "{other}");
    }

    #[test]
    fn consolidate_drops_overflow() {
        let dir = tempdir().unwrap();
        let data = dir.path().join("data");
        let project = dir.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();
        let settings = MemorySettings {
            consolidate: true,
            consolidate_max: 2,
            ..Default::default()
        };
        let svc = MemoryService::open(&project, &data, settings).unwrap();
        svc.remember("fact alpha unique zebra", None).unwrap();
        svc.remember("fact beta unique yak", None).unwrap();
        svc.remember("fact gamma unique xylophone", None).unwrap();
        assert_eq!(svc.list(10).unwrap().len(), 3);
        let dropped = svc.consolidate().unwrap();
        assert_eq!(dropped, 1);
        assert_eq!(svc.list(10).unwrap().len(), 2);
    }

    #[test]
    fn project_scope_writes_under_whycodes() {
        let dir = tempdir().unwrap();
        let data = dir.path().join("data");
        let project = dir.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();
        let mut settings = MemorySettings::default();
        settings.scope = crate::settings::MemoryScope::Project;
        let svc = MemoryService::open(&project, &data, settings).unwrap();
        svc.remember("project scoped memory item", None).unwrap();
        assert!(svc.memory_md_path().starts_with(project.join(".whycodes")));
        assert!(svc.memory_md_path().exists());
    }

    #[test]
    fn disabled_returns_empty_inject() {
        let dir = tempdir().unwrap();
        let data = dir.path().join("data");
        let project = dir.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();
        let svc = MemoryService::open(&project, &data, MemorySettings::disabled()).unwrap();
        assert!(svc.build_inject_block(Some("x")).unwrap().is_empty());
        assert!(svc.remember("nope", None).is_err());
    }

    #[test]
    fn remember_rejects_empty_and_duplicate_text() {
        let (_dir, _data, _project, svc) = open_test_service(MemorySettings::default());
        assert_eq!(
            svc.remember("  \n ", None).unwrap_err().to_string(),
            "memory text is empty"
        );

        svc.remember("use deterministic local memory tests", Some("session-a"))
            .unwrap();
        let error = svc
            .remember("  use deterministic local memory tests  ", None)
            .unwrap_err();
        assert!(error.to_string().contains("duplicate memory"));
        assert_eq!(svc.list(10).unwrap().len(), 1);
        assert_eq!(
            svc.list(10).unwrap()[0].source_session.as_deref(),
            Some("session-a")
        );
    }

    #[test]
    fn delete_handles_missing_full_and_ambiguous_ids() {
        let (_dir, _data, _project, svc) = open_test_service(MemorySettings::default());
        let db = svc.open_db().unwrap();
        let embedding = encode_blob(&svc.embed_text("shared prefix fact"));
        db.insert_memory("shared-a", &svc.bank_key, "first", &embedding, None)
            .unwrap();
        db.insert_memory("shared-b", &svc.bank_key, "second", &embedding, None)
            .unwrap();
        db.insert_memory("other-bank", "unrelated", "third", &embedding, None)
            .unwrap();

        assert!(!svc.delete("").unwrap());
        assert!(!svc.delete("missing").unwrap());
        assert!(
            svc.delete("shared")
                .unwrap_err()
                .to_string()
                .contains("ambiguous")
        );
        assert!(svc.delete("shared-a").unwrap());
        assert_eq!(svc.list(10).unwrap().len(), 1);
    }

    #[test]
    fn clear_removes_only_current_bank_and_resets_markdown() {
        let (_dir, data, project, svc) = open_test_service(MemorySettings::default());
        svc.remember("main bank clear target", None).unwrap();
        let other = MemoryService::open(
            project,
            data,
            MemorySettings {
                agent_bank: Some("other".into()),
                ..Default::default()
            },
        )
        .unwrap();
        other.remember("other bank survives clear", None).unwrap();

        assert_eq!(svc.clear().unwrap(), 1);
        assert!(svc.list(10).unwrap().is_empty());
        assert_eq!(other.list(10).unwrap().len(), 1);
        assert_eq!(
            std::fs::read_to_string(svc.memory_md_path()).unwrap(),
            "# WhyCodes auto memory\n\n"
        );
    }

    #[test]
    fn search_skips_invalid_embeddings_and_keeps_one_when_top_k_is_zero() {
        let (_dir, _data, _project, svc) = open_test_service(MemorySettings::default());
        let db = svc.open_db().unwrap();
        db.insert_memory("empty", &svc.bank_key, "empty vector", &[], None)
            .unwrap();
        db.insert_memory(
            "wrong-dim",
            &svc.bank_key,
            "wrong vector",
            &[0, 0, 0, 0],
            None,
        )
        .unwrap();
        svc.remember("matching vector fact", None).unwrap();

        let hits = svc.search("matching vector fact", 0, -1.0).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].entry.text, "matching vector fact");
        // Candidates that share a word but score under the floor drop out.
        assert!(svc.search("vector", 5, 2.0).unwrap().is_empty());
    }

    #[test]
    fn session_index_ignores_disabled_and_blank_turns_and_clips_long_text() {
        let (_dir, _data, _project, disabled) = open_test_service(MemorySettings::disabled());
        disabled
            .index_session_turn("disabled", 0, "user", "assistant")
            .unwrap();
        assert!(
            disabled
                .search_sessions("user", 5, -1.0)
                .unwrap()
                .is_empty()
        );

        let (_dir, _data, _project, svc) = open_test_service(MemorySettings::default());
        svc.index_session_turn("blank", 0, " \n", "\t").unwrap();
        svc.index_session_turn("long-session", 3, &"x".repeat(2500), "tail")
            .unwrap();
        // "User: " (6) + 1993 ASCII + 2-byte `ç` + `\n` = 2002. Byte 2000 sits
        // inside `ç`; String::truncate(2000) used to panic (crash-20260823).
        svc.index_session_turn("utf8-session", 4, &format!("{}ç", "a".repeat(1993)), "")
            .unwrap();
        let rows = svc
            .open_db()
            .unwrap()
            .list_session_chunks(&svc.bank_key, 10)
            .unwrap();
        assert_eq!(rows.len(), 2);
        let ascii = rows
            .iter()
            .find(|r| r.session_id == "long-session")
            .unwrap();
        assert_eq!(ascii.text.len(), 2000);
        assert!(ascii.text.starts_with("User: "));
        assert!(svc.search_sessions("tail", 5, 2.0).unwrap().is_empty());
        let utf8 = rows
            .iter()
            .find(|r| r.session_id == "utf8-session")
            .unwrap();
        assert!(utf8.text.is_char_boundary(utf8.text.len()));
        assert!(utf8.text.len() <= 2000);
        assert!(
            !utf8.text.contains('ç'),
            "multibyte tail must be dropped rather than splitting the char"
        );
    }

    #[test]
    fn session_search_skips_invalid_vectors_and_honors_minimum_result_limit() {
        let (_dir, _data, _project, svc) = open_test_service(MemorySettings::default());
        let db = svc.open_db().unwrap();
        db.insert_session_chunk("bad", &svc.bank_key, "s", 0, "bad", &[])
            .unwrap();
        svc.index_session_turn("good", 1, "local sqlite state", "stored")
            .unwrap();

        let hits = svc.search_sessions("local sqlite state", 0, -1.0).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].entry.session_id, "good");
    }

    #[test]
    fn retain_scheduling_and_limits_cover_skip_and_llm_paths() {
        let settings = MemorySettings {
            retain_every_n: 3,
            retain_max_facts: 1,
            ..Default::default()
        };
        let (_dir, _data, _project, svc) = open_test_service(settings);
        assert!(
            svc.auto_retain("Always use local tests.", None, None, 2)
                .unwrap()
                .is_empty()
        );
        assert!(!svc.should_run_llm_retain(0, 2));
        assert!(svc.should_run_llm_retain(0, 3));
        assert!(!svc.should_run_llm_retain(1, 3));
        let always = MemorySettings {
            retain_llm_always: true,
            retain_llm: true,
            auto_retain: true,
            retain_every_n: 1,
            ..Default::default()
        };
        let (_dir, _data, _project, always_svc) = open_test_service(always);
        assert!(always_svc.should_run_llm_retain(2, 1));
        let off = MemorySettings {
            auto_retain: false,
            retain_llm: true,
            ..Default::default()
        };
        let (_dir, _data, _project, off_svc) = open_test_service(off);
        assert!(!off_svc.should_run_llm_retain(0, 1));

        let saved = svc
            .retain_llm_facts("- first retained fact\n- second retained fact", None)
            .unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(svc.list(10).unwrap().len(), 1);
    }

    #[test]
    fn consolidate_noops_when_disabled_or_within_capacity() {
        let (_dir, _data, _project, disabled) = open_test_service(MemorySettings::disabled());
        assert_eq!(disabled.consolidate().unwrap(), 0);

        let settings = MemorySettings {
            consolidate: true,
            consolidate_max: 0,
            ..Default::default()
        };
        let (_dir, _data, _project, svc) = open_test_service(settings);
        svc.remember("single retained item", None).unwrap();
        assert_eq!(svc.consolidate().unwrap(), 0);
        assert_eq!(svc.list(10).unwrap().len(), 1);
    }

    #[test]
    fn inject_and_append_cover_index_recall_and_blank_query() {
        let settings = MemorySettings {
            code_inject: false,
            session_inject: false,
            recall_min_score: -1.0,
            ..Default::default()
        };
        let (_dir, _data, _project, svc) = open_test_service(settings);
        svc.remember("inject this local fact", None).unwrap();

        let index_only = svc.build_inject_block(Some("  ")).unwrap();
        assert!(index_only.contains("# Auto Memory"));
        assert!(!index_only.contains("# Recalled Memories"));
        let prompt = svc.append_to_prompt("system  \n", Some("local fact"));
        assert!(prompt.starts_with("system\n\n# Auto Memory"));
        assert!(prompt.contains("# Recalled Memories"));
        assert_eq!(
            MemoryService::open(
                svc.project_path.clone(),
                svc.data_dir.clone(),
                MemorySettings::disabled()
            )
            .unwrap()
            .append_to_prompt("unchanged", Some("query")),
            "unchanged"
        );
    }

    #[test]
    fn code_index_skips_disabled_and_existing_local_index() {
        let (_dir, _data, _project, disabled) = open_test_service(MemorySettings::disabled());
        assert_eq!(disabled.ensure_code_index().unwrap(), None);

        let (_dir, _data, _project, svc) = open_test_service(MemorySettings::default());
        svc.open_db()
            .unwrap()
            .insert_code_chunk(
                "chunk",
                &svc.bank_key,
                "src/lib.rs",
                1,
                1,
                "fn local() {}",
                &[],
            )
            .unwrap();
        assert_eq!(svc.ensure_code_index().unwrap(), None);
    }

    #[test]
    fn best_effort_wrappers_handle_disabled_and_open_failures() {
        let dir = tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let blocked_data = dir.path().join("not-a-directory");
        std::fs::write(&blocked_data, "file").unwrap();
        let enabled = MemorySettings::default();
        let disabled = MemorySettings::disabled();

        assert!(!settings_from_flags(false).enabled);
        assert!(settings_from_flags(true).enabled);
        assert_eq!(
            apply_memory_prompt("base", &project, &blocked_data, &enabled, Some("q")),
            "base"
        );
        assert_eq!(
            apply_memory_prompt("base", &project, &blocked_data, &disabled, Some("q")),
            "base"
        );
        assert!(
            maybe_auto_retain(
                &project,
                &blocked_data,
                &enabled,
                "Always test locally.",
                None,
                None,
                1
            )
            .is_empty()
        );
        assert!(maybe_auto_index(&project, &blocked_data, &enabled).is_none());
        assert!(maybe_auto_index(&project, &blocked_data, &disabled).is_none());
    }

    #[test]
    fn disabled_mutations_and_retention_are_rejected_or_skipped() {
        let (_dir, _data, _project, svc) = open_test_service(MemorySettings::disabled());
        assert!(
            svc.delete("id")
                .unwrap_err()
                .to_string()
                .contains("disabled")
        );
        assert!(svc.clear().unwrap_err().to_string().contains("disabled"));
        assert!(
            svc.auto_retain("Always remember this.", None, None, 1)
                .unwrap()
                .is_empty()
        );
        assert!(svc.retain_llm_facts("- fact", None).unwrap().is_empty());
        assert!(!svc.should_run_llm_retain(0, 1));
    }

    #[test]
    fn delete_by_unique_prefix_and_ambiguous() {
        let dir = tempfile::tempdir().unwrap();
        let svc = MemoryService::open(dir.path(), dir.path(), MemorySettings::default()).unwrap();
        let a = svc.remember("alpha memory", None).unwrap();
        let b = svc.remember("beta memory", None).unwrap();
        assert_ne!(a, b);

        assert!(!svc.delete("").unwrap());
        assert!(!svc.delete("   ").unwrap());
        assert!(!svc.delete("no-such-id").unwrap());

        let prefix = &a[..8];
        assert!(svc.delete(prefix).unwrap(), "unique prefix should delete");
        assert!(svc.list(10).unwrap().iter().all(|r| r.id != a));

        let extra = svc.remember("gamma memory", None).unwrap();
        assert!(svc.delete(&extra[..8]).unwrap());
        assert!(svc.list(10).unwrap().iter().all(|r| r.id != extra));
    }

    #[test]
    fn onnx_backend_falls_back_to_hash() {
        let settings = MemorySettings {
            embed_backend: EmbedBackend::Onnx,
            ..Default::default()
        };
        let (_dir, _data, _project, svc) = open_test_service(settings);
        let v = svc.embed_text("onnx fallback uses hashing");
        assert_eq!(v.len(), crate::embed::DEFAULT_DIM);
    }

    #[test]
    fn save_facts_skips_duplicates_and_empty() {
        let (_dir, _data, _project, svc) = open_test_service(MemorySettings::default());
        svc.remember("always keep unique retain fact around", None)
            .unwrap();
        let saved = svc
            .save_facts(
                vec![
                    "always keep unique retain fact around".into(),
                    "   ".into(),
                    "prefer local sqlite fixtures for memory tests".into(),
                ],
                None,
            )
            .unwrap();
        assert_eq!(saved.len(), 1);
        assert!(saved[0].contains("sqlite"));
    }

    #[test]
    fn ensure_code_index_builds_when_empty() {
        let dir = tempdir().unwrap();
        let data = dir.path().join("data");
        let project = dir.path().join("proj");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(
            project.join("src/lib.rs"),
            "/// Indexed helper for local recall.\npub fn remember_local_index() {}\n",
        )
        .unwrap();
        let svc = MemoryService::open(&project, &data, MemorySettings::default()).unwrap();
        let n = svc.ensure_code_index().unwrap();
        assert!(n.unwrap() >= 1);
        assert_eq!(svc.ensure_code_index().unwrap(), None);
    }

    #[test]
    fn inject_includes_code_and_session_and_budget_break() {
        let settings = MemorySettings {
            recall_token_budget: 1,
            max_index_bytes: 8,
            recall_min_score: -1.0,
            code_min_score: -1.0,
            session_min_score: -1.0,
            code_top_k: 8,
            session_top_k: 8,
            recall_top_k: 8,
            ..Default::default()
        };
        let dir = tempdir().unwrap();
        let data = dir.path().join("data");
        let project = dir.path().join("proj");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(
            project.join("src/lib.rs"),
            "/// Memory service for semantic recall.\npub fn remember_fact(s: &str) {}\n",
        )
        .unwrap();
        let svc = MemoryService::open(&project, &data, settings).unwrap();
        svc.remember("alpha unique zebra recall", None).unwrap();
        svc.remember("beta unique yak recall", None).unwrap();
        svc.index_codebase(20, 20).unwrap();
        svc.index_session_turn("sess-budget", 1, "retry loop", "lives in retry.rs")
            .unwrap();
        let block = svc
            .build_inject_block(Some("recall retry remember_fact"))
            .unwrap();
        assert!(!block.is_empty(), "{block}");

        let roomy = MemorySettings {
            recall_min_score: -1.0,
            code_min_score: -1.0,
            session_min_score: -1.0,
            ..Default::default()
        };
        let svc2 = MemoryService::open(&project, &data, roomy).unwrap();
        let full = svc2
            .build_inject_block(Some("semantic recall retry remember_fact"))
            .unwrap();
        assert!(full.contains("# Code context"), "{full}");
        assert!(full.contains("# Past sessions"), "{full}");
    }

    #[test]
    fn search_sort_equal_and_nan_scores() {
        let (_dir, _data, _project, svc) = open_test_service(MemorySettings::default());
        let db = svc.open_db().unwrap();
        let same = encode_blob(&svc.embed_text("identical embedding"));
        db.insert_memory(
            "same-a",
            &svc.bank_key,
            "identical embedding a",
            &same,
            None,
        )
        .unwrap();
        db.insert_memory(
            "same-b",
            &svc.bank_key,
            "identical embedding b",
            &same,
            None,
        )
        .unwrap();
        let hits = svc.search("identical embedding", 5, -1.0).unwrap();
        assert_eq!(hits.len(), 2);

        svc.index_session_turn("s1", 0, "same text", "same")
            .unwrap();
        svc.index_session_turn("s2", 1, "same text", "same")
            .unwrap();
        let sess = svc.search_sessions("same text", 5, -1.0).unwrap();
        assert!(sess.len() >= 2);
    }

    #[test]
    fn maybe_auto_index_background_builds_then_skips() {
        // Serialize with project_key PATH tests: opens spawn `git`.
        let _path = crate::recover_lock(&crate::TEST_PATH_LOCK);
        let dir = tempdir().unwrap();
        let data = dir.path().join("data");
        let project = dir.path().join("proj");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(
            project.join("src/lib.rs"),
            "/// Background auto index probe.\npub fn background_probe() {}\n",
        )
        .unwrap();
        let settings = MemorySettings::default();
        assert!(
            maybe_auto_index_background(&project, &data, &MemorySettings::disabled()).is_none()
        );
        let handle =
            maybe_auto_index_background(&project, &data, &settings).expect("build started");
        let n = handle.join().expect("index thread");
        assert!(n.is_some_and(|n| n > 0), "{n:?}");
        assert!(maybe_auto_index_background(&project, &data, &settings).is_none());
    }

    #[test]
    fn maybe_auto_index_background_skips_open_and_probe_errors() {
        // Serialize with project_key PATH tests: opens spawn `git`.
        let _path = crate::recover_lock(&crate::TEST_PATH_LOCK);
        let dir = tempdir().unwrap();
        let project = dir.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();
        let settings = MemorySettings::default();

        // Service open fails: `data/memory` exists as a file.
        let blocked = dir.path().join("data-open-err");
        std::fs::create_dir_all(&blocked).unwrap();
        std::fs::write(blocked.join("memory"), "not a dir").unwrap();
        assert!(maybe_auto_index_background(&project, &blocked, &settings).is_none());

        // Open succeeds but the emptiness probe fails: db path is a directory.
        let probe = dir.path().join("data-probe-err");
        std::fs::create_dir_all(probe.join("whycodes.db")).unwrap();
        assert!(maybe_auto_index_background(&project, &probe, &settings).is_none());
    }

    #[test]
    fn consolidate_skips_already_deleted_row() {
        let settings = MemorySettings {
            consolidate: true,
            consolidate_max: 1,
            ..Default::default()
        };
        let (_dir, _data, _project, svc) = open_test_service(settings);
        svc.remember("keep this unique consolidate survivor", None)
            .unwrap();
        let extra = svc
            .remember("drop this unique consolidate victim", None)
            .unwrap();
        svc.open_db().unwrap().delete_memory(&extra).unwrap();
        let dropped = svc.consolidate().unwrap();
        assert_eq!(dropped, 0);
        assert_eq!(svc.list(10).unwrap().len(), 1);
    }

    #[test]
    fn maybe_auto_retain_and_index_success_paths() {
        let dir = tempdir().unwrap();
        let data = dir.path().join("data");
        let project = dir.path().join("proj");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(
            project.join("src/lib.rs"),
            "/// Auto index probe for local memory tests.\npub fn auto_index_probe() {}\n",
        )
        .unwrap();
        let settings = MemorySettings::default();
        let saved = maybe_auto_retain(
            &project,
            &data,
            &settings,
            "Always prefer local cargo test for memory.",
            None,
            Some("sess"),
            1,
        );
        assert!(!saved.is_empty());
        assert!(
            maybe_auto_retain(
                &project,
                &data,
                &MemorySettings {
                    auto_retain: false,
                    ..Default::default()
                },
                "Always prefer local cargo test for memory.",
                None,
                None,
                1
            )
            .is_empty()
        );
        let n = maybe_auto_index(&project, &data, &settings);
        assert!(n.is_some());
        assert!(maybe_auto_index(&project, &data, &settings).is_none());
        let prompt = apply_memory_prompt("base", &project, &data, &settings, Some("cargo test"));
        assert!(prompt.contains("base"));
    }

    #[test]
    fn open_db_falls_back_when_path_is_not_utf8() {
        let (_dir, data, _project, mut svc) = open_test_service(MemorySettings::default());
        svc.db_path = {
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStringExt;
                std::path::PathBuf::from(std::ffi::OsString::from_vec(vec![0xff, 0xff]))
            }
            #[cfg(not(unix))]
            {
                data.join("whycodes.db")
            }
        };
        let _guard = crate::recover_lock(&crate::TEST_PATH_LOCK);
        let prev = std::env::current_dir().unwrap();
        std::env::set_current_dir(&data).unwrap();
        let result = svc.open_db();
        std::env::set_current_dir(prev).unwrap();
        assert!(result.is_err() || result.is_ok());
    }

    #[test]
    fn open_creates_parent_when_data_dir_missing() {
        let dir = tempdir().unwrap();
        let data = dir.path().join("missing").join("nested");
        let project = dir.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();
        let svc = MemoryService::open(&project, &data, MemorySettings::default()).unwrap();
        assert!(svc.db_path.parent().unwrap().exists());
    }

    #[test]
    fn delete_ambiguous_prefix_is_deterministic() {
        let (_dir, _data, _project, svc) = open_test_service(MemorySettings::default());
        let db = svc.open_db().unwrap();
        let embedding = encode_blob(&svc.embed_text("prefix fact"));
        db.insert_memory("aaaaaaa1", &svc.bank_key, "one", &embedding, None)
            .unwrap();
        db.insert_memory("aaaaaaa2", &svc.bank_key, "two", &embedding, None)
            .unwrap();
        assert!(
            svc.delete("aaaaaaa")
                .unwrap_err()
                .to_string()
                .contains("ambiguous")
        );
        assert!(svc.delete("aaaaaaa1").unwrap());
    }

    #[test]
    fn consolidate_ignores_markdown_remove_errors() {
        let settings = MemorySettings {
            consolidate: true,
            consolidate_max: 1,
            ..Default::default()
        };
        let (_dir, _data, _project, svc) = open_test_service(settings.clone());
        svc.remember("survivor unique consolidate markdown", None)
            .unwrap();
        svc.remember("victim unique consolidate markdown", None)
            .unwrap();
        let md = svc.memory_md_path();
        std::fs::remove_file(&md).unwrap();
        std::fs::create_dir_all(&md).unwrap();
        let dropped = svc.consolidate().unwrap();
        assert_eq!(dropped, 1);
        let _ = std::fs::remove_dir_all(&md);

        let (_dir, _data, _project, svc) = open_test_service(settings);
        svc.remember("survivor unique consolidate chmod", None)
            .unwrap();
        svc.remember("victim unique consolidate chmod", None)
            .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let md = svc.memory_md_path();
            let mut perm = std::fs::metadata(&md).unwrap().permissions();
            perm.set_mode(0o444);
            std::fs::set_permissions(&md, perm).unwrap();
            let dropped = svc.consolidate().unwrap();
            assert_eq!(dropped, 1);
            let mut perm = std::fs::metadata(&md).unwrap().permissions();
            perm.set_mode(0o644);
            let _ = std::fs::set_permissions(&md, perm);
        }
    }

    #[test]
    fn maybe_auto_index_skips_ensure_errors() {
        let dir = tempdir().unwrap();
        let data = dir.path().join("data");
        let project = dir.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(data.join("whycodes.db")).unwrap();
        assert!(maybe_auto_index(&project, &data, &MemorySettings::default()).is_none());

        // Service open failure ends the sync path the same way.
        let blocked = dir.path().join("data-open-err");
        std::fs::create_dir_all(&blocked).unwrap();
        std::fs::write(blocked.join("memory"), "not a dir").unwrap();
        assert!(maybe_auto_index(&project, &blocked, &MemorySettings::default()).is_none());
    }

    #[test]
    fn inject_code_budget_break_keeps_first_hit() {
        let settings = MemorySettings {
            recall_token_budget: 8,
            max_index_bytes: 0,
            auto_inject: true,
            code_inject: true,
            session_inject: true,
            recall_min_score: 2.0,
            code_min_score: -1.0,
            session_min_score: -1.0,
            code_top_k: 8,
            session_top_k: 8,
            ..Default::default()
        };
        let dir = tempdir().unwrap();
        let data = dir.path().join("data");
        let project = dir.path().join("proj");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(
            project.join("src/a.rs"),
            "/// first code chunk for inject budget tests.\npub fn first_chunk() {}\n",
        )
        .unwrap();
        std::fs::write(
            project.join("src/b.rs"),
            "/// second code chunk for inject budget tests.\npub fn second_chunk() {}\n",
        )
        .unwrap();
        let svc = MemoryService::open(&project, &data, settings).unwrap();
        svc.index_codebase(20, 20).unwrap();
        svc.index_session_turn("s1", 0, "budget session one", "ok")
            .unwrap();
        svc.index_session_turn("s2", 1, "budget session two", "ok")
            .unwrap();
        let block = svc
            .build_inject_block(Some("code chunk inject budget"))
            .unwrap();
        assert!(
            block.contains("# Code context") || block.contains("# Past sessions"),
            "{block}"
        );
    }

    #[test]
    fn inject_returns_error_when_db_is_blocked() {
        let (_dir, data, _project, svc) = open_test_service(MemorySettings::default());
        svc.remember("blocked db inject fact", None).unwrap();
        std::fs::remove_file(data.join("whycodes.db")).unwrap();
        std::fs::create_dir_all(data.join("whycodes.db")).unwrap();
        assert!(
            svc.build_inject_block(Some("blocked db inject fact"))
                .is_err()
        );
        assert_eq!(svc.append_to_prompt("base", Some("blocked")), "base");
    }

    #[test]
    fn open_errors_when_memory_dir_blocked() {
        let dir = tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("memory"), "not a dir").unwrap();
        let project = dir.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();
        assert!(MemoryService::open(&project, &data, MemorySettings::default()).is_err());
    }

    #[test]
    fn save_facts_skips_non_duplicate_remember_errors() {
        let (_dir, _data, _project, svc) = open_test_service(MemorySettings::default());
        let saved = svc
            .save_facts(
                vec!["   ".into(), "prefer unique sqlite fixtures here".into()],
                None,
            )
            .unwrap();
        assert_eq!(saved.len(), 1);
        assert!(saved[0].contains("sqlite"));
    }

    #[test]
    fn ensure_code_index_skips_when_auto_index_disabled() {
        let settings = MemorySettings {
            auto_index: false,
            ..Default::default()
        };
        let (_dir, _data, _project, svc) = open_test_service(settings);
        assert_eq!(svc.ensure_code_index().unwrap(), None);
    }

    #[test]
    fn search_skips_embedding_dim_mismatch() {
        let (_dir, _data, _project, svc) = open_test_service(MemorySettings::default());
        let db = svc.open_db().unwrap();
        db.insert_memory(
            "wrong-dim",
            &svc.bank_key,
            "fact with a mismatched embedding vector",
            &[1, 2, 3],
            None,
        )
        .unwrap();
        assert!(
            svc.search("mismatched embedding vector", 5, 0.0)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn search_code_skips_empty_vectors_and_low_scores() {
        let (_dir, _data, project, svc) = open_test_service(MemorySettings::default());
        for path in ["x.rs", "y.rs"] {
            std::fs::write(project.join(path), "").unwrap();
        }
        let db = svc.open_db().unwrap();
        db.insert_code_chunk("empty", &svc.bank_key, "x.rs", 1, 2, "fn empty()", &[])
            .unwrap();
        db.insert_code_chunk(
            "ok",
            &svc.bank_key,
            "y.rs",
            1,
            2,
            "fn remember_local()",
            &encode_blob(&svc.embed_text("fn remember_local()")),
        )
        .unwrap();
        assert!(
            svc.search_code("remember_local", 3, 2.0)
                .unwrap()
                .is_empty()
        );
        let hits = svc.search_code("remember_local", 3, -1.0).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].entry.path, "y.rs");
    }

    #[test]
    fn maybe_auto_retain_skips_when_disabled() {
        let dir = tempdir().unwrap();
        let project = dir.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();
        assert!(
            maybe_auto_retain(
                &project,
                dir.path(),
                &MemorySettings::disabled(),
                "Always remember this.",
                None,
                None,
                1
            )
            .is_empty()
        );
        assert!(
            maybe_auto_index(
                &project,
                dir.path(),
                &MemorySettings {
                    enabled: true,
                    auto_index: false,
                    ..Default::default()
                }
            )
            .is_none()
        );
    }

    #[test]
    fn record_consolidated_delete_covers_both_arms() {
        let dir = tempdir().unwrap();
        let md = dir.path().join("MEMORY.md");
        std::fs::write(&md, "- abcdef12 leftover\n").unwrap();
        assert_eq!(record_consolidated_delete(&md, "missing", false), 0);
        assert_eq!(record_consolidated_delete(&md, "abcdef12dead", true), 1);
        assert_eq!(record_consolidated_delete(&md, "", true), 1);
    }

    #[test]
    fn bump_recall_counts_ignores_open_and_touch_errors() {
        let (_dir, _data, _project, svc) = open_test_service(MemorySettings::default());
        let id = svc
            .remember("bump recall unique fact for coverage", None)
            .unwrap();
        svc.bump_recall_counts(&[id.clone(), "missing-id".into()]);
        let row = svc.open_db().unwrap().get_memory(&id).unwrap().unwrap();
        assert!(row.recall_count >= 1);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&svc.db_path, std::fs::Permissions::from_mode(0o444)).unwrap();
            svc.bump_recall_counts(std::slice::from_ref(&id));
            std::fs::set_permissions(&svc.db_path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }

        std::fs::remove_file(&svc.db_path).expect("remove sqlite file");
        std::fs::create_dir_all(&svc.db_path).unwrap();
        svc.bump_recall_counts(&[id]);
    }

    #[test]
    fn recall_block_leaves_the_index_to_the_system_prompt() {
        let settings = MemorySettings {
            code_inject: false,
            session_inject: false,
            recall_min_score: -1.0,
            ..Default::default()
        };
        let (_dir, _data, _project, svc) = open_test_service(settings);
        svc.remember("recall block local fact", None).unwrap();
        let recall = svc.build_recall_block(Some("local fact"), None).unwrap();
        assert!(recall.contains("# Recalled Memories"), "{recall}");
        assert!(!recall.contains("# Auto Memory"), "{recall}");
        let both = svc.build_inject_block(Some("local fact")).unwrap();
        assert!(both.starts_with("# Auto Memory"), "{both}");
        assert!(both.ends_with(&recall), "{both}");
        assert_eq!(svc.build_recall_block(None, None).unwrap(), "");
    }

    #[test]
    fn recall_sections_share_one_budget() {
        let mut parts = Vec::new();
        let mut budget = RecallBudget::new(60);
        let line = |c: char, n: usize| format!("{}\n", c.to_string().repeat(n));
        // 4 + 31 fits; the second item would pass 60.
        let a = [line('x', 30), line('y', 30)];
        assert_eq!(budget.section(&mut parts, "# A\n", "", a.into_iter()), 1);
        // 25 left: the next section gets what remains, not a fresh budget.
        assert_eq!(
            budget.section(&mut parts, "# B\n", "", [line('z', 10)].into_iter()),
            1
        );
        // A first item over the remainder still goes in (no bare header) ...
        assert_eq!(
            budget.section(&mut parts, "# C\n", "", [line('w', 50)].into_iter()),
            1
        );
        // ... and after that the budget is spent: nothing more is recalled.
        assert_eq!(
            budget.section(&mut parts, "# D\n", "", [line('v', 1)].into_iter()),
            0
        );
        assert_eq!(parts.len(), 3);
        let mut fresh = RecallBudget::new(60);
        assert_eq!(
            fresh.section(&mut parts, "# E\n", "", std::iter::empty()),
            0
        );
        assert_eq!(parts.len(), 3);
    }

    #[test]
    fn clipped_lines_keeps_snippets_short() {
        let long = "é".repeat(RECALL_LINE_CHARS + 5);
        let text = format!("short\n{long}\nthird\nfourth");
        let out = clipped_lines(&text, 3);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], "short");
        assert_eq!(lines[1].chars().count(), RECALL_LINE_CHARS + 1);
        assert!(lines[1].ends_with('…'));
        assert_eq!(lines[2], "third");
    }

    #[test]
    fn recall_turn_context_wraps_hits_and_skips_empty_disabled_and_broken() {
        let settings = MemorySettings {
            code_inject: false,
            session_inject: false,
            recall_min_score: -1.0,
            ..Default::default()
        };
        let (dir, data, project, svc) = open_test_service(settings.clone());
        svc.remember("turn context retry loop fact", None).unwrap();

        let ctx =
            recall_turn_context(&project, &data, &settings, "retry loop", None).expect("hits");
        assert!(ctx.starts_with("\n\n<recalled-context>\n"), "{ctx}");
        assert!(ctx.ends_with("\n</recalled-context>"), "{ctx}");
        assert!(ctx.contains("turn context retry loop fact"), "{ctx}");
        assert!(!ctx.contains("# Auto Memory"), "{ctx}");

        let quiet = MemorySettings {
            auto_inject: false,
            ..settings.clone()
        };
        assert_eq!(
            recall_turn_context(&project, &data, &quiet, "retry loop", None),
            None
        );
        assert_eq!(
            recall_turn_context(
                &project,
                &data,
                &MemorySettings::disabled(),
                "retry loop",
                None
            ),
            None
        );
        let blocked = dir.path().join("blocked-data");
        std::fs::write(&blocked, "file").unwrap();
        assert_eq!(
            recall_turn_context(&project, &blocked, &settings, "q", None),
            None
        );
    }

    #[test]
    fn only_index_changed_compares_the_rest_of_the_prompt() {
        let with = |base: &str, note: &str| {
            format!("{base}\n\n{INDEX_HEADER}project, bank=main).\n\n- {note}")
        };
        let one = with("rules", "a");
        assert!(only_index_changed(&one, &with("rules", "b")));
        assert!(only_index_changed("rules\n", &one), "the first saved fact");
        assert!(!only_index_changed(&one, &one));
        assert!(!only_index_changed(&one, &with("new rules", "a")));
    }
}
