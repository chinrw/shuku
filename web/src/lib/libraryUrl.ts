import type { Filter, Order, Sort } from './api';

/** 地址栏 `f=` 里的筛选。“隐藏读完的”和缺少来源不在地址栏旧筛选里。 */
export type UrlFilter = Exclude<Filter, 'unfinished' | 'missing_source'>;

// 地址里认得的筛选值和它们在结果说明里的名字。书库页现在只有“新书”一个按钮，其余几个
// 是早先的按钮，旧链接里的照样生效，结果说明里也照样写出来，免得筛选着却看不出来。
const FILTER_LABELS: Record<UrlFilter, string> = {
	new: '新书',
	unread: '没读过',
	reading: '读了一半',
	finished: '读完',
	untagged: '未打标签'
};

/** 排序下拉框的选项。命名空间排序只列常用的几个，接口接受任意命名空间。 */
export const SORTS: [Sort, string][] = [
	['title', '标题'],
	['date', '加入时间'],
	['pages', '页数'],
	['ns:artist', '作者'],
	['ns:group', '社团'],
	['ns:parody', '原作']
];

/** 不指定方向时的方向：加入时间新的在前，其余从小到大。 */
export function defaultOrder(sort: Sort): Order {
	return sort === 'date' ? 'desc' : 'asc';
}

/**
 * 书库页的地址。排序总是写进去：地址里没有排序时用浏览器记住的排序（见 settings），
 * 省略的话换过默认排序的设备会把链接理解成另一种排序。其余默认值（空搜索、默认方向、
 * 不限分类、不筛选、第一页）不写。
 */
export function libraryHref(params: {
	q: string;
	sort: Sort;
	order?: Order | null;
	category: number | null;
	filter?: UrlFilter | null;
	/** 筛选行上选中的收藏标签。 */
	tags?: string[];
	/** 第几页，从 1 开始。 */
	page?: number;
}): string {
	const query = new URLSearchParams();
	if (params.q) query.set('q', params.q);
	query.set('sort', params.sort);
	if (params.order && params.order !== defaultOrder(params.sort)) query.set('o', params.order);
	if (params.category !== null) query.set('c', String(params.category));
	if (params.filter) query.set('f', params.filter);
	for (const tag of params.tags ?? []) query.append('t', tag);
	if (params.page && params.page > 1) query.set('p', String(params.page));
	return `/?${query}`;
}

// 30 万本、每页 100 本也只有 3000 页，再大的页码只会是手改的地址。
const MAX_PAGE = 1_000_000;

/** 地址里的页码，不是 1 到 MAX_PAGE 之间的整数时当作第一页。 */
export function parsePage(raw: string | null): number {
	const page = Number(raw);
	return raw !== null && Number.isSafeInteger(page) && page > 0 && page <= MAX_PAGE ? page : 1;
}

/** 地址里选中的收藏标签，去掉空的和重复的。 */
export function parseTags(raw: string[]): string[] {
	return [...new Set(raw.map((tag) => tag.trim().toLowerCase()).filter(Boolean))];
}

/** 地址里的分类 ID，不是正整数时当作没有。 */
export function parseCategory(raw: string | null): number | null {
	const id = Number(raw);
	return raw !== null && Number.isSafeInteger(id) && id > 0 ? id : null;
}

/** 地址里的快捷筛选，不认识的值当作没有。 */
export function parseFilter(raw: string | null): UrlFilter | null {
	return raw !== null && Object.hasOwn(FILTER_LABELS, raw) ? (raw as UrlFilter) : null;
}

export function filterLabel(filter: UrlFilter): string {
	return FILTER_LABELS[filter];
}

/** 地址里的排序，不认识的值当作按标题。`ns:` 后面是任意命名空间。 */
export function parseSort(raw: string | null): Sort | null {
	if (raw === 'title' || raw === 'date' || raw === 'pages') return raw;
	if (raw?.startsWith('ns:') && raw.slice(3).trim()) return raw as Sort;
	return null;
}

/** 地址里的方向，不是 asc 或 desc 时当作默认方向。 */
export function parseOrder(raw: string | null): Order | null {
	return raw === 'asc' || raw === 'desc' ? raw : null;
}
