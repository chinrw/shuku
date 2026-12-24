import type { TagGroup } from './api';
import { tagTerm } from './query';
import { safeSourceHref } from './sources';

// 标签的分组、排序和显示照搬 LRR（public/js/mod/common.js 的 buildTagsDiv 和 colorCodeTags）。

export interface TagValue {
	text: string;
	/** 普通标签链接到精确搜索，来源是外链，加入日期不可点。 */
	href: string | null;
	external: boolean;
	/** 小写的完整标签名，可以收藏；加入日期和来源不是真正的标签，为 `null`。 */
	tag: string | null;
}

export interface TagRow {
	namespace: string;
	label: string;
	values: TagValue[];
}

/** LRR 把以 date 或 time 开头的命名空间当作 Unix 秒显示成日期。 */
const TIME = /^(date|time)/;

// EhTagTranslation (ETagCN / built-in translator) Chinese namespace aliases.
const NAMESPACE_ALIASES: Record<string, string> = {
	艺术家: 'artist',
	团队: 'group',
	原作: 'parody',
	角色: 'character',
	女性: 'female',
	男性: 'male',
	混合: 'mixed',
	语言: 'language',
	重新分类: 'reclass',
	其他: 'other',
	coser: 'cosplayer',
	上传者: 'uploader',
	时间戳: 'timestamp'
};

/** Map lowercased or EhTagTranslation Chinese namespaces to their canonical English key. */
export function canonicalNamespace(namespace: string): string {
	const lower = namespace.toLowerCase();
	return NAMESPACE_ALIASES[lower] ?? lower;
}

const KANA = /[\u3040-\u30ff]/;

/** Return `'ja'` when a title contains hiragana or katakana so CJK fonts render Japanese kanji glyphs. */
export function titleLang(title: string): 'ja' | undefined {
	return KANA.test(title) ? 'ja' : undefined;
}

/** Format Unix seconds as a deterministic local YYYY-MM-DD date. */
export function formatDate(seconds: number): string {
	const date = new Date(seconds * 1000);
	const pad = (n: number) => String(n).padStart(2, '0');
	return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

function sourceValue(raw: string): TagValue {
	const href = safeSourceHref(raw);
	return { text: raw, href, external: href !== null, tag: null };
}

function tagValue(namespace: string, value: string): TagValue {
	if (namespace === 'source') return sourceValue(value);
	const seconds = Number(value);
	const text =
		TIME.test(canonicalNamespace(namespace)) && Number.isFinite(seconds) ? formatDate(seconds) : value;
	return {
		text,
		// 没有命名空间时，带引号的 q 也会匹配标题子串；改走和收藏标签相同的精确筛选。
		href: namespace ? `/?q=${encodeURIComponent(tagTerm(namespace, value))}` : `/?t=${encodeURIComponent(value)}`,
		external: false,
		tag: fullTag(namespace, value)
	};
}

/** 搜索和收藏用的完整标签名：小写的“命名空间:值”，没有命名空间时只有值。 */
function fullTag(namespace: string, value: string): string {
	return (namespace ? `${namespace}:${value}` : value).toLowerCase();
}

// 没有命名空间的标签在 LRR 里归入 other。
function groupKey(namespace: string): string {
	return namespace || 'other';
}

function label(key: string): string {
	return key === 'date_added' ? 'Date Added' : key.charAt(0).toUpperCase() + key.slice(1);
}

/**
 * LRR 标签表的行。Shuku 把加入时间和来源存成归档的列，这里还原成 LRR 里的
 * date_added 和 source 两行。命名空间按名字排序。
 */
export function tagRows(item: {
	tags: TagGroup[];
	date_added: number;
	source_url: string | null;
}): TagRow[] {
	const rows = new Map<string, TagValue[]>();
	const add = (key: string, value: TagValue) => {
		const values = rows.get(key);
		if (values) values.push(value);
		else rows.set(key, [value]);
	};
	for (const group of item.tags) {
		for (const value of group.values) add(groupKey(group.namespace), tagValue(group.namespace, value));
	}
	add('date_added', { text: formatDate(item.date_added), href: null, external: false, tag: null });
	if (item.source_url) add('source', sourceValue(item.source_url));
	return [...rows.keys()]
		.sort()
		.map((key) => ({ namespace: key, label: label(key), values: rows.get(key)! }));
}

/** 卡片底部那一行：按命名空间名排序，只显示值，不显示时间类命名空间。 */
export function tagLine(groups: TagGroup[]): { text: string; namespace: string }[] {
	return [...groups]
		.filter((group) => !TIME.test(canonicalNamespace(group.namespace)))
		.sort((a, b) => {
			const ka = groupKey(canonicalNamespace(a.namespace));
			const kb = groupKey(canonicalNamespace(b.namespace));
			return ka < kb ? -1 : ka > kb ? 1 : 0;
		})
		.flatMap((group) => group.values.map((text) => ({ text, namespace: group.namespace })));
}

// 列表视图标题下面那一行写作者和社团，标签列就不再重复它们。
const BYLINE = ['artist', 'group', 'circle'];

/** 列表视图标题下面的作者和社团，按作者在前、社团在后，用“ · ”连起来。 */
export function byline(groups: TagGroup[]): string {
	const values = (namespace: string) =>
		groups
			.filter((group) => canonicalNamespace(group.namespace) === namespace)
			.flatMap((group) => group.values);
	return BYLINE.flatMap(values).join(' · ');
}

/** 列表视图标签列里的前几个标签：去掉作者和社团，其余和卡片底部那一行同样排序。 */
export function rowTags(groups: TagGroup[], limit: number): { text: string; namespace: string }[] {
	return tagLine(groups.filter((group) => !BYLINE.includes(canonicalNamespace(group.namespace)))).slice(
		0,
		limit
	);
}

/** LRR 只给这几类命名空间着色：作者蓝、社团青绿、原作粉。 */
export function namespaceClass(namespace: string): string {
	switch (canonicalNamespace(namespace)) {
		case 'artist':
			return 'ns-artist';
		case 'group':
		case 'circle':
			return 'ns-group';
		case 'parody':
		case 'series':
			return 'ns-parody';
		default:
			return '';
	}
}

/** 编辑框里的标签：和 LRR 一样写成 `命名空间:值`，用逗号分隔，按存储层给出的顺序。 */
export function tagText(groups: TagGroup[]): string {
	return groups
		.flatMap((group) =>
			group.values.map((value) => (group.namespace ? `${group.namespace}:${value}` : value))
		)
		.join(', ');
}

/**
 * 把编辑框里的文字拆成标签，只按英文逗号分隔，和 LRR 一样，空项去掉。全角逗号和换行
 * 都不算分隔：已有的标签值里可能有全角逗号；换行由服务端拒绝，不会被悄悄拆成两个标签。
 */
export function parseTagText(text: string): string[] {
	return text
		.split(',')
		.map((tag) => tag.trim())
		.filter((tag) => tag !== '');
}
