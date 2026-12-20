//! Multi-candidate matching and confidence classification for inferred E-Hentai / ExHentai lookups.
//!
//! Only used when an archive has no reliable source (explicit gallery URL, known `source_url` /
//! `source:` gallery URL, or verified `gid:` lookup). Evaluates candidate metadata across title
//! (both Romanized/English `title` and `title_jpn`), creator (`artist`/`group` tags and bracketed
//! names), volume/part markers, edition/extra markers, scanlator groups, page count (`filecount`),
//! language, and cover-search provenance so fuzzy cover hits, wrong volumes, wrong scanlations, or
//! unresolved ties are never silently treated as confirmed.

use crate::series::strip_brackets;
use regex::Regex;
use serde::{Deserialize, Serialize};
use shuku_store::Tag;
use std::{collections::HashMap, sync::OnceLock};

/// Minimum score lead required over the runner-up to avoid treating a close pair as a tie.
const TIE_MARGIN: i32 = 10;
const MAX_SCORED_CANDIDATES: usize = 12;
const MAX_CANDIDATE_TAGS: usize = 64;

/// Confidence tier of an E-Hentai lookup result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchConfidence {
    /// Explicit gallery URL, existing E-Hentai `source_url`/`source:` URL, or verified `gid:`.
    Direct,
    /// Inferred from search candidates with strong corroborating evidence and clear separation.
    High,
    /// Inferred best candidate with real corroborating signals and no hard conflict, but
    /// insufficient confirmation for silent auto-apply (for example cross-language works).
    NeedsReview,
}

/// Per-dimension comparison evidence exposed for human or external agent review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchSignals {
    pub title: String,
    pub creator: String,
    pub volume: String,
    pub pages: String,
    pub language: String,
    pub scanlator: String,
    pub from_cover: bool,
    pub from_title: bool,
    pub score: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_up_score: Option<i32>,
}

/// Structured summary of an evaluated E-Hentai/ExHentai search candidate exposed for agent/human
/// review on ambiguous (`Uncertain`) or multi-candidate inferred lookups.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScoredCandidate {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_jpn: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pages: Option<u32>,
    pub qualified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    pub signals: MatchSignals,
}

/// Structured match summary returned on preview and review-queue candidates so any user or
/// external agent can verify the candidate gallery URL, titles, page count, and match evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchInfo {
    pub confidence: MatchConfidence,
    pub candidate_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_title_jpn: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_pages: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signals: Option<MatchSignals>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<ScoredCandidate>,
}

#[derive(Debug, Clone)]
pub(crate) struct CandidateInfo {
    pub gid: u64,
    pub token: String,
    pub site: &'static str,
    pub title: Option<String>,
    pub title_jpn: Option<String>,
    pub filecount: Option<u32>,
    pub tags: Vec<Tag>,
    pub from_cover: bool,
    pub from_title: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Selection {
    Picked {
        index: usize,
        confidence: MatchConfidence,
        signals: MatchSignals,
        reason: Option<String>,
        /// True when cover-stage result is clean enough to skip the fallback title search.
        allow_cover_short_circuit: bool,
        candidates: Vec<ScoredCandidate>,
    },
    Uncertain {
        reason: String,
        candidates: Vec<ScoredCandidate>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PartKind {
    First,
    Middle,
    Last,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VolumeKey {
    Number(u32),
    Part(PartKind),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Lang {
    Japanese,
    Chinese,
    English,
    Korean,
    Other(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScriptMask {
    None,
    Latin,
    Cjk,
    Mixed,
}

impl ScriptMask {
    fn of(text: &str) -> Self {
        let mut latin = false;
        let mut cjk = false;
        for ch in text.chars() {
            if ch.is_ascii_alphabetic() {
                latin = true;
            } else if is_cjk_or_kana_or_hangul(ch) {
                cjk = true;
            }
        }
        match (latin, cjk) {
            (true, true) => Self::Mixed,
            (true, false) => Self::Latin,
            (false, true) => Self::Cjk,
            (false, false) => Self::None,
        }
    }

    fn shares_script(self, other: Self) -> bool {
        match (self, other) {
            (Self::None, _) | (_, Self::None) => false,
            (Self::Mixed, _) | (_, Self::Mixed) => true,
            (a, b) => a == b,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum TitleMatch {
    None,
    Partial,
    Strong,
    Exact,
}

impl TitleMatch {
    fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Partial => "partial",
            Self::Strong => "strong",
            Self::Exact => "exact",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CreatorMatch {
    Match,
    Unknown,
    Mismatch,
}

impl CreatorMatch {
    fn as_str(self) -> &'static str {
        match self {
            Self::Match => "match",
            Self::Unknown => "unknown",
            Self::Mismatch => "mismatch",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VolumeMatch {
    Match,
    Neutral,
    MissingOnCandidate,
    ExtraOnCandidate,
    Conflict,
}

impl VolumeMatch {
    fn as_str(self) -> &'static str {
        match self {
            Self::Match => "match",
            Self::Neutral => "neutral",
            Self::MissingOnCandidate => "missing_on_candidate",
            Self::ExtraOnCandidate => "extra_on_candidate",
            Self::Conflict => "conflict",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PageMatch {
    Exact,
    Close,
    Compatible,
    Far,
    Conflict,
    Unknown,
}

impl PageMatch {
    fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::Close => "close",
            Self::Compatible => "compatible",
            Self::Far => "far",
            Self::Conflict => "conflict",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LanguageMatch {
    Match,
    Unknown,
    Mismatch,
}

impl LanguageMatch {
    fn as_str(self) -> &'static str {
        match self {
            Self::Match => "match",
            Self::Unknown => "unknown",
            Self::Mismatch => "mismatch",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScanlatorMatch {
    Match,
    Unknown,
    MissingOnCandidate,
    Mismatch,
}

impl ScanlatorMatch {
    fn as_str(self) -> &'static str {
        match self {
            Self::Match => "match",
            Self::Unknown => "unknown",
            Self::MissingOnCandidate => "missing_on_candidate",
            Self::Mismatch => "mismatch",
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Evidence {
    title: TitleMatch,
    creator: CreatorMatch,
    volume: VolumeMatch,
    pages: PageMatch,
    language: LanguageMatch,
    scanlator: ScanlatorMatch,
    extra_conflict: bool,
    plausibly_cross_language: bool,
    from_cover: bool,
    from_title: bool,
}

struct LocalClues {
    core_title: String,
    raw_stripped: String,
    volume: Option<VolumeKey>,
    extra_markers: Vec<&'static str>,
    creators: Vec<String>,
    scanlators: Vec<String>,
    language: Option<Lang>,
    page_count: Option<u32>,
}

struct CandidateClues {
    core_titles: Vec<String>,
    raw_stripped: Vec<String>,
    volumes: Vec<VolumeKey>,
    extra_markers: Vec<&'static str>,
    creators: Vec<String>,
    scanlators: Vec<String>,
    language: Option<Lang>,
    page_count: Option<u32>,
}

/// Cleaned title text suitable for an E-Hentai text search query: strips bracketed metadata such as
/// `[Circle]`, `(C103)`, `[Chinese]`, or `[123456]` when non-empty core text remains, while
/// preserving unbracketed titles verbatim.
pub(crate) fn search_title_query(title: &str) -> String {
    let trimmed = title.trim();
    if !trimmed.contains(['[', ']', '(', ')', '（', '）', '【', '】', '〔', '〕', '"']) {
        return trimmed.to_owned();
    }
    let stripped = clean_spaces(&strip_brackets(trimmed).replace('"', " "));
    if stripped.is_empty() {
        clean_spaces(&trimmed.replace('"', " "))
    } else {
        stripped
    }
}

pub(crate) fn select_best(
    title: &str,
    tags: &[Tag],
    page_count: Option<u32>,
    candidates: &[CandidateInfo],
) -> Selection {
    if candidates.is_empty() {
        return Selection::Uncertain {
            reason: "没有找到可比较的候选画廊".into(),
            candidates: Vec::new(),
        };
    }
    let local = LocalClues::build(title, tags, page_count);
    let mut ranked: Vec<(usize, i32, Evidence)> = Vec::new();
    let mut evaluated: Vec<(bool, i32, u64, ScoredCandidate)> =
        Vec::with_capacity(candidates.len());
    let mut saw_volume_conflict = false;
    let mut saw_extra_conflict = false;
    let mut saw_page_conflict = false;

    for (idx, cand) in candidates.iter().enumerate() {
        let clues = CandidateClues::build(cand);
        let ev = evaluate(&local, &clues, cand.from_cover, cand.from_title);
        let cand_score = score(&ev);
        let rejection_reason = if ev.volume == VolumeMatch::Conflict {
            saw_volume_conflict = true;
            Some("volume_conflict")
        } else if ev.extra_conflict {
            saw_extra_conflict = true;
            Some("extra_or_collection_conflict")
        } else if ev.pages == PageMatch::Conflict
            && !(ev.title == TitleMatch::Exact && ev.creator == CreatorMatch::Match)
        {
            saw_page_conflict = true;
            Some("page_count_conflict")
        } else {
            if ev.pages == PageMatch::Conflict {
                saw_page_conflict = true;
            }
            if !is_qualified(&ev) {
                Some("insufficient_corroboration")
            } else {
                None
            }
        };
        let qualified = rejection_reason.is_none();
        if qualified {
            ranked.push((idx, cand_score, ev));
        }
        evaluated.push((
            qualified,
            cand_score,
            cand.gid,
            build_scored_candidate(cand, &ev, cand_score, qualified, rejection_reason),
        ));
    }

    evaluated.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    evaluated.truncate(MAX_SCORED_CANDIDATES);
    let scored_candidates: Vec<ScoredCandidate> =
        evaluated.into_iter().map(|(_, _, _, sc)| sc).collect();

    if ranked.is_empty() {
        let reason = if saw_volume_conflict {
            "候选卷号或话数与当前归档冲突，已拒绝自动匹配（请核对后指定画廊地址）"
        } else if saw_extra_conflict {
            "候选为番外、特典或合集等不同版本，与当前归档冲突，已拒绝自动匹配（请核对后指定画廊地址）"
        } else if saw_page_conflict {
            "候选页数与当前归档差异过大，已拒绝自动匹配（请核对后指定画廊地址）"
        } else {
            "候选缺少足够的标题或作者佐证，无法自动确认匹配（请核对后指定画廊地址）"
        };
        return Selection::Uncertain {
            reason: reason.into(),
            candidates: scored_candidates,
        };
    }

    ranked.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| candidates[a.0].gid.cmp(&candidates[b.0].gid))
    });

    let (best_idx, best_score, best_ev) = ranked[0];
    let runner_up_score = ranked.get(1).map(|(_, s, _)| *s);
    if let Some(second_score) = runner_up_score
        && best_score - second_score < TIE_MARGIN
    {
        return Selection::Uncertain {
            reason: "找到多个相近候选，无法自动区分，请核对后指定画廊地址".into(),
            candidates: scored_candidates,
        };
    }

    let confidence = classify_confidence(&best_ev);
    let reason = (confidence == MatchConfidence::NeedsReview).then(|| review_reason(&best_ev));
    let allow_cover_short_circuit = confidence == MatchConfidence::High
        && best_ev.title == TitleMatch::Exact
        && !matches!(
            best_ev.scanlator,
            ScanlatorMatch::Mismatch | ScanlatorMatch::MissingOnCandidate
        );
    let signals = make_signals(&best_ev, best_score, runner_up_score);
    Selection::Picked {
        index: best_idx,
        confidence,
        signals,
        reason,
        allow_cover_short_circuit,
        candidates: scored_candidates,
    }
}

fn make_signals(ev: &Evidence, cand_score: i32, runner_up_score: Option<i32>) -> MatchSignals {
    MatchSignals {
        title: ev.title.as_str().into(),
        creator: ev.creator.as_str().into(),
        volume: ev.volume.as_str().into(),
        pages: ev.pages.as_str().into(),
        language: ev.language.as_str().into(),
        scanlator: ev.scanlator.as_str().into(),
        from_cover: ev.from_cover,
        from_title: ev.from_title,
        score: cand_score,
        runner_up_score,
    }
}

fn build_scored_candidate(
    cand: &CandidateInfo,
    ev: &Evidence,
    cand_score: i32,
    qualified: bool,
    rejection_reason: Option<&'static str>,
) -> ScoredCandidate {
    let tags = cand
        .tags
        .iter()
        .take(MAX_CANDIDATE_TAGS)
        .map(|t| {
            if t.namespace.is_empty() {
                t.value.clone()
            } else {
                format!("{}:{}", t.namespace, t.value)
            }
        })
        .collect();
    ScoredCandidate {
        url: format!("https://{}/g/{}/{}/", cand.site, cand.gid, cand.token),
        title: cand.title.clone(),
        title_jpn: cand.title_jpn.clone(),
        pages: cand.filecount,
        qualified,
        rejection_reason: rejection_reason.map(str::to_owned),
        tags,
        signals: make_signals(ev, cand_score, None),
    }
}

fn review_reason(ev: &Evidence) -> String {
    let mut parts = Vec::new();
    if ev.title == TitleMatch::None {
        parts.push("跨语言候选缺少标题字面重合，但作者、封面与页数相符");
    } else if ev.title == TitleMatch::Partial {
        parts.push("标题仅部分重合");
    }
    if ev.scanlator == ScanlatorMatch::Mismatch {
        parts.push("汉化/扫描组标记与本地归档不一致");
    }
    if ev.language == LanguageMatch::Mismatch && ev.title != TitleMatch::None {
        parts.push("语言标记与本地归档不一致");
    }
    if ev.creator == CreatorMatch::Mismatch {
        parts.push("作者或社团线索不一致");
    }
    if matches!(
        ev.volume,
        VolumeMatch::MissingOnCandidate | VolumeMatch::ExtraOnCandidate
    ) {
        parts.push("卷号标记仅一侧存在");
    }
    if matches!(
        ev.pages,
        PageMatch::Compatible | PageMatch::Far | PageMatch::Conflict
    ) {
        parts.push("页数存在差异");
    }
    if parts.is_empty() {
        "候选缺少足够交叉佐证，建议人工或外部 Agent 复核".into()
    } else {
        format!("{}，建议人工或外部 Agent 复核", parts.join("；"))
    }
}

fn is_qualified(ev: &Evidence) -> bool {
    // Do not accept a candidate whose penalties outweigh positive corroboration.
    if score(ev) < 20 {
        return false;
    }
    // Disallow creator contradiction unless the normalized core title is an exact match.
    if ev.creator == CreatorMatch::Mismatch && ev.title != TitleMatch::Exact {
        return false;
    }
    // Never accept a cross-language/no-title candidate whose volume marker disagrees in presence.
    if ev.title == TitleMatch::None
        && matches!(
            ev.volume,
            VolumeMatch::MissingOnCandidate | VolumeMatch::ExtraOnCandidate
        )
    {
        return false;
    }
    match ev.title {
        TitleMatch::Exact | TitleMatch::Strong => true,
        TitleMatch::Partial => {
            ev.creator == CreatorMatch::Match
                || ev.from_cover
                || matches!(ev.pages, PageMatch::Exact | PageMatch::Close)
                || ev.volume == VolumeMatch::Match
                || ev.language == LanguageMatch::Match
        }
        // Cross-language same work: allow without title string overlap only when plausibly
        // cross-language (never same-language zero-overlap works by the same author) and
        // creator, cover, and exact/close/compatible page count corroborate the match.
        TitleMatch::None => {
            ev.plausibly_cross_language
                && ev.creator == CreatorMatch::Match
                && ev.from_cover
                && matches!(
                    ev.pages,
                    PageMatch::Exact | PageMatch::Close | PageMatch::Compatible
                )
        }
    }
}

fn score(ev: &Evidence) -> i32 {
    let mut total = 0;
    total += match ev.title {
        TitleMatch::Exact => 50,
        TitleMatch::Strong => 35,
        TitleMatch::Partial => 15,
        TitleMatch::None => 0,
    };
    total += match ev.creator {
        CreatorMatch::Match => 25,
        CreatorMatch::Unknown => 0,
        CreatorMatch::Mismatch => -25,
    };
    total += match ev.volume {
        VolumeMatch::Match => 20,
        VolumeMatch::Neutral => 0,
        VolumeMatch::MissingOnCandidate | VolumeMatch::ExtraOnCandidate => -20,
        VolumeMatch::Conflict => -100,
    };
    total += match ev.pages {
        PageMatch::Exact => 20,
        PageMatch::Close => 12,
        PageMatch::Compatible => 4,
        PageMatch::Unknown => 0,
        PageMatch::Far => -8,
        PageMatch::Conflict => -40,
    };
    total += match ev.language {
        LanguageMatch::Match => 12,
        LanguageMatch::Unknown => 0,
        LanguageMatch::Mismatch => -10,
    };
    total += match ev.scanlator {
        ScanlatorMatch::Match => 8,
        ScanlatorMatch::Unknown | ScanlatorMatch::MissingOnCandidate => 0,
        ScanlatorMatch::Mismatch => -15,
    };
    if ev.from_cover {
        total += 12;
    }
    if ev.from_cover && ev.from_title {
        total += 8;
    }
    total
}

fn classify_confidence(ev: &Evidence) -> MatchConfidence {
    let strong_title = matches!(ev.title, TitleMatch::Exact | TitleMatch::Strong);
    let corroborated = ev.creator == CreatorMatch::Match
        || matches!(ev.pages, PageMatch::Exact | PageMatch::Close)
        || ev.volume == VolumeMatch::Match
        || (ev.title == TitleMatch::Exact
            && (ev.from_cover || ev.language == LanguageMatch::Match));
    let clean = ev.creator != CreatorMatch::Mismatch
        && matches!(ev.volume, VolumeMatch::Match | VolumeMatch::Neutral)
        && !matches!(ev.pages, PageMatch::Conflict | PageMatch::Far)
        && ev.language != LanguageMatch::Mismatch
        && ev.scanlator != ScanlatorMatch::Mismatch
        && !ev.extra_conflict;
    if strong_title && corroborated && clean {
        MatchConfidence::High
    } else {
        MatchConfidence::NeedsReview
    }
}

fn evaluate(
    local: &LocalClues,
    cand: &CandidateClues,
    from_cover: bool,
    from_title: bool,
) -> Evidence {
    let title = cand
        .core_titles
        .iter()
        .map(|c| compare_titles(&local.core_title, c))
        .max()
        .unwrap_or(TitleMatch::None);
    let creator = compare_creators(&local.creators, &cand.creators);
    let volume = compare_volumes(local.volume, &cand.volumes);
    let pages = compare_pages(local.page_count, cand.page_count);
    let language = compare_languages(local.language.as_ref(), cand.language.as_ref());
    let scanlator = compare_scanlators(&local.scanlators, &cand.scanlators);
    let extra_conflict = compare_extra_markers(&local.extra_markers, &cand.extra_markers);
    let plausibly_cross_language = is_plausibly_cross_language(local, cand, language);
    Evidence {
        title,
        creator,
        volume,
        pages,
        language,
        scanlator,
        extra_conflict,
        plausibly_cross_language,
        from_cover,
        from_title,
    }
}

fn is_plausibly_cross_language(
    local: &LocalClues,
    cand: &CandidateClues,
    language: LanguageMatch,
) -> bool {
    if language == LanguageMatch::Mismatch {
        return true;
    }
    let l_mask = ScriptMask::of(&local.core_title);
    let l_kana = has_kana(&local.raw_stripped);
    for (ct, raw) in cand.core_titles.iter().zip(cand.raw_stripped.iter()) {
        let c_mask = ScriptMask::of(ct);
        let same_script_family = if l_mask == ScriptMask::Cjk && c_mask == ScriptMask::Cjk {
            // Distinguish pure Han (likely Chinese) from Kana+Kanji (Japanese), even on
            // `language:chinese` galleries whose E-Hentai `title_jpn` remains Japanese.
            l_kana == has_kana(raw)
        } else {
            l_mask.shares_script(c_mask)
        };
        if same_script_family {
            return false;
        }
    }
    true
}

fn has_kana(text: &str) -> bool {
    text.chars().any(|c| matches!(c as u32, 0x3040..=0x30FF))
}

impl LocalClues {
    fn build(title: &str, tags: &[Tag], page_count: Option<u32>) -> Self {
        let stripped = clean_spaces(&strip_brackets(title));
        let (without_vol, mut volume) = extract_volume(&stripped);
        if volume.is_none() {
            volume = extract_bracket_volume(title);
        }
        let extra_markers = extract_extra_markers(&without_vol);
        let core_title = normalize_compact(&without_vol);

        let mut creators = Vec::new();
        for tag in tags {
            if matches!(
                tag.namespace.to_ascii_lowercase().as_str(),
                "artist" | "group" | "艺术家" | "团队"
            ) {
                push_creator(&mut creators, &tag.value);
            }
        }
        for name in extract_bracket_creators(title) {
            push_creator(&mut creators, &name);
        }

        let scanlators = extract_scanlators(title);

        // Only trust explicit language tags or language brackets on the archive itself; never
        // assume `options.language` describes an untagged Japanese raw archive.
        let language = tags
            .iter()
            .filter(|t| {
                matches!(
                    t.namespace.to_ascii_lowercase().as_str(),
                    "language" | "语言"
                )
            })
            .find_map(|t| parse_tag_language(&t.value))
            .or_else(|| extract_bracket_language(title));

        Self {
            core_title,
            raw_stripped: stripped,
            volume,
            extra_markers,
            creators,
            scanlators,
            language,
            page_count: page_count.filter(|&n| n > 0),
        }
    }
}

impl CandidateClues {
    fn build(cand: &CandidateInfo) -> Self {
        let mut core_titles = Vec::new();
        let mut raw_stripped = Vec::new();
        let mut volumes = Vec::new();
        let mut extra_markers = Vec::new();
        let mut creators = Vec::new();
        let mut scanlators = Vec::new();

        for tag in &cand.tags {
            if matches!(tag.namespace.as_str(), "artist" | "group") {
                push_creator(&mut creators, &tag.value);
            }
        }
        // Inspect both `title_jpn` and `title` so cross-script titles, original kanji circle/artist
        // names, bilingual volume markers (`Part 1` + `上巻`), and scanlators are all preserved.
        for raw in [cand.title_jpn.as_deref(), cand.title.as_deref()]
            .into_iter()
            .flatten()
        {
            let stripped = clean_spaces(&strip_brackets(raw));
            let (without_vol, mut vol) = extract_volume(&stripped);
            if vol.is_none() {
                vol = extract_bracket_volume(raw);
            }
            if let Some(v) = vol
                && !volumes.contains(&v)
            {
                volumes.push(v);
            }
            for m in extract_extra_markers(&without_vol) {
                if !extra_markers.contains(&m) {
                    extra_markers.push(m);
                }
            }
            let compact = normalize_compact(&without_vol);
            if !compact.is_empty() && !core_titles.contains(&compact) {
                core_titles.push(compact);
                raw_stripped.push(stripped);
            }
            for name in extract_bracket_creators(raw) {
                push_creator(&mut creators, &name);
            }
            for group in extract_scanlators(raw) {
                if !scanlators.contains(&group) {
                    scanlators.push(group);
                }
            }
        }

        let tag_lang = cand
            .tags
            .iter()
            .filter(|t| t.namespace == "language")
            .find_map(|t| parse_tag_language(&t.value));
        let has_translated_tag = cand
            .tags
            .iter()
            .any(|t| t.namespace == "language" && t.value.eq_ignore_ascii_case("translated"));
        let bracket_lang = cand
            .title_jpn
            .as_deref()
            .and_then(extract_bracket_language)
            .or_else(|| cand.title.as_deref().and_then(extract_bracket_language));
        // On E-Hentai, Japanese originals carry no `language:*` tag (unless explicitly tagged).
        let language = tag_lang
            .or(bracket_lang)
            .or_else(|| (!has_translated_tag).then_some(Lang::Japanese));

        Self {
            core_titles,
            raw_stripped,
            volumes,
            extra_markers,
            creators,
            scanlators,
            language,
            page_count: cand.filecount.filter(|&n| n > 0),
        }
    }
}

fn compare_titles(local: &str, cand: &str) -> TitleMatch {
    if local.is_empty() || cand.is_empty() {
        return TitleMatch::None;
    }
    let l_len = local.chars().count();
    let c_len = cand.chars().count();
    if local == cand {
        return if l_len >= 2 {
            TitleMatch::Exact
        } else {
            TitleMatch::Partial
        };
    }
    let min_len = l_len.min(c_len);
    let max_len = l_len.max(c_len);
    if min_len >= 4 && (local.contains(cand) || cand.contains(local)) {
        if min_len * 100 >= max_len * 80 {
            return TitleMatch::Strong;
        }
        if min_len * 100 >= max_len * 45 {
            return TitleMatch::Partial;
        }
    }
    if min_len < 2 {
        return TitleMatch::None;
    }
    let dice = bigram_dice(local, cand);
    if dice >= 0.78 {
        TitleMatch::Strong
    } else if dice >= 0.42 {
        TitleMatch::Partial
    } else {
        TitleMatch::None
    }
}

fn bigram_dice(a: &str, b: &str) -> f64 {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    if a_chars.len() < 2 || b_chars.len() < 2 {
        return 0.0;
    }
    let mut counts: HashMap<(char, char), usize> = HashMap::with_capacity(a_chars.len());
    for pair in a_chars.windows(2) {
        *counts.entry((pair[0], pair[1])).or_insert(0) += 1;
    }
    let mut shared = 0usize;
    for pair in b_chars.windows(2) {
        if let Some(n) = counts.get_mut(&(pair[0], pair[1]))
            && *n > 0
        {
            *n -= 1;
            shared += 1;
        }
    }
    let total = (a_chars.len() - 1) + (b_chars.len() - 1);
    (2 * shared) as f64 / total as f64
}

fn compare_creators(local: &[String], cand: &[String]) -> CreatorMatch {
    if local.is_empty() || cand.is_empty() {
        return CreatorMatch::Unknown;
    }
    let mut shared_script = false;
    for l in local {
        let l_mask = ScriptMask::of(l);
        let l_len = l.chars().count();
        for c in cand {
            if l == c && l_len >= 1 {
                return CreatorMatch::Match;
            }
            let c_len = c.chars().count();
            let min_len = l_len.min(c_len);
            let max_len = l_len.max(c_len);
            if min_len >= 3 && min_len * 2 >= max_len && (l.contains(c) || c.contains(l)) {
                return CreatorMatch::Match;
            }
            if l_mask.shares_script(ScriptMask::of(c)) {
                shared_script = true;
            }
        }
    }
    if shared_script {
        CreatorMatch::Mismatch
    } else {
        // Different scripts (e.g., kanji local creator vs romaji-only gallery with missing
        // `title_jpn`) cannot be proven to be different authors.
        CreatorMatch::Unknown
    }
}

fn compare_volumes(local: Option<VolumeKey>, cand: &[VolumeKey]) -> VolumeMatch {
    match (local, cand.is_empty()) {
        (Some(lv), false) => {
            if cand.contains(&lv) {
                VolumeMatch::Match
            } else {
                VolumeMatch::Conflict
            }
        }
        (Some(VolumeKey::Number(1)), true) => VolumeMatch::Neutral,
        (Some(_), true) => VolumeMatch::MissingOnCandidate,
        (None, false) => {
            if cand.contains(&VolumeKey::Number(1)) {
                VolumeMatch::Neutral
            } else {
                VolumeMatch::ExtraOnCandidate
            }
        }
        (None, true) => VolumeMatch::Neutral,
    }
}

fn compare_pages(local: Option<u32>, cand: Option<u32>) -> PageMatch {
    let (Some(a), Some(b)) = (local, cand) else {
        return PageMatch::Unknown;
    };
    let diff = a.abs_diff(b);
    let max = a.max(b);
    if diff == 0 {
        PageMatch::Exact
    } else if diff <= 2 || (max >= 40 && diff * 20 <= max) {
        PageMatch::Close
    } else if diff <= 5 || diff * 5 <= max {
        PageMatch::Compatible
    } else if diff * 100 > max * 35 {
        PageMatch::Conflict
    } else {
        PageMatch::Far
    }
}

fn compare_languages(local: Option<&Lang>, cand: Option<&Lang>) -> LanguageMatch {
    match (local, cand) {
        (Some(a), Some(b)) if a == b => LanguageMatch::Match,
        (Some(_), Some(_)) => LanguageMatch::Mismatch,
        _ => LanguageMatch::Unknown,
    }
}

fn compare_scanlators(local: &[String], cand: &[String]) -> ScanlatorMatch {
    if local.is_empty() {
        return ScanlatorMatch::Unknown;
    }
    if cand.is_empty() {
        return ScanlatorMatch::MissingOnCandidate;
    }
    for l in local {
        for c in cand {
            if l == c {
                return ScanlatorMatch::Match;
            }
            let min_len = l.chars().count().min(c.chars().count());
            let max_len = l.chars().count().max(c.chars().count());
            if min_len >= 3 && min_len * 2 >= max_len && (l.contains(c) || c.contains(l)) {
                return ScanlatorMatch::Match;
            }
        }
    }
    ScanlatorMatch::Mismatch
}

fn compare_extra_markers(local: &[&'static str], cand: &[&'static str]) -> bool {
    if local.is_empty() && cand.is_empty() {
        return false;
    }
    if local.is_empty() || cand.is_empty() {
        return true;
    }
    !local.iter().any(|m| cand.contains(m))
}

fn extract_extra_markers(text: &str) -> Vec<&'static str> {
    let lower = fold_fullwidth_ascii(text).to_lowercase();
    let mut found = Vec::new();
    const CJK_MARKERS: &[(&str, &str)] = &[
        ("番外", "extra"),
        ("外伝", "gaiden"),
        ("外传", "gaiden"),
        ("特別編", "special"),
        ("特別篇", "special"),
        ("特别编", "special"),
        ("特别篇", "special"),
        ("総集編", "omnibus"),
        ("総集篇", "omnibus"),
        ("总集编", "omnibus"),
        ("总集篇", "omnibus"),
        ("総集", "omnibus"),
        ("总集", "omnibus"),
        ("後日談", "after"),
        ("后日谈", "after"),
        ("おまけ", "omake"),
        ("特典", "bonus"),
        ("小冊子", "booklet"),
        ("小册子", "booklet"),
    ];
    for &(kw, canon) in CJK_MARKERS {
        if lower.contains(kw) && !found.contains(&canon) {
            found.push(canon);
        }
    }
    static LATIN_EXTRA: OnceLock<Regex> = OnceLock::new();
    let re = LATIN_EXTRA.get_or_init(|| {
        Regex::new(
            r"(?i)(?:^|[^a-zA-Z0-9])(extra|omake|side\s+story|spin-?off|after\s+story|bonus|anthology|omnibus|fanbook|artbook|digest)(?:$|[^a-zA-Z0-9])",
        )
        .expect("valid regex")
    });
    for caps in re.captures_iter(&lower) {
        if let Some(m) = caps.get(1) {
            let canon = match m.as_str() {
                "extra" => "extra",
                "omake" => "omake",
                "bonus" => "bonus",
                "anthology" | "omnibus" | "digest" => "omnibus",
                "fanbook" | "artbook" => "booklet",
                s if s.starts_with("after") => "after",
                _ => "gaiden",
            };
            if !found.contains(&canon) {
                found.push(canon);
            }
        }
    }
    found
}

fn extract_bracket_volume(title: &str) -> Option<VolumeKey> {
    for seg in top_level_round_bracket_segments(title) {
        let norm = fold_fullwidth_ascii(seg);
        let t = norm.trim();
        if t.is_empty() {
            continue;
        }
        if t.bytes().all(|b| b.is_ascii_digit())
            && let Ok(n) = t.parse::<u32>()
            && (1..=99).contains(&n)
        {
            return Some(VolumeKey::Number(n));
        }
        match t {
            "上" => return Some(VolumeKey::Part(PartKind::First)),
            "中" => return Some(VolumeKey::Part(PartKind::Middle)),
            "下" => return Some(VolumeKey::Part(PartKind::Last)),
            _ => {}
        }
        if let (_, Some(vol)) = extract_explicit_volume(t) {
            return Some(vol);
        }
    }
    None
}

fn extract_explicit_volume(norm: &str) -> (String, Option<VolumeKey>) {
    static EXPLICIT_LATIN: OnceLock<Regex> = OnceLock::new();
    static EXPLICIT_HASH_CJK: OnceLock<Regex> = OnceLock::new();
    static EXPLICIT_CJK: OnceLock<Regex> = OnceLock::new();
    static EXPLICIT_PART: OnceLock<Regex> = OnceLock::new();

    // 1a. Explicit Latin markers work even immediately after CJK text (`物語Vol.2`, `作品v02`).
    let explicit_latin = EXPLICIT_LATIN.get_or_init(|| {
        Regex::new(
            r"(?i)(?:^|[^a-zA-Z0-9])((?:vol(?:ume)?|part|pt|ch(?:apter)?|ep(?:isode)?)\.?\s*0*(\d{1,3})|v0*(\d{1,3}))(?:$|[^a-zA-Z0-9])",
        )
        .expect("valid regex")
    });
    if let Some(caps) = explicit_latin.captures(norm)
        && let Some(span) = caps.get(1)
        && let Some(n) = caps
            .get(2)
            .or_else(|| caps.get(3))
            .and_then(|m| m.as_str().parse::<u32>().ok())
            .filter(|&n| n > 0)
    {
        let mut cleaned = String::with_capacity(norm.len());
        cleaned.push_str(&norm[..span.start()]);
        cleaned.push(' ');
        cleaned.push_str(&norm[span.end()..]);
        return (clean_spaces(&cleaned), Some(VolumeKey::Number(n)));
    }

    // 1b. Hash & CJK digit volume markers: `#2`, `第2巻`, `其の2`
    let explicit_hash_cjk = EXPLICIT_HASH_CJK.get_or_init(|| {
        Regex::new(
            r"(?:#\s*0*(\d{1,3})\b|第\s*0*(\d{1,3})\s*[卷巻册冊集话話部章回編编篇]|(?:其の|その)\s*0*(\d{1,3})\s*[卷巻册冊集话話部章回編编篇]?)",
        )
        .expect("valid regex")
    });
    if let Some(caps) = explicit_hash_cjk.captures(norm)
        && let Some(n) = (1..=3)
            .find_map(|i| caps.get(i))
            .and_then(|m| m.as_str().parse::<u32>().ok())
            .filter(|&n| n > 0)
    {
        let cleaned = clean_spaces(&explicit_hash_cjk.replace_all(norm, " "));
        return (cleaned, Some(VolumeKey::Number(n)));
    }

    // 2. Explicit CJK numeral markers: 第三巻, 第二話, 其の二
    let explicit_cjk = EXPLICIT_CJK.get_or_init(|| {
        Regex::new(r"(?:第|其の|その)\s*([一二三四五六七八九十]+)\s*[卷巻册冊集话話部章回編编篇]")
            .expect("valid regex")
    });
    if let Some(caps) = explicit_cjk.captures(norm)
        && let Some(n) = caps.get(1).and_then(|m| parse_cjk_number(m.as_str()))
    {
        let cleaned = clean_spaces(&explicit_cjk.replace_all(norm, " "));
        return (cleaned, Some(VolumeKey::Number(n)));
    }

    // 3. Explicit multi-part words (traditional & simplified): 上巻/上册/上篇/前编/中巻/下巻/后编/完结编
    let explicit_part = EXPLICIT_PART.get_or_init(|| {
        Regex::new(
            r"(上[卷巻册冊部篇編编]|前[編编篇]|中[卷巻册冊部篇編编]|下[卷巻册冊部篇編编]|後[編编篇]|后[編编篇]|完結[編编篇]|完结[編编篇])",
        )
        .expect("valid regex")
    });
    if let Some(caps) = explicit_part.captures(norm) {
        let matched = caps.get(1).map_or("", |m| m.as_str());
        let part = if matched.starts_with(['上', '前']) {
            PartKind::First
        } else if matched.starts_with('中') {
            PartKind::Middle
        } else {
            PartKind::Last
        };
        let cleaned = clean_spaces(&explicit_part.replace_all(norm, " "));
        return (cleaned, Some(VolumeKey::Part(part)));
    }

    (norm.to_owned(), None)
}

fn extract_volume(stripped: &str) -> (String, Option<VolumeKey>) {
    static TRAILING_PART: OnceLock<Regex> = OnceLock::new();
    static TRAILING_ROMAN: OnceLock<Regex> = OnceLock::new();
    static TRAILING_NUM: OnceLock<Regex> = OnceLock::new();
    static TRAILING_CJK_NUM: OnceLock<Regex> = OnceLock::new();

    let norm = fold_fullwidth_ascii(stripped);

    let (cleaned, explicit) = extract_explicit_volume(&norm);
    if explicit.is_some() {
        return (cleaned, explicit);
    }

    // 4. Trailing standalone 上/中/下
    let trailing_part = TRAILING_PART
        .get_or_init(|| Regex::new(r"[\s\-_~～・·]+([上中下])$").expect("valid regex"));
    if let Some(caps) = trailing_part.captures(&norm) {
        let part = match caps.get(1).map(|m| m.as_str()) {
            Some("上") => Some(PartKind::First),
            Some("中") => Some(PartKind::Middle),
            Some("下") => Some(PartKind::Last),
            _ => None,
        };
        if let Some(part) = part {
            let cleaned = clean_spaces(&trailing_part.replace(&norm, ""));
            return (cleaned, Some(VolumeKey::Part(part)));
        }
    }

    // 5. Trailing Roman numerals: II, III, IV, V, Ⅱ, Ⅲ, Ⅳ, Ⅴ
    let trailing_roman = TRAILING_ROMAN.get_or_init(|| {
        Regex::new(r"(?i)(?:[\s\-_~～・·]+(ii|iii|iv|v|vi)|\s*([ⅠⅡⅢⅣⅤⅥ]))$").expect("valid regex")
    });
    if let Some(caps) = trailing_roman.captures(&norm) {
        let token = caps
            .get(1)
            .or_else(|| caps.get(2))
            .map(|m| m.as_str().to_ascii_lowercase());
        let num = match token.as_deref() {
            Some("ⅰ") => Some(1),
            Some("ii" | "ⅱ") => Some(2),
            Some("iii" | "ⅲ") => Some(3),
            Some("iv" | "ⅳ") => Some(4),
            Some("v" | "ⅴ") => Some(5),
            Some("vi" | "ⅵ") => Some(6),
            _ => None,
        };
        if let Some(n) = num {
            let cleaned = clean_spaces(&trailing_roman.replace(&norm, ""));
            return (cleaned, Some(VolumeKey::Number(n)));
        }
    }

    // 6. Trailing standalone number: "Work Title 2", "Work Title - 03", "作品名 2"
    // Avoid misparsing multi-volume ranges like "Work 1-2" or "Work 1~3" as volume 2/3.
    let trailing_num = TRAILING_NUM
        .get_or_init(|| Regex::new(r"([\s\-_~～・·]+)0*(\d{1,3})$").expect("valid regex"));
    if let Some(caps) = trailing_num.captures(&norm)
        && let Some(n) = caps
            .get(2)
            .and_then(|m| m.as_str().parse::<u32>().ok())
            .filter(|&n| (1..=500).contains(&n))
    {
        let sep = caps.get(1).map_or("", |m| m.as_str());
        let prefix_raw = &norm[..caps.get(0).map_or(0, |m| m.start())];
        let is_range = !sep.contains(char::is_whitespace)
            && sep.contains(['-', '~', '～'])
            && prefix_raw
                .chars()
                .last()
                .is_some_and(|c| c.is_ascii_digit());
        let cleaned = clean_spaces(prefix_raw);
        if !is_range && !cleaned.is_empty() {
            return (cleaned, Some(VolumeKey::Number(n)));
        }
    }

    // 7. Trailing 1-2 digit volume attached directly to CJK/Kana text: "作品名2", "魔法少女03"
    let trailing_cjk_num =
        TRAILING_CJK_NUM.get_or_init(|| Regex::new(r"^(.{2,}?)0*(\d{1,2})$").expect("valid regex"));
    if let Some(caps) = trailing_cjk_num.captures(&norm) {
        let prefix = caps.get(1).map_or("", |m| m.as_str());
        if prefix.chars().last().is_some_and(is_cjk_or_kana_or_hangul)
            && let Some(n) = caps
                .get(2)
                .and_then(|m| m.as_str().parse::<u32>().ok())
                .filter(|&n| (1..=99).contains(&n))
        {
            return (clean_spaces(prefix), Some(VolumeKey::Number(n)));
        }
    }

    (norm, None)
}

fn parse_cjk_number(text: &str) -> Option<u32> {
    let digit = |c: char| match c {
        '一' => Some(1),
        '二' => Some(2),
        '三' => Some(3),
        '四' => Some(4),
        '五' => Some(5),
        '六' => Some(6),
        '七' => Some(7),
        '八' => Some(8),
        '九' => Some(9),
        _ => None,
    };
    let chars: Vec<char> = text.chars().collect();
    match chars.as_slice() {
        [c] if *c == '十' => Some(10),
        [c] => digit(*c),
        ['十', u] => Some(10 + digit(*u)?),
        [t, '十'] => Some(digit(*t)? * 10),
        [t, '十', u] => Some(digit(*t)? * 10 + digit(*u)?),
        _ => None,
    }
}

/// Extract potential circle/artist names from `[...]` and `【...】` segments, splitting
/// `[Circle (Artist)]` into both parts and skipping language, scanlator, edition, or numeric tags.
fn extract_bracket_creators(title: &str) -> Vec<String> {
    let mut out = Vec::new();
    for segment in square_bracket_segments(title) {
        let seg = segment.trim();
        if seg.is_empty() || is_noise_bracket(seg) {
            continue;
        }
        if let Some((outer, inner)) = split_circle_artist(seg) {
            if !is_noise_bracket(outer) {
                out.push(outer.to_owned());
            }
            for part in split_multi_creators(inner) {
                if !is_noise_bracket(part) {
                    out.push(part.to_owned());
                }
            }
        } else {
            for part in split_multi_creators(seg) {
                if !is_noise_bracket(part) {
                    out.push(part.to_owned());
                }
            }
        }
    }
    out
}

/// Extract named scanlator / translation group identifiers from `[...]` / `【...】` brackets while
/// ignoring generic language/edition markers like `[中国翻訳]`, `[Chinese]`, `[机翻]`, `[个人汉化]`.
fn extract_scanlators(title: &str) -> Vec<String> {
    const SCANLATOR_HINTS: &[&str] = &[
        "汉化组",
        "漢化組",
        "翻译组",
        "翻譯組",
        "汉化",
        "漢化",
        "翻译",
        "翻譯",
        "翻訳",
        "扫图",
        "掃圖",
        "嵌字",
        "修图",
        "修圖",
        "translation",
        "scans",
    ];
    const GENERIC_STRIP: &[&str] = &[
        "中国翻訳",
        "中国翻译",
        "中國翻譯",
        "中文翻译",
        "中文翻訳",
        "简体中文",
        "繁体中文",
        "繁體中文",
        "个人汉化",
        "個人漢化",
        "个人翻译",
        "個人翻譯",
        "ai翻译",
        "ai翻訳",
        "ai翻譯",
        "机翻",
        "機翻",
        "中文",
        "中国",
        "中國",
        "简体",
        "簡體",
        "简中",
        "繁体",
        "繁體",
        "繁中",
        "无修正",
        "無修正",
        "无码",
        "無碼",
        "去码",
        "去碼",
        "dl版",
        "电子版",
        "電子版",
        "自扫",
        "自掃",
        "自购",
        "自購",
        "重嵌",
        "润色",
        "校对",
        "校對",
        "精修",
        "chinese",
        "english",
        "japanese",
        "korean",
        "translated",
        "decensored",
        "uncensored",
        "digital",
    ];
    const GENERIC_EXACT: &[&str] = &[
        "",
        "汉化",
        "漢化",
        "翻译",
        "翻譯",
        "翻訳",
        "汉化组",
        "漢化組",
        "翻译组",
        "翻譯組",
        "扫图",
        "掃圖",
        "嵌字",
        "修图",
        "修圖",
        "translation",
        "scans",
    ];

    let mut out = Vec::new();
    for segment in square_bracket_segments(title) {
        let seg = segment.trim();
        if seg.is_empty() || split_circle_artist(seg).is_some() {
            continue;
        }
        let lower = fold_fullwidth_ascii(seg).to_lowercase();
        if !SCANLATOR_HINTS.iter().any(|kw| lower.contains(kw)) {
            continue;
        }
        let mut rest = lower.clone();
        for generic in GENERIC_STRIP {
            rest = rest.replace(generic, " ");
        }
        let compact = normalize_compact(&rest);
        if compact.chars().count() < 2 || GENERIC_EXACT.contains(&compact.as_str()) {
            continue;
        }
        if !out.contains(&compact) {
            out.push(compact);
        }
    }
    out
}

fn square_bracket_segments(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = None;
    let mut close_ch = ']';
    for (idx, ch) in text.char_indices() {
        if depth == 0 {
            if ch == '[' {
                depth = 1;
                start = Some(idx + ch.len_utf8());
                close_ch = ']';
            } else if ch == '【' {
                depth = 1;
                start = Some(idx + ch.len_utf8());
                close_ch = '】';
            }
        } else if (close_ch == ']' && ch == '[') || (close_ch == '】' && ch == '【') {
            depth += 1;
        } else if ch == close_ch {
            depth -= 1;
            if depth == 0
                && let Some(s) = start.take()
            {
                out.push(&text[s..idx]);
            }
        }
    }
    out
}

/// Extract top-level `(...)` and `（...）` segments, ignoring parentheses nested inside `[...]` or
/// `【...】` (such as `(Artist)` in `[Circle (Artist)]`).
fn top_level_round_bracket_segments(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut sq_depth = 0usize;
    let mut rd_depth = 0usize;
    let mut start = None;
    let mut close_ch = ')';
    for (idx, ch) in text.char_indices() {
        if rd_depth == 0 {
            match ch {
                '[' | '【' => {
                    sq_depth += 1;
                    continue;
                }
                ']' | '】' => {
                    sq_depth = sq_depth.saturating_sub(1);
                    continue;
                }
                _ => {}
            }
            if sq_depth > 0 {
                continue;
            }
            if ch == '(' {
                rd_depth = 1;
                start = Some(idx + ch.len_utf8());
                close_ch = ')';
            } else if ch == '（' {
                rd_depth = 1;
                start = Some(idx + ch.len_utf8());
                close_ch = '）';
            }
        } else if (close_ch == ')' && ch == '(') || (close_ch == '）' && ch == '（') {
            rd_depth += 1;
        } else if ch == close_ch {
            rd_depth -= 1;
            if rd_depth == 0
                && let Some(s) = start.take()
            {
                out.push(&text[s..idx]);
            }
        }
    }
    out
}

fn split_circle_artist(seg: &str) -> Option<(&str, &str)> {
    let (open, close) = if seg.ends_with(')') {
        ('(', ')')
    } else if seg.ends_with('）') {
        ('（', '）')
    } else {
        return None;
    };
    let pos = seg.rfind(open)?;
    let outer = seg[..pos].trim();
    let inner = seg[pos + open.len_utf8()..seg.len() - close.len_utf8()].trim();
    (!outer.is_empty() && !inner.is_empty()).then_some((outer, inner))
}

fn split_multi_creators(text: &str) -> impl Iterator<Item = &str> {
    text.split([',', '、', '/', '／', '&'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn is_noise_bracket(raw: &str) -> bool {
    let folded = fold_fullwidth_ascii(raw).to_lowercase();
    let trimmed = folded.trim();
    if trimmed.is_empty() || trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    if let Some(prefix) = trimmed.strip_suffix('p')
        && !prefix.is_empty()
        && prefix.bytes().all(|b| b.is_ascii_digit())
    {
        return true;
    }
    const EXACT: &[&str] = &[
        "chinese",
        "english",
        "japanese",
        "korean",
        "raw",
        "eng",
        "chn",
        "jpn",
        "kor",
        "digital",
        "dl",
        "web",
        "uncensored",
        "decensored",
        "censored",
        "ongoing",
        "complete",
        "pixiv",
        "fanbox",
        "fantia",
        "twitter",
        "patreon",
        "cosplay",
        "colorized",
        "full color",
        "translated",
        "rewrite",
    ];
    if EXACT.contains(&trimmed) {
        return true;
    }
    const CONTAINS: &[&str] = &[
        "汉化",
        "漢化",
        "翻訳",
        "翻译",
        "翻譯",
        "扫图",
        "掃圖",
        "嵌字",
        "修图",
        "修圖",
        "机翻",
        "機翻",
        "無修正",
        "无修正",
        "無碼",
        "无码",
        "dl版",
        "电子版",
        "電子版",
        "中文",
        "中国翻訳",
        "中国翻译",
        "中國翻譯",
        "简体",
        "簡體",
        "繁体",
        "繁體",
        "日本語",
        "translated",
        "decensored",
        "uncensored",
        "digital",
        "scan",
        "ai翻译",
        "ai翻訳",
        "ai翻譯",
        "ai generated",
    ];
    CONTAINS.iter().any(|kw| trimmed.contains(kw))
}

fn extract_bracket_language(title: &str) -> Option<Lang> {
    for seg in square_bracket_segments(title) {
        if split_circle_artist(seg.trim()).is_some() {
            continue;
        }
        if let Some(lang) = parse_bracket_language(seg) {
            return Some(lang);
        }
    }
    for seg in top_level_round_bracket_segments(title) {
        if let Some(lang) = parse_bracket_language(seg) {
            return Some(lang);
        }
    }
    None
}

/// Parse an explicit `language:` / `语言:` tag value.
fn parse_tag_language(raw: &str) -> Option<Lang> {
    let lower = fold_fullwidth_ascii(raw).to_lowercase();
    let t = lower.trim();
    if t.is_empty() || matches!(t, "translated" | "rewrite" | "speechless" | "text cleaned") {
        return None;
    }
    if matches!(
        t,
        "chinese" | "chn" | "zh" | "中文" | "汉语" | "漢語" | "简体中文" | "繁体中文" | "繁體中文"
    ) {
        return Some(Lang::Chinese);
    }
    if matches!(t, "english" | "eng" | "en" | "英文" | "英语" | "英語") {
        return Some(Lang::English);
    }
    if matches!(
        t,
        "korean" | "kor" | "ko" | "韩语" | "韓語" | "韩文" | "韓文" | "한국어"
    ) {
        return Some(Lang::Korean);
    }
    if matches!(
        t,
        "japanese" | "jpn" | "ja" | "raw" | "日语" | "日語" | "日文" | "日本語"
    ) {
        return Some(Lang::Japanese);
    }
    parse_other_ascii_language(t)
}

/// Parse language clues from title brackets strictly enough to avoid matching substrings inside
/// circle/artist names (for example `[大日本帝国 (AuthorZ)]` or `[中国料理部]`).
fn parse_bracket_language(raw: &str) -> Option<Lang> {
    let lower = fold_fullwidth_ascii(raw).to_lowercase();
    let t = lower.trim();
    if t.is_empty() || matches!(t, "translated" | "rewrite" | "speechless" | "text cleaned") {
        return None;
    }
    if t == "chn"
        || t == "zh"
        || t == "chinese"
        || t.contains("chinese")
        || t.contains("中文")
        || t.contains("中国翻訳")
        || t.contains("中国翻译")
        || t.contains("中國翻譯")
        || t.contains("中国語")
        || t.contains("中国语")
        || t.contains("汉化")
        || t.contains("漢化")
        || t.contains("简体")
        || t.contains("簡體")
        || t.contains("简中")
        || t.contains("繁体")
        || t.contains("繁體")
        || t.contains("繁中")
        || t.contains("机翻")
        || t.contains("機翻")
    {
        return Some(Lang::Chinese);
    }
    if t == "eng"
        || t == "en"
        || t == "english"
        || t.contains("english")
        || t.contains("英文")
        || t.contains("英语")
        || t.contains("英語")
    {
        return Some(Lang::English);
    }
    if t == "kor"
        || t == "ko"
        || t == "korean"
        || t.contains("korean")
        || t.contains("韩文")
        || t.contains("韓文")
        || t.contains("韩语")
        || t.contains("韓語")
        || t.contains("한국")
    {
        return Some(Lang::Korean);
    }
    if t == "jpn"
        || t == "ja"
        || t == "raw"
        || t == "japanese"
        || t.contains("japanese")
        || t.contains("日本語")
        || t.contains("日语")
        || t.contains("日語")
        || t.contains("日文")
    {
        return Some(Lang::Japanese);
    }
    parse_other_ascii_language(t)
}

fn parse_other_ascii_language(t: &str) -> Option<Lang> {
    if t.bytes().all(|b| b.is_ascii_alphabetic())
        && matches!(
            t,
            "spanish"
                | "french"
                | "german"
                | "russian"
                | "italian"
                | "portuguese"
                | "vietnamese"
                | "thai"
                | "indonesian"
        )
    {
        Some(Lang::Other(t.to_owned()))
    } else {
        None
    }
}

fn push_creator(list: &mut Vec<String>, raw: &str) {
    let norm = normalize_compact(raw);
    if !norm.is_empty() && !list.contains(&norm) {
        list.push(norm);
    }
}

fn fold_fullwidth_ascii(text: &str) -> String {
    text.chars()
        .map(|ch| match ch {
            '\u{3000}' => ' ',
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(ch as u32 - 0xFEE0).unwrap_or(ch),
            _ => ch,
        })
        .collect()
}

fn normalize_compact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in fold_fullwidth_ascii(text).chars() {
        let folded = match ch {
            // Fold Katakana to Hiragana so Japanese script variants match.
            '\u{30A1}'..='\u{30F6}' => char::from_u32(ch as u32 - 0x60).unwrap_or(ch),
            _ => ch,
        };
        if folded.is_alphanumeric() || is_cjk_or_kana_or_hangul(folded) {
            for lower in folded.to_lowercase() {
                out.push(lower);
            }
        }
    }
    out
}

fn is_cjk_or_kana_or_hangul(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3040..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
    )
}

fn clean_spaces(text: &str) -> String {
    let sep = |c: char| {
        c.is_whitespace() || matches!(c, '-' | '_' | '~' | '～' | '・' | '·' | ':' | '：')
    };
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_matches(sep)
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_extraction_handles_markers_parts_brackets_cjk_adjacent_and_ranges() {
        assert_eq!(
            extract_volume("Starlight Vol. 2"),
            ("Starlight".into(), Some(VolumeKey::Number(2)))
        );
        assert_eq!(
            extract_volume("星空的约定真夜物語Vol.2"),
            ("星空的约定真夜物語".into(), Some(VolumeKey::Number(2)))
        );
        assert_eq!(
            extract_volume("魔法少女 第三巻"),
            ("魔法少女".into(), Some(VolumeKey::Number(3)))
        );
        assert_eq!(
            extract_volume("作品名2"),
            ("作品名".into(), Some(VolumeKey::Number(2)))
        );
        assert_eq!(
            extract_volume("物語 前編"),
            ("物語".into(), Some(VolumeKey::Part(PartKind::First)))
        );
        assert_eq!(
            extract_volume("星空的约定物语 前编"),
            (
                "星空的约定物语".into(),
                Some(VolumeKey::Part(PartKind::First))
            )
        );
        assert_eq!(
            extract_volume("星空的约定物语 后编"),
            (
                "星空的约定物语".into(),
                Some(VolumeKey::Part(PartKind::Last))
            )
        );
        assert_eq!(
            extract_volume("物語 完結編"),
            ("物語".into(), Some(VolumeKey::Part(PartKind::Last)))
        );
        assert_eq!(
            extract_bracket_volume("[AuthorX] 夜物語 (2) [中国翻訳]"),
            Some(VolumeKey::Number(2))
        );
        assert_eq!(
            extract_bracket_volume("[AuthorX] 蒼穹物語 (下)"),
            Some(VolumeKey::Part(PartKind::Last))
        );
        // Years and event codes in parentheses are not volumes.
        assert_eq!(extract_bracket_volume("(C103) [Circle] Title (2024)"), None);
        // Proper nouns like "第3新東京市" without a volume unit must not trigger volume extraction.
        assert_eq!(extract_volume("第3新東京市"), ("第3新東京市".into(), None));
        // Multi-volume ranges like "1-2" or "1~3" must not be misparsed as single volume 2/3.
        assert_eq!(extract_volume("Series 1-2"), ("Series 1-2".into(), None));
        assert_eq!(extract_volume("作品名 1~3"), ("作品名 1~3".into(), None));
    }

    #[test]
    fn bracket_extraction_keeps_creators_scanlators_and_precise_language() {
        let creators = extract_bracket_creators(
            "(C103) [Ai Studio (Hana)] Book Title [AI翻译] [中国翻訳] [DL版] [32p]",
        );
        assert_eq!(creators, vec!["Ai Studio", "Hana"]);
        assert_eq!(
            extract_bracket_language("[Circle] Title (中文)"),
            Some(Lang::Chinese)
        );
        assert_eq!(
            extract_bracket_language("[大日本帝国 (AuthorZ)] 星空の約束 [中国翻訳]"),
            Some(Lang::Chinese)
        );
        assert_eq!(
            extract_bracket_language("[大日本帝国 (AuthorZ)] 星空の約束"),
            None
        );
        assert_eq!(
            extract_scanlators("[CircleA (ArtistA)] 星空の約束 [汉化组B] [中国翻訳]"),
            vec!["汉化组b"]
        );
        assert_eq!(
            extract_scanlators("[CircleA (ArtistA)] 星空の約束 [中国翻訳] [个人汉化]"),
            Vec::<String>::new()
        );
        assert_eq!(
            search_title_query(r#"(C103) [Circle] "Starlight" Promise [中国翻訳]"#),
            "Starlight Promise"
        );
    }
}
