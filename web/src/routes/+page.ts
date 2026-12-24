import {
	ApiError,
	recent,
	savedTags,
	search,
	serverInfo,
	type Category,
	type Filter
} from '#lib/api.ts';
import {
	beginLibraryLoad,
	clearLibraryCache,
	currentLibraryShellGeneration,
	getLibraryShell,
	setLibraryShell
} from '#lib/libraryCache.ts';
import {
	parseCategory,
	parseFilter,
	parseOrder,
	parsePage,
	parseSort,
	parseTags
} from '#lib/libraryUrl.ts';
import { savedTagStore } from '#lib/savedTags.svelte.ts';
import { loadLibraryCounts, rememberUpscale } from '#lib/load.ts';
import { settings } from '#lib/settings.svelte.ts';
import type { PageLoad } from './$types';

type ShellView = {
	readingRevision?: number;
	categories: Category[];
	newCount: number | null;
	pinnedTags: string[] | null;
	libraryName: string;
};

let lastHref: string | null = null;

export const load: PageLoad = async ({ fetch, url }) => {
	// 列表从这一刻的搜索快照取，页面换上它时按这个时刻清理 finished.svelte.ts 里记的标记。
	// 悬停预加载也会跑 load，所以不在这里清。
	const fetchedAt = Date.now();
	const q = url.searchParams.get('q') ?? '';
	const prefs = settings();
	// 地址里没写排序时（书库首页、标签链接）用这台设备记住的排序和方向。
	const urlSort = parseSort(url.searchParams.get('sort'));
	const sort = urlSort ?? prefs.sort;
	const order = urlSort ? parseOrder(url.searchParams.get('o')) : prefs.order;
	const page = parsePage(url.searchParams.get('p'));
	const pageSize = prefs.pageSize;
	const category = parseCategory(url.searchParams.get('c'));
	const filter = parseFilter(url.searchParams.get('f'));
	// 筛选行上选中的收藏标签，每个都要完整匹配，和其他条件取交集。
	const tags = parseTags(url.searchParams.getAll('t'));
	// 地址里的筛选加上“隐藏读完的”开关，两者同时生效。
	const filters: Filter[] = [
		...(filter ? [filter] : []),
		...(prefs.hideFinished ? (['unfinished'] as const) : [])
	];
	const group: 'series' | null = prefs.groupSeries && !prefs.ungroupForBatch ? 'series' : null;
	// 批量操作只展开下方书库列表，最近阅读仍遵循用户的系列分组开关。
	const recentGroup: 'series' | null = prefs.groupSeries ? 'series' : null;
	const groupEditions = prefs.groupEditions && !prefs.ungroupForBatch;
	const recentGroupEditions = prefs.groupEditions;
	// 停留在书库内翻页/筛选/搜索且前次全部壳层请求与主搜索均成功时才复用/写入缓存；跨路由进入或降级结果不缓存。
	const fromPathname = typeof location === 'undefined' ? '/' : location.pathname;
	const cached = getLibraryShell(fromPathname);
	const loading = beginLibraryLoad();
	const reuse = cached !== null && url.href !== lastHref;
	lastHref = url.href;
	const pinnedMark = reuse ? null : savedTagStore().mark();
	let shellOk = true;
	const shellPromise: Promise<ShellView> = reuse
		? Promise.resolve(cached)
		: Promise.all([
				loadLibraryCounts(fetch).then((counts) => {
					if (counts.categories === null) shellOk = false;
					return counts;
				}),
				// 收藏的标签加载失败不影响列表，只是筛选行上不显示它们。
				savedTags(fetch).catch((error) => {
					shellOk = false;
					console.warn('加载收藏的标签失败', error);
					return null;
				}),
				// 左上角的书库名，取不到时显示默认的“书库”。
				serverInfo(fetch).then(
					(info) => {
						rememberUpscale(info.upscale);
						return info.name;
					},
					(error) => {
						shellOk = false;
						console.warn('读取服务器信息失败', error);
						return '书库';
					}
				)
			]).then(([{ categories, newCount, readingRevision }, pinnedTags, libraryName]) => ({
				categories: categories ?? [],
				newCount,
				readingRevision,
				pinnedTags,
				libraryName
			}));
	// 最近阅读只在书库首页显示。它加载失败不影响列表，只是不显示这一栏。
	const reading =
		q || tags.length > 0 || category !== null || filter !== null || page > 1
			? null
			: recent(fetch, undefined, recentGroup, recentGroupEditions).catch((error) => {
					console.warn('加载最近阅读失败', error);
					return null;
				});
	const base = {
		q,
		sort,
		order,
		category,
		filter,
		filters,
		tags,
		page,
		pageSize,
		group,
		recentGroup,
		groupEditions,
		recentGroupEditions,
		fetchedAt
	};
	try {
		// 几个请求互不依赖，并行发出；语句写错或分类不存在时搜索返回 400。
		const [result, shell, recentItems] = await Promise.all([
			search(fetch, {
				q,
				sort,
				order,
				category,
				filters,
				tags,
				group,
				group_editions: groupEditions,
				offset: (page - 1) * pageSize,
				limit: pageSize
			}),
			shellPromise,
			reading
		]);
		const categories = loading.updatedCategories ?? shell.categories;
		if (pinnedMark !== null && loading.generation === currentLibraryShellGeneration()) {
			if (shellOk && shell.newCount !== null && shell.pinnedTags !== null) {
				setLibraryShell(loading.generation, {
					categories,
					newCount: shell.newCount,
					readingRevision: shell.readingRevision,
					pinnedTags: shell.pinnedTags,
					libraryName: shell.libraryName
				});
			}
			if (shell.pinnedTags) savedTagStore().set(shell.pinnedTags, pinnedMark);
		}
		// 并发查询可能跨过一次提交。版本不齐时不能直接从最新版本开始等，否则会漏掉变化。
		const revision = result.reading_revision;
		const mixed = [shell.readingRevision, recentItems?.reading_revision].some(
			(v) => v !== undefined && v !== revision
		);
		return {
			...base,
			result,
			readingRevision: revision !== undefined && mixed ? 0 : revision,
			categories,
			newCount: shell.newCount,
			recent: recentItems?.items ?? [],
			libraryName: shell.libraryName,
			queryError: null
		};
	} catch (error) {
		// 搜索语句写错时留在列表页显示原因，方便直接改；其他错误（含 401）清缓存并交给错误页。
		if (error instanceof ApiError && error.status === 400) {
			const shell = await shellPromise;
			if (
				pinnedMark !== null &&
				loading.generation === currentLibraryShellGeneration() &&
				shell.pinnedTags
			) {
				savedTagStore().set(shell.pinnedTags, pinnedMark);
			}
			return {
				...base,
				result: null,
				readingRevision: undefined,
				categories: loading.updatedCategories ?? shell.categories,
				newCount: shell.newCount,
				recent: [],
				libraryName: shell.libraryName,
				queryError: error.message
			};
		}
		if (loading.generation === currentLibraryShellGeneration()) clearLibraryCache();
		throw error;
	}
};
