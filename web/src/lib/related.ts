import type { TagGroup } from './api';
import { tagTerm } from './query';
import { canonicalNamespace } from './tags';

export interface RelatedQuery {
	label: string;
	term: string;
}

// 推荐依据的命名空间和显示名，按顺序取，最多 MAX_ROWS 排，免得一本书打开时发出太多请求。
// 按卷出版的漫画靠 series 和 publisher，同人志靠 group、circle 和 parody；
// series 排第一，这样多卷的作品先列出同系列的其他卷。用 ETagCN 或内置翻译译过的标签，
// 命名空间由 canonicalNamespace 归并到英文键（艺术家→artist、团队→group、原作→parody）。
const ARTISTS: [string, string][] = [['artist', '作者']];
const SOURCES: [string, string][] = [
	['series', '系列'],
	...ARTISTS,
	['group', '社团'],
	['circle', '社团'],
	['publisher', '出版社'],
	['parody', '原作']
];
const MAX_ROWS = 4;
// 原创作品都打 parody:original（译过的是“原作:原创”），按它推荐等于随机推荐。
const SKIPPED = new Set(['parody:original', 'parody:原创', 'series:original', 'series:原创']);

export function relatedQueries(groups: TagGroup[]): RelatedQuery[] {
	return queriesFor(groups, SOURCES).slice(0, MAX_ROWS);
}

// 书库的详情抽屉窄，只列作者，最多两排；其余推荐在详情页。
const DRAWER_ROWS = 2;

export function artistQueries(groups: TagGroup[]): RelatedQuery[] {
	return queriesFor(groups, ARTISTS).slice(0, DRAWER_ROWS);
}

function queriesFor(groups: TagGroup[], sources: [string, string][]): RelatedQuery[] {
	const queries: RelatedQuery[] = [];
	for (const [namespace, label] of sources) {
		for (const group of groups) {
			if (canonicalNamespace(group.namespace) !== namespace) continue;
			for (const value of group.values) {
				if (SKIPPED.has(`${namespace}:${value.toLowerCase()}`)) continue;
				queries.push({ label: `${label}：${value}`, term: tagTerm(group.namespace, value) });
			}
		}
	}
	return queries;
}
