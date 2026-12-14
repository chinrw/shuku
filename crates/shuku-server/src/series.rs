//! 从路径和 ComicInfo 认出按卷出版的作品并归组排序。

use crate::{App, Result};
use regex::Regex;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::LazyLock,
};

const ASSIGN_BATCH: usize = 512;
const EXTRA_OFFSET: f64 = 10_000.0;
const UNNUMBERED: f64 = 2.0 * EXTRA_OFFSET;

static BARE_VOLUME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:(?:vol(?:ume)?[\s._-]*|v)0*(\d{1,4})\s*[卷巻册冊]?|(?:第\s*)?0*(\d{1,4})\s*[卷巻册冊])$").unwrap()
});
static BARE_NUMBER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:第\s*)?0*(\d{1,4})(?:\s*[-~～]\s*\d{1,4})?$").unwrap());
static CHAPTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:第\s*0*(\d{1,4}(?:\.\d{1,3})?)\s*[话話回].*|(?:0*(\d{1,4}(?:\.\d{1,3})?)\s*[话話]|ch(?:apter)?[\s._-]*0*(\d{1,4}(?:\.\d{1,3})?))(?:[\s._\-(（\[【].*)?)$").unwrap()
});
static EXTRA: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:番外[篇编編]?|特典|附[录錄]|外[传傳]|特[别別][篇编編]|extra|omake)[\s._-]*(?:0*(\d{1,4}(?:\.\d{1,3})?))?(?:[\s._\-(（\[【].*)?$").unwrap()
});
static NAMED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(.*?\S)[\s._-]*(?:vol(?:ume)?[\s._-]*0*(\d{1,4})|[\s._-]v0*(\d{2,4})|第\s*0*(\d{1,4})\s*[卷巻册冊])$").unwrap()
});

/// 系列在界面和 API 上展示的计量单位；无明确依据或卷话混杂时为 `None`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SeriesUnit {
    Volume,
    Chapter,
}

/// 折叠系列各可见成员的单位信号：番外不抢占主单位；任一成员无依据或卷话混杂则退回未知。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SeriesUnitFold {
    #[default]
    Empty,
    Volume,
    Chapter,
    Mixed,
}

impl SeriesUnitFold {
    pub(crate) fn push(&mut self, series_name: &str, path: &str, title: &str) {
        if *self == Self::Mixed {
            return;
        }
        let next = match classify_member(path, title, series_name) {
            Some(Some(SeriesUnit::Volume)) => Self::Volume,
            Some(Some(SeriesUnit::Chapter)) => Self::Chapter,
            Some(None) => return,
            None => Self::Mixed,
        };
        *self = match (*self, next) {
            (Self::Empty, u) => u,
            (a, b) if a == b => a,
            _ => Self::Mixed,
        };
    }

    pub(crate) fn finish(self) -> Option<SeriesUnit> {
        match self {
            Self::Volume => Some(SeriesUnit::Volume),
            Self::Chapter => Some(SeriesUnit::Chapter),
            Self::Empty | Self::Mixed => None,
        }
    }
}

fn path_leaf(path: &str) -> &str {
    let name = Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(path);
    // 只剥归档或图片扩展名，不把散图文件夹名里的 `.01`、`.2話`、`.姐姐1` 当扩展名裁掉。
    if let Some((stem, ext)) = name.rsplit_once('.')
        && !stem.is_empty()
        && (ext.eq_ignore_ascii_case("zip")
            || ext.eq_ignore_ascii_case("cbz")
            || shuku_archive::is_image(name))
    {
        return stem.trim();
    }
    name.trim()
}

fn strip_series_prefix<'a>(text: &'a str, series_name: &str) -> &'a str {
    let text = text.trim();
    let series = series_name.trim();
    if series.is_empty() {
        return text;
    }
    if let Some(rest) = text.strip_prefix(series) {
        let trimmed = rest.trim_start_matches([' ', '\t', '.', '_', '-', '·', '・', ':', '：']);
        if rest.is_empty() || rest.len() != trimmed.len() {
            return trimmed;
        }
    }
    text
}

fn classify_label(raw: &str, series_name: &str) -> Option<Option<SeriesUnit>> {
    let label = strip_series_prefix(raw, series_name);
    if label.is_empty() {
        return None;
    }
    match number(label) {
        Some(Number::Volume(_) | Number::Named(_, _)) => Some(Some(SeriesUnit::Volume)),
        Some(Number::Chapter(_)) => Some(Some(SeriesUnit::Chapter)),
        Some(Number::Extra(_)) => Some(None),
        Some(Number::Bare(_)) | None => None,
    }
}

/// 复用系列编号解析器，优先按路径末段判断归档是卷、话还是番外，无依据时回看剥去系列名后的标题。
fn classify_member(path: &str, title: &str, series_name: &str) -> Option<Option<SeriesUnit>> {
    classify_label(path_leaf(path), series_name).or_else(|| classify_label(title, series_name))
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Volume {
    pub(crate) key: String,
    pub(crate) series: String,
    pub(crate) volume: f64,
    pub(crate) title: Option<String>,
    pub(crate) needs_main: bool,
}

impl Volume {
    pub(crate) fn joinable(&self, writer: &shuku_store::Writer) -> Result<bool> {
        Ok(!self.needs_main || writer.series_has_volume_below(&self.key, EXTRA_OFFSET)?)
    }
}

#[derive(Default)]
pub(crate) struct SeriesMove {
    unresolved: HashSet<i64>,
    destinations: HashSet<String>,
}

impl SeriesMove {
    pub(crate) fn track(
        missing: impl Iterator<Item = (i64, i64)>,
        entries: &[shuku_store::ScanEntry],
        walked: &HashMap<String, bool>,
        by_top_dir: bool,
    ) -> HashMap<i64, Self> {
        let mut moves: HashMap<_, Self> = HashMap::new();
        for (series, id) in missing {
            moves.entry(series).or_default().unresolved.insert(id);
        }
        if moves.is_empty() {
            return moves;
        }
        for entry in entries {
            let Some(m) = entry.series_id.and_then(|id| moves.get_mut(&id)) else {
                continue;
            };
            if m.unresolved.contains(&entry.id) {
                continue;
            }
            if let Some(&folder) = walked.get(&entry.path)
                && let Some((vol, _)) = detect_path(&entry.path, folder, by_top_dir)
            {
                m.destinations.insert(vol.key);
            } else {
                m.unresolved.insert(entry.id);
            }
        }
        moves
    }

    pub(crate) fn locate(&mut self, id: i64, key: String) -> bool {
        self.unresolved.remove(&id);
        self.destinations.insert(key);
        self.unresolved.is_empty() && self.destinations.len() == 1
    }
}

enum Number<'a> {
    Volume(u32),
    Chapter(f64),
    Extra(f64),
    Bare(f64),
    Named(&'a str, u32),
}

fn first_number<T: std::str::FromStr>(captures: &regex::Captures, skip: usize) -> Option<T> {
    captures
        .iter()
        .skip(skip)
        .flatten()
        .next()?
        .as_str()
        .parse()
        .ok()
}

fn number(name: &str) -> Option<Number<'_>> {
    if let Some(c) = BARE_VOLUME.captures(name) {
        return Some(Number::Volume(first_number(&c, 1)?));
    }
    if let Some(c) = BARE_NUMBER.captures(name) {
        return Some(Number::Bare(c[1].parse().ok()?));
    }
    if let Some(c) = CHAPTER.captures(name) {
        return Some(Number::Chapter(first_number(&c, 1)?));
    }
    if let Some(c) = EXTRA.captures(name) {
        return Some(Number::Extra(
            EXTRA_OFFSET + first_number(&c, 1).unwrap_or(0.0),
        ));
    }
    let c = NAMED.captures(name)?;
    let series = c.get(1)?.as_str().trim_end_matches([' ', '.', '_', '-']);
    (!series.is_empty()).then_some(Number::Named(series, first_number(&c, 2)?))
}

pub(crate) fn from_comicinfo(volume: shuku_metadata::Volume) -> Volume {
    Volume {
        key: format!("/comicinfo/{}", volume.series.to_lowercase()),
        series: volume.series,
        volume: volume.number.into(),
        title: None,
        needs_main: false,
    }
}

impl App {
    pub(crate) fn assign_series(
        &self,
        walked: &HashMap<String, bool>,
        by_top_dir: bool,
    ) -> Result<usize> {
        let mut found: Vec<(i64, Volume, String)> = self
            .reader()?
            .archives_without_series()?
            .into_iter()
            .filter_map(|(id, path)| {
                let (vol, title) = detect_path(&path, *walked.get(&path)?, by_top_dir)?;
                Some((id, vol, title.to_owned()))
            })
            .collect();
        found.sort_by_key(|(_, vol, _)| vol.needs_main);
        let mut assigned = 0;
        for batch in found.chunks(ASSIGN_BATCH) {
            let count = self.write(|w| {
                let mut n = 0;
                for (id, vol, file_title) in batch {
                    if !vol.joinable(w)? {
                        continue;
                    }
                    let Some(archive) = w.archive(*id)? else {
                        continue;
                    };
                    n += 1;
                    w.set_series(*id, &vol.key, &vol.series, vol.volume)?;
                    if let Some(title) = &vol.title
                        && archive.metadata.lrr_id.is_none()
                        && archive.metadata.title == *file_title
                    {
                        w.edit_archive(*id, Some(title), None)?;
                    }
                }
                Ok(n)
            })?;
            if count > 0 {
                assigned += count;
                self.listing_changed();
            }
        }
        Ok(assigned)
    }
}

fn detect_path(path: &str, folder: bool, by_top_dir: bool) -> Option<(Volume, &str)> {
    let p = Path::new(path);
    let name = if folder { p.file_name() } else { p.file_stem() }?.to_str()?;
    Some((detect(path, name, by_top_dir)?, name))
}

pub(crate) fn detect(relative: &str, name: &str, by_top_dir: bool) -> Option<Volume> {
    let path = Path::new(relative);
    let parent = path.parent()?;
    let folder = parent.file_name()?.to_str()?;
    let (key, series) = if by_top_dir {
        let top = path.iter().next()?.to_str()?;
        (top, top)
    } else {
        (parent.to_str()?, folder)
    };
    let name = name.trim();
    let volume = |volume: f64, title: Option<String>| Volume {
        key: key.to_owned(),
        series: series.to_owned(),
        volume,
        title,
        needs_main: !by_top_dir && volume >= EXTRA_OFFSET,
    };
    match number(name) {
        Some(Number::Volume(n)) => Some(volume(n.into(), Some(format!("{series} 第{n}卷")))),
        Some(Number::Bare(pos) | Number::Chapter(pos) | Number::Extra(pos)) => {
            Some(volume(pos, Some(format!("{series} {name}"))))
        }
        Some(Number::Named(_, n)) if by_top_dir => Some(volume(n.into(), None)),
        Some(Number::Named(named, n)) => Some(Volume {
            key: format!("{key}/{named}"),
            series: named.to_owned(),
            volume: n.into(),
            title: None,
            needs_main: false,
        }),
        None if by_top_dir => Some(volume(
            UNNUMBERED,
            (!name.contains(series)).then(|| format!("{series} {name}")),
        )),
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        EXTRA_OFFSET, SeriesUnit, SeriesUnitFold, UNNUMBERED, Volume, classify_member, detect,
    };

    fn vol(
        key: &str,
        series: &str,
        volume: f64,
        title: Option<String>,
        needs_main: bool,
    ) -> Option<Volume> {
        Some(Volume {
            key: key.into(),
            series: series.into(),
            volume,
            title,
            needs_main,
        })
    }

    #[test]
    fn bare_volumes_numbers_chapters_and_extras() {
        let s = "寄宿学校的朱丽叶";
        for (name, n) in [
            ("VOL_1", 1),
            ("Vol.01", 1),
            ("vol 12", 12),
            ("v03", 3),
            ("第1卷", 1),
            ("第 02 巻", 2),
            ("3卷", 3),
        ] {
            assert_eq!(
                detect(&format!("漫画/{s}/{name}"), name, false),
                vol(
                    &format!("漫画/{s}"),
                    s,
                    n.into(),
                    Some(format!("{s} 第{n}卷")),
                    false
                ),
                "{name}"
            );
        }
        for (name, n) in [("032", 32u32), ("1", 1), ("001-005", 1), ("006~011", 6)] {
            assert_eq!(
                detect(&format!("漫画/结界女王/{name}"), name, false),
                vol(
                    "漫画/结界女王",
                    "结界女王",
                    n.into(),
                    Some(format!("结界女王 {name}")),
                    false
                ),
                "{name}"
            );
        }
        let s = "想要成为影之实力者";
        for (name, n) in [
            ("第01話", 1.0),
            ("第10話", 10.0),
            ("第10.2話", 10.2),
            ("第60.1话", 60.1),
            ("第3回", 3.0),
            ("12話", 12.0),
            ("第26話_試看", 26.0),
            ("第27话_试看", 27.0),
            ("第28話 (试看)", 28.0),
            ("第5話 决战", 5.0),
            ("第6話決戦", 6.0),
            ("12話_试看", 12.0),
            ("Ch.5", 5.0),
            ("chapter 7.5", 7.5),
        ] {
            assert_eq!(
                detect(&format!("{s}/{name}"), name, false),
                vol(s, s, n, Some(format!("{s} {name}")), false),
                "{name}"
            );
        }
        for name in ["12話目", "Chainsaw 3", "Chapter"] {
            assert_eq!(detect(&format!("{s}/{name}"), name, false), None, "{name}");
        }
        let s = "学园默示录";
        for (name, n) in [
            ("番外", 0.0),
            ("番外1", 1.0),
            ("番外篇 2", 2.0),
            ("特典", 0.0),
            ("附录3", 3.0),
            ("外传_试看", 0.0),
            ("Extra 4", 4.0),
        ] {
            assert_eq!(
                detect(&format!("{s}/{name}"), name, false),
                vol(s, s, EXTRA_OFFSET + n, Some(format!("{s} {name}")), true),
                "{name}"
            );
            assert_eq!(
                detect(&format!("{s}/{name}"), name, true),
                vol(s, s, EXTRA_OFFSET + n, Some(format!("{s} {name}")), false),
                "{name}"
            );
        }
        assert_eq!(
            detect("本子/Extraordinary 3.zip", "Extraordinary 3", false),
            None
        );
    }

    #[test]
    fn named_volumes_non_volumes_and_top_dir_mode() {
        for (path, name, key, series, n) in [
            (
                "散本/08/回复术士的重来人生 第3卷.zip",
                "回复术士的重来人生 第3卷",
                "散本/08/回复术士的重来人生",
                "回复术士的重来人生",
                3,
            ),
            (
                "散本/07/[作者] ギルティサークル 第08巻.zip",
                "[作者] ギルティサークル 第08巻",
                "散本/07/[作者] ギルティサークル",
                "[作者] ギルティサークル",
                8,
            ),
            (
                "en/Berserk v01.cbz",
                "Berserk v01",
                "en/Berserk",
                "Berserk",
                1,
            ),
            (
                "同人/[作者] Some Story Vol.2.zip",
                "[作者] Some Story Vol.2",
                "同人/[作者] Some Story",
                "[作者] Some Story",
                2,
            ),
        ] {
            assert_eq!(
                detect(path, name, false),
                vol(key, series, n.into(), None, false)
            );
        }
        for name in [
            "[日月ネコ] 種付けザ·ワールド (コミックグレープ Vol.67) [無修正]",
            "[作者] 作品 (原作) [中国翻訳]v2",
            "[作者] 作品 v2",
            "作品 2",
            "--- Vol.1",
            "._ Vol.2",
        ] {
            assert_eq!(
                detect(&format!("本子/{name}.zip"), name, false),
                None,
                "{name}"
            );
        }
        assert_eq!(detect("01.zip", "01", false), None);
        assert_eq!(detect("作品 第1卷.zip", "作品 第1卷", false), None);
        for name in ["VOL_1", "032", "第10.2話"] {
            let p = format!("学园默示录/{name}");
            assert_eq!(detect(&p, name, true), detect(&p, name, false), "{name}");
        }
        assert_eq!(
            detect("夫妇以上/EPUB", "EPUB", true),
            vol(
                "夫妇以上",
                "夫妇以上",
                UNNUMBERED,
                Some("夫妇以上 EPUB".into()),
                false
            )
        );
        assert_eq!(
            detect("夫妇以上/夫妇以上 特装版.zip", "夫妇以上 特装版", true),
            vol("夫妇以上", "夫妇以上", UNNUMBERED, None, false)
        );
        assert_eq!(
            detect("作品/[作者] 作品 第3卷.zip", "[作者] 作品 第3卷", true),
            vol("作品", "作品", 3.0, None, false)
        );
        assert_eq!(
            detect("作品/第1卷/第01話", "第01話", true),
            vol("作品", "作品", 1.0, Some("作品 第01話".into()), false)
        );
        assert_eq!(detect("单本", "单本", true), None);
        assert_eq!(detect("单本.zip", "单本", true), None);
        assert_eq!(
            detect("作品/第01.zip", "第01", false),
            vol("作品", "作品", 1.0, Some("作品 第01".into()), false)
        );
    }

    #[test]
    fn classifies_volumes_chapters_extras_and_unknowns_accurately() {
        let vol_u = Some(Some(SeriesUnit::Volume));
        let ch_u = Some(Some(SeriesUnit::Chapter));
        let extra_u = Some(None);
        for (path, title, series, expected) in [
            ("漫画/朱丽叶/VOL_1", "朱丽叶 第1卷", "朱丽叶", vol_u),
            ("漫画/朱丽叶/Vol.01.cbz", "朱丽叶 第1卷", "朱丽叶", vol_u),
            ("漫画/朱丽叶/v03.zip", "朱丽叶 第3卷", "朱丽叶", vol_u),
            ("漫画/朱丽叶/第1卷.zip", "朱丽叶 第1卷", "朱丽叶", vol_u),
            ("漫画/朱丽叶/第 02 巻", "朱丽叶 第2卷", "朱丽叶", vol_u),
            ("漫画/朱丽叶/3册.cbz", "朱丽叶 第3卷", "朱丽叶", vol_u),
            ("散本/08/术士 第2卷.zip", "术士 第2卷", "术士", vol_u),
            ("en/Berserk v01.cbz", "Berserk v01", "Berserk", vol_u),
            (
                "同人/[作者] Story Vol.2.zip",
                "[作者] Story Vol.2",
                "[作者] Story",
                vol_u,
            ),
            (
                "作品/[作者] 作品 第3卷.zip",
                "[作者] 作品 第3卷",
                "作品",
                vol_u,
            ),
            ("作品/01.zip", "作品 第1卷", "作品", vol_u),
            ("新作品/第01话", "新作品 第01话", "新作品", ch_u),
            (
                "影之实力者/第10.2話.zip",
                "影之实力者 第10.2話",
                "影之实力者",
                ch_u,
            ),
            (
                "影之实力者/第3回.zip",
                "影之实力者 第3回",
                "影之实力者",
                ch_u,
            ),
            ("影之实力者/12話.zip", "影之实力者 12話", "影之实力者", ch_u),
            (
                "影之实力者/第26話_試看",
                "影之实力者 第26話_試看",
                "影之实力者",
                ch_u,
            ),
            ("影之实力者/Ch.5.cbz", "影之实力者 Ch.5", "影之实力者", ch_u),
            ("作品/第1卷/第01話", "作品 第01話", "作品", ch_u),
            ("作品/01.zip", "作品 第01话", "作品", ch_u),
            (
                "学园默示录/番外1.zip",
                "学园默示录 番外1",
                "学园默示录",
                extra_u,
            ),
            (
                "学园默示录/特典.zip",
                "学园默示录 特典",
                "学园默示录",
                extra_u,
            ),
            (
                "学园默示录/Extra 4.zip",
                "学园默示录 Extra 4",
                "学园默示录",
                extra_u,
            ),
            ("结界女王/032", "结界女王 032", "结界女王", None),
            ("作品/001-005.zip", "作品 001-005", "作品", None),
            ("作品/第01.zip", "作品 第01", "作品", None),
            ("姐姐/0001_1.姐姐1", "姐姐 0001_1.姐姐1", "姐姐", None),
            ("夫妇以上/EPUB", "夫妇以上 EPUB", "夫妇以上", None),
            ("a/one.zip", "one", "Some Work", None),
            ("本子/[作者] 作品 v2.zip", "[作者] 作品 v2", "本子", None),
            (
                "本子/[日月ネコ] 作品 (コミックグレープ Vol.67) [無修正].zip",
                "[日月ネコ] 作品 (コミックグレープ Vol.67) [無修正]",
                "本子",
                None,
            ),
            (
                "100话后就会死的鳄鱼/01.zip",
                "100话后就会死的鳄鱼 01",
                "100话后就会死的鳄鱼",
                None,
            ),
            ("作品/Chainsaw 3.zip", "Chainsaw 3", "作品", None),
            ("作品/12話目.zip", "作品 12話目", "作品", None),
        ] {
            assert_eq!(
                classify_member(path, title, series),
                expected,
                "path={path}, title={title}"
            );
        }

        // 纯话 + 番外 -> Chapter
        let mut ch = SeriesUnitFold::default();
        for n in 1..=11 {
            let p = format!("新作品/第{n:02}话");
            let t = format!("新作品 第{n:02}话");
            ch.push("新作品", &p, &t);
        }
        ch.push("新作品", "新作品/番外1", "新作品 番外1");
        assert_eq!(ch.finish(), Some(SeriesUnit::Chapter));

        // 纯卷 + 番外 -> Volume
        let mut vol_c = SeriesUnitFold::default();
        for n in 1..=3 {
            vol_c.push(
                "朱丽叶",
                &format!("朱丽叶/VOL_{n}"),
                &format!("朱丽叶 第{n}卷"),
            );
        }
        vol_c.push("朱丽叶", "朱丽叶/特典", "朱丽叶 特典");
        assert_eq!(vol_c.finish(), Some(SeriesUnit::Volume));

        // 卷话混杂 -> None
        let mut mixed = SeriesUnitFold::default();
        mixed.push("混排", "混排/VOL_1", "混排 第1卷");
        mixed.push("混排", "混排/VOL_2", "混排 第2卷");
        mixed.push("混排", "混排/第15话", "混排 第15话");
        assert_eq!(mixed.finish(), None);

        // 卷 + 未知项 -> None（不靠多数阈值硬猜）
        let mut with_unknown = SeriesUnitFold::default();
        with_unknown.push("作品", "作品/VOL_1.zip", "作品 第1卷");
        with_unknown.push("作品", "作品/VOL_2.zip", "作品 第2卷");
        with_unknown.push("作品", "作品/特装版.zip", "作品 特装版");
        assert_eq!(with_unknown.finish(), None);

        // 仅有番外 -> None
        let mut extras_only = SeriesUnitFold::default();
        extras_only.push("作品", "作品/番外1.zip", "作品 番外1");
        extras_only.push("作品", "作品/特典.zip", "作品 特典");
        assert_eq!(extras_only.finish(), None);
    }
}
