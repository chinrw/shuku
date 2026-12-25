<script lang="ts">
	import { goto } from '$app/navigation';
	import {
		ApiError,
		deleteCategory,
		random,
		suggestTags,
		type Category,
		type ArchiveItem,
		type Order,
		type Sort,
		type TagCount
	} from '#lib/api.ts';
	import { afterNavigate, beforeNavigate, refreshAll, snapshot } from '$app/navigation';
	import { clearLibraryCache, updateCachedCategories } from '#lib/libraryCache.ts';
	import { refreshCategories } from '#lib/categoryActions.ts';
	import { navigating, page as route } from '$app/state';
	import { serverListHref } from '#lib/nativeApp.ts';
	import BatchBar from '#lib/BatchBar.svelte';
	import BookDrawer from '#lib/BookDrawer.svelte';
	import BookmarkButton from '#lib/BookmarkButton.svelte';
	import { forgetMembers } from '#lib/membership.svelte.ts';
	import { savedTagStore } from '#lib/savedTags.svelte.ts';
	import FinishedBadge from '#lib/FinishedBadge.svelte';
	import { effectiveProgress, rememberProgress, settleFinished } from '#lib/finished.svelte.ts';
	import { watchReading } from '#lib/readingChanges.ts';
	import Icon from '#lib/Icon.svelte';
	import { PAGE_SIZES, pageCount, type PageSize } from '#lib/pages.ts';
	import Pager from '#lib/Pager.svelte';
	import RecentRow from '#lib/RecentRow.svelte';
	import { editionBadgeOf, editionReadTarget, type EditionMutationEvent } from '#lib/editions.ts';
	import { formatSeriesCount } from '#lib/series.ts';
	import SaveSearch from '#lib/SaveSearch.svelte';
	import { settings } from '#lib/settings.svelte.ts';
	import { ShallowPanelController } from '#lib/shallowPanel.svelte.ts';
	import TagLine from '#lib/TagLine.svelte';
	import TagPopover from '#lib/TagPopover.svelte';
	import { defaultOrder, filterLabel, libraryHref, SORTS, type UrlFilter } from '#lib/libraryUrl.ts';
	import { MediaQuery, SvelteSet } from 'svelte/reactivity';
	import { onDestroy, untrack } from 'svelte';
	import {
		completeTerm,
		completeWord,
		lastTerm,
		lastWord,
		stripTrailingSeparator
	} from '#lib/query.ts';
	import { byline, formatDate, namespaceClass, rowTags, titleLang } from '#lib/tags.ts';

	let { data } = $props();
	const prefs = settings();
	// 在桌面和 Android 客户端里，左上角的书库名打开客户端的服务器列表，用来切换服务器。
	let serverList = $derived(serverListHref(route.url.href));

	let items = $derived<ArchiveItem[]>(data.result?.items ?? []);
	// 返回书库时的最后一次上报、其他标签页和设备的上报，都从本次列表的版本接着等。
	$effect(() => {
		const { readingRevision, q, filters } = data;
		if (readingRevision === undefined) return;
		return watchReading(readingRevision, ({ id, progress, filters_changed }) => {
			// 进度条件可能让整本书进出结果，不能只改可见的卡片。
			if (/read:/i.test(q) || (filters_changed && filters.some((f) => f !== 'untagged'))) return false;
			if (
				findBook(id) ||
				items.some((item) => item.resume?.id === id || item.editions?.resume?.id === id) ||
				data.recent.some((item) => item.resume?.id === id || item.editions?.resume?.id === id) ||
				drawer?.id === id ||
				drawerActiveId === id
			) {
				rememberProgress(id, progress);
			}
			return true;
		}, () => {
			clearLibraryCache();
			return refreshAll();
		});
	});
	// 换上新取的列表时，它已经包含的读完标记改动不再需要本地记着。
	$effect.pre(() => {
		const { fetchedAt, readingRevision, result } = data;
		untrack(() => settleFinished(fetchedAt, readingRevision !== undefined && !result?.offline));
	});
	// 自动刷新同一条搜索时，保留输入框里尚未提交的修改。
	let submitted = $derived(data.q);
	let query = $derived(submitted);
	let pages = $derived(pageCount(data.result?.total ?? 0, data.pageSize));
	let loadingLibrary = $derived(navigating.to?.url.pathname === '/');
	// 查询报错时保持上一次有效总数稳定显示，不让标题栏跳动。
	let lastTotal = $state<number | null>(null);
	$effect.pre(() => {
		if (data.result) lastTotal = data.result.total;
	});
	let displayTotal = $derived(data.result?.total ?? lastTotal);
	let hasUrlFilters = $derived(
		data.category !== null || data.filter !== null || data.tags.length > 0
	);
	let emptyPageOne = $derived(items.length === 0 && data.result !== null && data.page === 1);

	const hrefWith = (patch: Partial<Parameters<typeof libraryHref>[0]>) =>
		libraryHref({
			q: data.q,
			sort: data.sort,
			order: data.order,
			category: data.category,
			filter: data.filter,
			tags: data.tags,
			...patch
		});

	// 当前搜索条件的第几页，其余条件不变。
	const pageHref = (page: number) => hrefWith({ page });

	// 换排序方式时方向回到它的默认方向。换排序或方向时这台设备记住它，下次打开书库照样用。
	function navigate(q: string, sort: Sort, order: Order | null = sort === data.sort ? data.order : null) {
		if (sort !== data.sort || order !== data.order) {
			prefs.sort = sort;
			prefs.order = order;
			prefs.save();
		}
		goto(hrefWith({ q, sort, order }));
	}

	let order = $derived(data.order ?? defaultOrder(data.sort));

	function flipOrder() {
		navigate(data.q, data.sort, order === 'asc' ? 'desc' : 'asc');
	}

	// 批量模式下点卡片是选中它，不打开书；“全部搜索结果”勾上时改整个搜索结果。
	let selecting = $state(false);
	let selectAll = $state(false);
	let batchHeight = $state(0);
	const selected = new SvelteSet<number>();
	let batchMessage = $state<string | null>(null);

	// 换了搜索条件才清空选择；同一个条件重新加载（例如批量改完后的刷新）时保留。
	let listKey = $derived(
		JSON.stringify([data.q, data.tags, data.sort, data.order, data.category, data.filters])
	);
	$effect(() => {
		void listKey;
		untrack(() => {
			selected.clear();
			selectAll = false;
		});
	});

	function pickCard(event: MouseEvent) {
		if (!selecting) return;
		const card = (event.target as Element).closest<HTMLElement>('[data-id]');
		if (!card) return;
		event.preventDefault();
		event.stopPropagation();
		const id = Number(card.dataset.id);
		selectAll = false;
		if (selected.has(id)) selected.delete(id);
		else selected.add(id);
	}

	// 服务端改完标签约 10 秒后才重建快照，那时再取一次列表，筛选结果才对得上。
	const SNAPSHOT_DELAY = 11_000;
	let reloadTimer: ReturnType<typeof setTimeout> | undefined;
	onDestroy(() => {
		clearTimeout(reloadTimer);
		clearTimeout(hoverTimer);
		clearTimeout(suggestTimer);
		suggestAbort?.abort();
		pinRequest?.abort();
		prefs.ungroupForBatch = false;
		clearLibraryCache();
	});

	// 系列或版本合并着时先等展开后的列表回来再进入批量模式，否则卡片和总数都还是合并的。
	let startingBatch = $state(false);
	async function startBatch() {
		if (startingBatch) return;
		closeTags();
		if (data.group || data.groupEditions) {
			startingBatch = true;
			prefs.ungroupForBatch = true;
			try {
				await refreshAll();
			} finally {
				startingBatch = false;
			}
			if (data.group || data.groupEditions) {
				prefs.ungroupForBatch = false;
				return;
			}
		}
		selecting = true;
	}

	function endBatch(message: string | null, delayed = false) {
		selecting = false;
		selected.clear();
		selectAll = false;
		batchMessage = message;
		const regroup = prefs.ungroupForBatch;
		prefs.ungroupForBatch = false;
		if (!message) {
			if (regroup) refreshAll();
			return;
		}
		// 批量改过的书，书签和分类勾选以重新加载的数据为准。
		forgetMembers();
		clearLibraryCache();
		refreshAll();
		// 只改了分类时不动已经排着的刷新，它可能是上一批改标签留下的。
		if (delayed) {
			clearTimeout(reloadTimer);
			reloadTimer = setTimeout(() => {
				clearLibraryCache();
				refreshAll();
			}, SNAPSHOT_DELAY);
		}
	}

	// 在当前的搜索、分类和筛选里随机打开一本。
	let picking = $state(false);
	let randomError = $state<string | null>(null);
	async function openRandom() {
		if (picking) return;
		picking = true;
		randomError = null;
		try {
			const id = await random({
				q: data.q,
				category: data.category,
				filters: data.filters,
				tags: data.tags
			});
			if (id === null) randomError = '没有符合条件的书，随机不到';
			else await goto(`/a/${id}/read`);
		} catch (error) {
			randomError = `随机失败：${error instanceof Error ? error.message : String(error)}`;
		} finally {
			picking = false;
		}
	}

	function submit(event: SubmitEvent) {
		event.preventDefault();
		closeSuggestions();
		// 补全会在末尾留一个逗号，提交时去掉，地址栏和状态行里不显示；转义的逗号属于词条，要保留。
		navigate(stripTrailingSeparator(query), data.sort);
	}

	// 搜索框补全：停止输入一小会儿后按最后一个词条查标签，新请求发出时取消旧请求。
	// 整个词条查不到、里面又有空格时，像 LRR 一样改按空格后面的最后一个词查，
	// 选中后把那个空格换成逗号（`byWord`）。
	const SUGGEST_DELAY = 120;
	let suggestions = $state<TagCount[]>([]);
	let byWord = false;
	let active = $state(-1);
	let suggestTimer: ReturnType<typeof setTimeout> | undefined;
	let suggestAbort: AbortController | undefined;

	function closeSuggestions() {
		clearTimeout(suggestTimer);
		suggestAbort?.abort();
		suggestions = [];
		active = -1;
	}

	function onInput() {
		closeSuggestions();
		const term = lastTerm(query);
		if (term.done || term.text === '') return;
		const abort = new AbortController();
		suggestAbort = abort;
		suggestTimer = setTimeout(async () => {
			try {
				let found = await suggestTags(term.text, abort.signal);
				const word = lastWord(query);
				byWord = found.length === 0 && word !== null;
				if (byWord && word) found = await suggestTags(word.text, abort.signal);
				suggestions = found;
			} catch (error) {
				// 补全失败不影响搜索本身，被新输入取消的请求也走这里。
				if (!abort.signal.aborted) console.warn('标签补全失败', error);
			}
		}, SUGGEST_DELAY);
	}

	function pick(tag: string) {
		query = byWord ? completeWord(query, tag) : completeTerm(query, tag);
		closeSuggestions();
	}

	function onKeydown(event: KeyboardEvent) {
		// 输入法组字期间方向键和回车是给候选窗的，不能拦下来选标签。
		// Safari 在确认组字的那次 keydown 上 isComposing 为 false，只能靠 keyCode 229 认出。
		if (event.isComposing || event.keyCode === 229) return;
		if (suggestions.length === 0) return;
		if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
			event.preventDefault();
			// -1 表示没有选中，上下键在“没有选中”和各个候选之间循环。
			const slots = suggestions.length + 1;
			const step = event.key === 'ArrowDown' ? 1 : -1;
			active = ((active + 1 + step + slots) % slots) - 1;
		} else if (event.key === 'Enter' && active >= 0) {
			event.preventDefault();
			pick(suggestions[active].tag);
		} else if (event.key === 'Escape') {
			closeSuggestions();
		}
	}

	// 和 LRR 首页一样，搜索框下面是用户自己的分类，再点一次取消筛选。
	const categoryHref = (id: number) => hrefWith({ category: data.category === id ? null : id });

	// “新书”筛选，再点一次取消。
	const filterHref = (filter: UrlFilter) =>
		hrefWith({ filter: data.filter === filter ? null : filter });

	// 收藏的标签可以选好几个，选中的都要有（交集），再点一次取消这一个。
	const tagHref = (tag: string) =>
		hrefWith({
			tags: data.tags.includes(tag)
				? data.tags.filter((other) => other !== tag)
				: [...data.tags, tag]
		});

	const pinnedTags = savedTagStore();

	// 筛选行的编辑状态：分类和收藏的标签旁边出现 ×，还能输入标签直接收藏。
	let editing = $state(false);
	let editError = $state<string | null>(null);
	let newTag = $state('');
	let pinChoices = $state<TagCount[]>([]);
	let pinRequest: AbortController | undefined;

	async function reloadShelves() {
		try {
			setCategories(await refreshCategories());
		} catch (cause) {
			editError = `书架已保存，但分类列表未刷新：${cause instanceof Error ? cause.message : String(cause)}`;
		}
	}

	async function removeCategory(category: Category) {
		const ok = confirm(
			`删除分类“${category.name}”？分类里的 ${category.count} 本书不会删除，只是不再属于这个分类。`
		);
		if (!ok) return;
		editError = null;
		try {
			await deleteCategory(category.id);
			setCategories(await refreshCategories().catch(() =>
				categoryList.filter((other) => other.id !== category.id)
			));
			// 正在按这个分类筛选时回到不筛选。悬停时可能已经预加载了删除前的数据，
			// 换完地址再让 load 重新跑一遍，分类列表和结果都以删除后的为准。
			if (data.category === category.id) await goto(categoryHref(category.id));
			clearLibraryCache();
			await refreshAll();
		} catch (cause) {
			editError = `没有删除：${cause instanceof ApiError ? cause.message : String(cause)}`;
		}
	}

	async function suggestPinned() {
		pinRequest?.abort();
		const prefix = newTag.trim();
		if (!prefix) {
			pinChoices = [];
			return;
		}
		pinRequest = new AbortController();
		try {
			pinChoices = await suggestTags(prefix, pinRequest.signal, 8);
		} catch (cause) {
			if (!(cause instanceof DOMException && cause.name === 'AbortError')) pinChoices = [];
		}
	}

	function pinTag(tag: string) {
		if (!pinnedTags.has(tag)) pinnedTags.toggle(tag);
		newTag = '';
		pinChoices = [];
	}

	// 选中后又取消收藏的标签也照样显示，免得筛选着却看不到、取消不了。
	let tagButtons = $derived([
		...pinnedTags.tags,
		...data.tags.filter((tag) => !pinnedTags.has(tag))
	]);

	// 早先的阅读状态和未打标签筛选没有按钮了，旧链接打开时在结果说明里写出来。
	let hiddenFilter = $derived(
		data.filter && data.filter !== 'new' ? filterLabel(data.filter) : undefined
	);

	// 分类按钮和抽屉共用。抽屉里新建分类或改了成员后重新取一次带本数的列表，
	// 按钮跟着变；换一次搜索又回到这一页加载的数据。
	let categoryList = $derived(data.categories);
	function setCategories(next: Category[]) {
		categoryList = next;
		updateCachedCategories(next);
	}

	// LRR 查重插件标记的疑似重复是待处理的问题，放在控制台里，不当书架显示。
	let shelves = $derived(categoryList.filter((category) => !category.duplicates));

	// 手机只在选项多时收起：当前条件和最前两个置顶分类不用展开就能点。
	const phone = new MediaQuery('(max-width: 599px)');
	let compactFacets = $derived(phone.current && shelves.length + tagButtons.length > 3);
	let mainShelves = $derived(
		compactFacets
			? shelves.filter((category, i) => category.id === data.category || (category.pinned && i < 2))
			: shelves
	);
	let moreShelves = $derived(
		compactFacets ? shelves.filter((category) => !mainShelves.includes(category)) : []
	);
	let mainTags = $derived(
		compactFacets ? tagButtons.filter((tag) => data.tags.includes(tag)) : tagButtons
	);
	let moreTags = $derived(compactFacets ? tagButtons.filter((tag) => !data.tags.includes(tag)) : []);
	let facetsExpanded = $state(false);
	snapshot({
		capture: () => facetsExpanded,
		restore: (expanded: boolean) => (facetsExpanded = expanded)
	});

	function toggleHideFinished() {
		prefs.hideFinished = !prefs.hideFinished;
		prefs.save();
		clearLibraryCache();
		refreshAll();
	}

	function splitTag(tag: string) {
		const colon = tag.indexOf(':');
		return colon < 0
			? { namespace: '', value: tag }
			: { namespace: tag.slice(0, colon), value: tag.slice(colon + 1) };
	}

	// 合并显示时，系列只占一张卡：点封面按系列续读规则直接开看，点标题进系列目录页。
	const seriesOf = (item: ArchiveItem) => (data.group ? item.series : null);
	const editionsOf = (item: ArchiveItem) => editionBadgeOf(item, data.groupEditions);

	function toggleSeries() {
		prefs.groupSeries = !prefs.groupSeries;
		prefs.save();
		clearLibraryCache();
		refreshAll();
	}

	function toggleEditions() {
		prefs.groupEditions = !prefs.groupEditions;
		prefs.save();
		clearLibraryCache();
		refreshAll();
	}

	let hasSeriesToggle = $derived(
		!selecting && (items.some((item) => item.series) || data.recent.some((item) => item.series))
	);
	let hasEditionsToggle = $derived(
		!selecting &&
			(items.some((item) => item.editions) ||
				data.recent.some((item) => item.editions) ||
				!prefs.groupEditions)
	);

	// 每页本数变了以后原来的页码对不上，回到第一页。已经在第一页时地址不变，要强制重新加载。
	function changePageSize(size: PageSize) {
		prefs.pageSize = size;
		prefs.save();
		clearLibraryCache();
		goto(pageHref(1), { refreshAll: true });
	}

	function toggleView() {
		closeTags();
		prefs.view = prefs.view === 'grid' ? 'list' : 'grid';
		prefs.save();
	}

	// 标签弹窗与详情抽屉的浅层历史统一由 ShallowPanelController 协调，避免快速开关时
	// 未等待 SvelteKit 3 异步 pushState 完成而留下孤立后退记录，或被 refreshAll 覆盖状态。
	type LibrarySheet = { kind: 'drawer'; id: number } | { kind: 'tags'; id: number };
	const sheetEquals = (a: LibrarySheet | null, b: LibrarySheet | null) =>
		a === b || (a !== null && b !== null && a.kind === b.kind && a.id === b.id);
	const readHistorySheet = (): LibrarySheet | null => {
		if (route.state.drawer !== undefined) return { kind: 'drawer', id: route.state.drawer };
		if (route.state.tags !== undefined) return { kind: 'tags', id: route.state.tags };
		return null;
	};
	const sheetCtrl = new ShallowPanelController<LibrarySheet>({
		equals: sheetEquals,
		toState: (value) =>
			!value ? {} : value.kind === 'drawer' ? { drawer: value.id } : { tags: value.id },
		preserveAcrossRefresh: true
	});

	// 标签弹窗：鼠标悬停时打开，移开后稍等再关，让鼠标能移进弹窗里点标签；
	// 触屏或键盘点底部标签行打开（窄屏是加进历史记录的底部面板，宽屏是贴着标签行的浮层）。
	const HOVER_DELAY = 350;
	let tagView = $state<{ item: ArchiveItem; anchor: DOMRect; sheet: boolean } | null>(null);
	let hoverTimer: ReturnType<typeof setTimeout> | undefined;
	let tagPointer = '';

	function openTags(item: ArchiveItem, target: HTMLElement, sheet: boolean) {
		clearTimeout(hoverTimer);
		if (sheet) {
			drawer = null;
			drawerActiveId = null;
			tagView = { item, anchor: target.getBoundingClientRect(), sheet: true };
			sheetCtrl.open({ kind: 'tags', id: item.id }, readHistorySheet);
		} else {
			tagView = { item, anchor: target.getBoundingClientRect(), sheet: false };
		}
	}

	function closeTags() {
		clearTimeout(hoverTimer);
		if (!tagView) return;
		const wasSheet = tagView.sheet;
		tagView = null;
		if (wasSheet) sheetCtrl.close(readHistorySheet);
	}

	function clickTags(event: MouseEvent, item: ArchiveItem) {
		const pointer = tagPointer;
		tagPointer = '';
		const target = event.currentTarget as HTMLElement;
		const sheet = window.innerWidth < 600;
		// 触屏或键盘再次点同一张卡的标签行时收起；鼠标因悬停已提前打开浮层，点击时不反手关掉。
		if (pointer !== 'mouse' && tagView?.item.id === item.id) {
			closeTags();
			return;
		}
		openTags(item, target, sheet);
	}

	function hoverIn(event: PointerEvent, item?: ArchiveItem) {
		if (event.pointerType !== 'mouse' || selecting || tagView?.sheet) return;
		clearTimeout(hoverTimer);
		const target = event.currentTarget as HTMLElement;
		if (item) hoverTimer = setTimeout(() => openTags(item, target, false), HOVER_DELAY);
	}

	function hoverOut(event: PointerEvent) {
		if (event.pointerType !== 'mouse' || tagView?.sheet) return;
		clearTimeout(hoverTimer);
		hoverTimer = setTimeout(() => (tagView = null), HOVER_DELAY);
	}

	// 点标题打开详情抽屉；鼠标悬停或点底部标签行打开标签浮层或底部面板。
	let drawer = $state.raw<ArchiveItem | null>(null);
	/** BookDrawer 当前实际预览的版本 ID（版本组内原地切换时可能不同于 drawer.id），供 watchReading 实时同步。 */
	let drawerActiveId = $state<number | null>(null);

	function applySheetState(next: LibrarySheet | null) {
		if (next?.kind === 'drawer') {
			const found = findBook(next.id);
			drawer = found;
			drawerActiveId = found?.id ?? null;
			tagView = null;
		} else if (next?.kind === 'tags') {
			drawer = null;
			drawerActiveId = null;
			const tagItem = findBook(next.id);
			tagView = tagItem ? { item: tagItem, anchor: new DOMRect(), sheet: true } : null;
		} else {
			drawer = null;
			drawerActiveId = null;
			if (tagView?.sheet) tagView = null;
		}
	}

	// 抽屉和标签面板里的标签链接会换一个搜索，留在原页面上的面板会挡住新结果；后退回到开着的
	// 那条记录时再找回那本书。
	afterNavigate(() => {
		const historySheet = readHistorySheet();
		sheetCtrl.resetFromNavigation(historySheet);
		clearTimeout(hoverTimer);
		if (historySheet) {
			applySheetState(historySheet);
		} else {
			drawer = null;
			drawerActiveId = null;
			tagView = null;
		}
	});

	beforeNavigate(() => sheetCtrl.noteNavigation());
	$effect(() => {
		const onPopState = () => sheetCtrl.noteNavigation();
		window.addEventListener('popstate', onPopState);
		return () => window.removeEventListener('popstate', onPopState);
	});

	// 列表刷新（例如批量改标签后的延迟刷新）时抽屉和标签弹窗保持开着，换成同一本书的新数据。
	$effect(() => {
		void items;
		void data.recent;
		untrack(() => {
			if (drawer) drawer = findBook(drawer.id) ?? drawer;
			if (tagView) {
				const updated = findBook(tagView.item.id);
				if (updated) tagView = { ...tagView, item: updated };
			}
		});
	});

	// 抽屉里的书可能来自列表，也可能来自最近阅读；前进后退回到抽屉开着的记录时按 ID 找回来。
	function findBook(id: number): ArchiveItem | null {
		return items.find((item) => item.id === id) ?? data.recent.find((item) => item.id === id) ?? null;
	}

	// 打开抽屉时加一条历史记录，手机的返回手势和浏览器的后退只关抽屉，不离开书库。
	// 如果已经开着窄屏底部标签面板，直接替换那条历史记录，免得和 history.back() 竞争。
	function openDrawer(item: ArchiveItem) {
		clearTimeout(hoverTimer);
		if (tagView?.sheet) {
			// 面板里的书名即将销毁，让抽屉记住原卡片的标签按钮，关闭后焦点才回得去。
			document.querySelector<HTMLButtonElement>(`.card[data-id="${item.id}"] .tags`)
				?.focus({ preventScroll: true });
		}
		tagView = null;
		drawer = item;
		drawerActiveId = item.id;
		sheetCtrl.open({ kind: 'drawer', id: item.id }, readHistorySheet);
	}

	function closeDrawer() {
		if (drawer === null) return;
		drawer = null;
		drawerActiveId = null;
		sheetCtrl.close(readHistorySheet);
	}

	async function handleDrawerEditionMutated(event: EditionMutationEvent) {
		clearLibraryCache();
		await refreshAll();
		if (event.kind === 'deleted' && drawer && drawer.id === event.deletedId) {
			if (event.nextId !== null) {
				const replacement = findBook(event.nextId);
				if (replacement) {
					drawer = replacement;
					drawerActiveId = replacement.id;
					sheetCtrl.replace({ kind: 'drawer', id: replacement.id }, readHistorySheet);
				} else {
					// Surviving edition is outside the current page/filter: re-anchor shallow state so
					// route.state.drawer never retains the deleted archive ID.
					drawerActiveId = event.nextId;
					sheetCtrl.replace({ kind: 'drawer', id: event.nextId }, readHistorySheet);
				}
			} else {
				closeDrawer();
			}
		}
	}

	// 抽屉和窄屏底部标签面板跟着历史记录走：后退弹掉那条记录时关上，前进回来时在当前列表里找回那本再打开。
	$effect(() => {
		const drawerId = route.state.drawer;
		const tagsId = route.state.tags;
		const historySheet: LibrarySheet | null =
			drawerId !== undefined
				? { kind: 'drawer', id: drawerId }
				: tagsId !== undefined
					? { kind: 'tags', id: tagsId }
					: null;
		untrack(() => {
			const before = sheetCtrl.current;
			sheetCtrl.syncFromHistory(historySheet, route.url.pathname === '/');
			const after = sheetCtrl.current;
			if (!sheetEquals(before, after)) applySheetState(after);
		});
	});
</script>

<header>
	{#if serverList}
		<a class="brand" href={serverList} title="切换服务器">{data.libraryName}</a>
	{:else}
		<a class="brand" href="/" data-sveltekit-preload-data="off" onclick={() => (query = '')}>{data.libraryName}</a>
	{/if}
	<form class="search" onsubmit={submit} role="search">
		<Icon name="search" size={16} />
		<input
			type="search"
			bind:value={query}
			oninput={onInput}
			onkeydown={onKeydown}
			onblur={closeSuggestions}
			placeholder="标题或标签，如 artist:名字，-排除"
			enterkeyhint="search"
			autocapitalize="off"
			autocomplete="off"
			spellcheck="false"
			role="combobox"
			aria-autocomplete="list"
			aria-controls="tag-suggestions"
			aria-expanded={suggestions.length > 0}
			aria-activedescendant={active >= 0 ? `suggestion-${active}` : undefined}
		/>
		{#if suggestions.length > 0}
			<ul id="tag-suggestions" class="suggestions popover-box" role="listbox">
				{#each suggestions as suggestion, index (suggestion.tag)}
					{@const tag = splitTag(suggestion.tag)}
					<!-- 按下时阻止默认动作，输入框不失焦，列表不会先关掉；松开后的 click 才选中。
					     原来在 pointerdown 里就选中并关掉列表，手机上随后的 click 会落到列表下面的元素上。 -->
					<!-- 键盘在输入框里用上下键和回车选，见 onKeydown。 -->
					<!-- svelte-ignore a11y_click_events_have_key_events -->
					<li
						id="suggestion-{index}"
						class="wrap-any"
						role="option"
						aria-selected={index === active}
						class:active={index === active}
						onpointerdown={(event) => event.preventDefault()}
						onmousedown={(event) => event.preventDefault()}
						onclick={() => pick(suggestion.tag)}
					>
						<span>
							{#if tag.namespace}<span class="ns {namespaceClass(tag.namespace)}"
									>{tag.namespace}:</span
								>{/if}{tag.value}
						</span>
						<span class="count tabular">{suggestion.count}</span>
					</li>
				{/each}
			</ul>
		{/if}
	</form>
	<a class="icon-button admin-link" href="/admin" aria-label="控制台" title="控制台">
		<Icon name="settings" size={18} />
	</a>
</header>

<div class="page">

{#snippet facetOptions(categories: Category[], tags: string[])}
	{#each categories as category (category.id)}
		<span class="item">
			<a
				href={categoryHref(category.id)}
				aria-current={data.category === category.id ? 'true' : undefined}
				title={category.dynamic ? '动态分类' : undefined}
			>
				{#if category.bookmark}<Icon name="bookmark" size={13} filled />{/if}
				<span>{category.name}</span>
				<span class="count tabular">{category.count}</span>
			</a>
			{#if editing}
				<button class="remove" aria-label="删除分类 {category.name}" onclick={() => removeCategory(category)}
					><Icon name="close" size={14} /></button
				>
			{/if}
		</span>
	{/each}
	{#each tags as tag (tag)}
		<span class="item">
			<a
				class={namespaceClass(splitTag(tag).namespace)}
				href={tagHref(tag)}
				aria-current={data.tags.includes(tag) ? 'true' : undefined}
				title="收藏的标签，可以同时选几个"
			>
				<Icon name="tag" size={13} />
				<span>{tag}</span>
			</a>
			{#if editing && pinnedTags.has(tag)}
				<button
					class="remove"
					aria-label="取消收藏标签 {tag}"
					disabled={pinnedTags.isPending(tag)}
					onclick={() => pinnedTags.toggle(tag)}><Icon name="close" size={14} /></button
				>
			{/if}
		</span>
	{/each}
{/snippet}

<nav class="facets" data-sveltekit-preload-data="off" aria-label="筛选和分类">
	<div class="facet-flow">
		<a href={filterHref('new')} aria-current={data.filter === 'new' ? 'true' : undefined}>
			<span class="dot" aria-hidden="true"></span>
			<span>新书</span>
			{#if data.newCount !== null}<span class="count tabular">{data.newCount}</span>{/if}
		</a>
		{@render facetOptions(mainShelves, mainTags)}
	</div>
	<span class="end">
		<button
			class="icon-facet"
			aria-pressed={editing}
			aria-label="编辑"
			title="删除分类、管理收藏的标签"
			onclick={() => (editing = !editing)}
		>
			<Icon name="edit" size={14} />
		</button>
		<button aria-pressed={prefs.hideFinished} onclick={toggleHideFinished}>隐藏读完的</button>
	</span>
	{#if moreShelves.length || moreTags.length}
		<button
			class="facet-toggle"
			aria-expanded={facetsExpanded}
			aria-controls="more-facets"
			onclick={() => (facetsExpanded = !facetsExpanded)}
		>
			{facetsExpanded ? '收起筛选' : '全部筛选'}
			<span class="count tabular">{shelves.length + tagButtons.length}</span>
			<Icon name="chevron-right" size={13} />
		</button>
		<div class="more-facets" id="more-facets" hidden={!facetsExpanded}>
			{#if facetsExpanded}{@render facetOptions(moreShelves, moreTags)}{/if}
		</div>
	{/if}
</nav>
{#if editing}
	<!-- 输入时提示书库里已有的标签，选中就收藏，不用先打开一本书。 -->
	<form class="add-tag" onsubmit={(event) => event.preventDefault()}>
		<input
			class="input-box"
			bind:value={newTag}
			oninput={suggestPinned}
			placeholder="收藏标签…"
			aria-label="收藏标签"
			autocapitalize="off"
			autocomplete="off"
			spellcheck="false"
		/>
		{#if pinChoices.length > 0}
			<ul class="suggestions popover-box">
				{#each pinChoices as choice (choice.tag)}
					<li>
						<button class="btn-reset" type="button" onclick={() => pinTag(choice.tag)}>
							<span class={namespaceClass(splitTag(choice.tag).namespace)}>{choice.tag}</span>
							<span class="count tabular">{choice.count}</span>
						</button>
					</li>
				{/each}
			</ul>
		{/if}
	</form>
{/if}

{#if data.queryError}
	<p class="status error" role="alert">{data.queryError}</p>
{:else if data.result && (hiddenFilter || data.result.degraded)}
	<p class="status">
		{#if hiddenFilter && data.filter}
			<a class="link dismiss" data-sveltekit-preload-data="off" href={filterHref(data.filter)} aria-label="取消筛选：{hiddenFilter}"
				>筛选：{hiddenFilter} <Icon name="close" size={14} /></a
			>
		{/if}
		{#if data.result.degraded}<span>部分通配符还不支持，结果可能偏多</span>{/if}
	</p>
{/if}
{#if randomError}
	<p class="status error" role="alert">{randomError}</p>
{/if}
{#if editError || pinnedTags.error}
	<p class="status error" role="alert">{editError ?? `收藏标签没有保存：${pinnedTags.error}`}</p>
{/if}

{#if data.recent.length > 0}
	<RecentRow
		items={data.recent}
		grouped={data.recentGroup === 'series'}
		editionsGrouped={data.recentGroupEditions}
		ondetail={openDrawer}
	/>
{/if}

{#if batchMessage}
	<p class="status" role="status">{batchMessage}</p>
{/if}

<div class="results-toolbar">
	<div class="result-heading">
		<h1>
			{data.q ? '搜索结果' : '书库'}
			{#if displayTotal !== null}<span class="total tabular">{displayTotal} 本</span>{/if}
		</h1>
		{#if data.q.trim() && data.result && data.result.total > 0 && query === data.q}
			{#key data.q}<SaveSearch expression={data.q} oncreated={reloadShelves} />{/key}
		{/if}
		<!-- 批量操作时始终展开全部归档，不能切回合并。 -->
		{#if data.result && (hasSeriesToggle || hasEditionsToggle)}
			<div class="merge-toggles">
				{#if hasSeriesToggle}
					<button
						type="button"
						class="merge-btn"
						aria-label={data.group ? '系列已合并，展开全部' : '按系列合并'}
						onclick={toggleSeries}
					>
						<span class="label-full">{data.group ? '系列已合并，展开全部' : '按系列合并'}</span>
						<span class="label-short" aria-hidden="true">{data.group ? '展开系列' : '合并系列'}</span>
					</button>
				{/if}
				{#if hasEditionsToggle}
					<button
						type="button"
						class="merge-btn"
						aria-label={data.groupEditions ? '版本已合并，展开全部' : '按版本合并'}
						onclick={toggleEditions}
					>
						<span class="label-full">{data.groupEditions ? '版本已合并，展开全部' : '按版本合并'}</span>
						<span class="label-short" aria-hidden="true">{data.groupEditions ? '展开版本' : '合并版本'}</span>
					</button>
				{/if}
			</div>
		{/if}
	</div>
	<div class="controls">
		<select
			class="select-field"
			value={data.sort}
			onchange={(event) => navigate(data.q, event.currentTarget.value as Sort)}
			aria-label="排序"
		>
			{#each SORTS as [value, label] (value)}
				<option {value}>{label}</option>
			{/each}
			{#if !SORTS.some(([value]) => value === data.sort)}
				<option value={data.sort}>{data.sort}</option>
			{/if}
		</select>
		<button
			class="icon-button"
			onclick={flipOrder}
			aria-label={order === 'asc' ? '当前从小到大，改成从大到小' : '当前从大到小，改成从小到大'}
			title={order === 'asc' ? '从小到大' : '从大到小'}
		>
			<Icon name={order === 'asc' ? 'arrow-up' : 'arrow-down'} size={18} />
		</button>
		<button
			class="icon-button"
			onclick={openRandom}
			disabled={picking}
			aria-label="随机一本"
			title="随机一本"
		>
			<Icon name="shuffle" size={18} />
		</button>
		<button
			class="icon-button"
			class:on={selecting}
			onclick={() => (selecting ? endBatch(null) : startBatch())}
			disabled={startingBatch}
			aria-pressed={selecting}
			aria-label="批量操作"
			title="批量操作"
		>
			<Icon name="check-square" size={18} />
		</button>
		<button
			class="icon-button"
			onclick={toggleView}
			aria-label={prefs.view === 'grid' ? '列表视图' : '封面视图'}
			title={prefs.view === 'grid' ? '列表视图' : '封面视图'}
		>
			<Icon name={prefs.view === 'grid' ? 'list' : 'grid'} size={18} />
		</button>
	</div>
</div>

<div data-sveltekit-preload-data="off"><Pager page={data.page} {pages} href={pageHref} /></div>

{#if data.queryError}
	<main class="empty" aria-busy={loadingLibrary}>
		<p class="empty-copy wrap-any">
			{#if data.q.trim()}
				搜索条件「{data.q}」有误，无法显示结果
			{:else}
				当前筛选条件无效
			{/if}
		</p>
		{#if data.q.trim() || hasUrlFilters || prefs.hideFinished}
			<div class="empty-actions" data-sveltekit-preload-data="off">
				{#if data.q.trim()}
					<a class="btn sm" href={hrefWith({ q: '', page: 1 })} onclick={() => (query = '')}>清除搜索</a>
				{/if}
				{#if hasUrlFilters}
					<a class="btn sm" href={hrefWith({ category: null, filter: null, tags: [], page: 1 })}>取消筛选</a>
				{/if}
				{#if prefs.hideFinished}
					<button type="button" class="btn sm" onclick={toggleHideFinished}>显示读完的</button>
				{/if}
			</div>
		{/if}
	</main>
{:else if emptyPageOne}
	<main class="empty" aria-busy={loadingLibrary}>
		<p class="empty-copy wrap-any">
			{#if data.q.trim()}
				没有找到符合「{data.q}」的书
			{:else if hasUrlFilters || prefs.hideFinished}
				当前筛选下没有书
			{:else}
				书库里还没有书
			{/if}
		</p>
		{#if data.q.trim() || hasUrlFilters || prefs.hideFinished}
			<div class="empty-actions" data-sveltekit-preload-data="off">
				{#if data.q.trim()}
					<a class="btn sm" href={hrefWith({ q: '', page: 1 })} onclick={() => (query = '')}>清除搜索</a>
				{/if}
				{#if hasUrlFilters}
					<a class="btn sm" href={hrefWith({ category: null, filter: null, tags: [], page: 1 })}>取消筛选</a>
				{/if}
				{#if prefs.hideFinished}
					<button type="button" class="btn sm" onclick={toggleHideFinished}>显示读完的</button>
				{/if}
			</div>
		{/if}
	</main>
{:else if prefs.view === 'grid'}
	<main class="grid" class:selecting aria-busy={loadingLibrary} onclickcapture={pickCard}>
		{#each items as item, index (item.id)}
			{@const series = seriesOf(item)}
			{@const editions = series ? null : editionsOf(item)}
			{@const readTarget = editionReadTarget(item, series, editions)}
			{@const progress = effectiveProgress(readTarget.id, readTarget.progress, readTarget.page_count)}
			{@const itemProgress =
				readTarget.id === item.id
					? progress
					: effectiveProgress(item.id, item.progress, item.page_count)}
			{@const resumeProgress = series && item.resume
				? effectiveProgress(item.resume.id, item.resume.progress, item.resume.page_count)
				: null}
			{@const isPicked = selecting && (selectAll || selected.has(item.id))}
			<div class="card" data-id={item.id} class:picked={isPicked}>
				{#if series}
					<a class="title clamp-2" href="/s/{series.id}" title={series.name} lang={titleLang(series.name)}>{series.name}</a>
				{:else}
					<button class="btn-reset title clamp-2" onclick={() => openDrawer(item)} title={item.title} lang={titleLang(item.title)}>{item.title}</button>
				{/if}
				<a
					class="cover cover-box outlined"
					class:stack={series}
					class:is-active={drawer?.id === item.id ||
						(editions !== null && drawer?.editions?.group_id === editions.group_id)}
					aria-label="阅读 {series ? series.name : item.title}"
					data-sveltekit-preload-data="off"
					href="/a/{readTarget.id}/read">
					<img src={item.cover_url} alt="" loading="lazy" />
					{#if item.is_new && !itemProgress && !progress && !resumeProgress}<span class="badge-cover badge new">新</span>{/if}
					{#if !selecting && !series && progress?.finished}<FinishedBadge compact />{/if}
					{#if selecting}
						<span class="pick-mark" aria-hidden="true">
							{#if isPicked}<Icon name="check" size={13} />{/if}
						</span>
					{:else if !series && editions}
						<span class="badge-cover badge editions">{editions.count} 版</span>
					{/if}
					<span class="badge-cover badge pages">{series ? formatSeriesCount(series.volumes, series.unit) : `${item.page_count}P`}</span>
					{#if !series && progress && readTarget.page_count > 0}
						<div
							class="cover-progress"
							style:width="{((progress.page + 1) / readTarget.page_count) * 100}%"
						></div>
					{/if}
				</a>
				{#if item.tags.length > 0}
					<button
						class="btn-reset tags"
						aria-label="查看全部标签"
						aria-expanded={tagView?.item.id === item.id}
						onpointerdown={(event) => (tagPointer = event.pointerType)}
						onclick={(event) => clickTags(event, item)}
						onpointerenter={(event) => hoverIn(event, item)}
						onpointerleave={hoverOut}
					>
						<!-- 首屏立即着色，后面的卡先用一份完整文本排版。 -->
						<TagLine groups={item.tags} eager={index < 20} />
					</button>
				{/if}
			</div>
		{/each}
	</main>
{:else}
	<main class="list" class:selecting aria-busy={loadingLibrary} onclickcapture={pickCard}>
		<!-- 电脑上是一张表：封面、标题和作者、几个标签、页数、加入时间、进度、书签。 -->
		<div class="list-head" aria-hidden="true">
			<span></span><span>标题</span><span>标签</span><span class="num">页数</span><span
				>加入时间</span
			><span>进度</span><span></span>
		</div>
		{#each items as item (item.id)}
			{@const series = seriesOf(item)}
			{@const editions = series ? null : editionsOf(item)}
			{@const readTarget = editionReadTarget(item, series, editions)}
			{@const readHref = `/a/${readTarget.id}/read`}
			{@const progress = effectiveProgress(readTarget.id, readTarget.progress, readTarget.page_count)}
			{@const read = progress ? progress.page + 1 : 0}
			{@const author = byline(item.tags)}
			{@const isPicked = selecting && (selectAll || selected.has(item.id))}
			<article class="row" data-id={item.id} class:picked={isPicked}>
				<a class="thumb cover-box" data-sveltekit-preload-data="off" href={readHref} aria-label="阅读 {series?.name ?? item.title}">
					<img src={item.cover_url} alt="" loading="lazy" />
				</a>
				<div class="main">
					<div class="title-row">
						{#if series}
							<a class="title trunc" href="/s/{series.id}" lang={titleLang(series.name)}>{series.name}</a>
						{:else}
							<button class="btn-reset title trunc" onclick={() => openDrawer(item)} lang={titleLang(item.title)}>{item.title}</button>
						{/if}
						{#if editions}<span class="badge-inline accent edition-pill">{editions.count} 版</span>{/if}
					</div>
					{#if author}<span class="byline trunc">{author}</span>{/if}
				</div>
				<div class="chips">
					{#each rowTags(item.tags, 4) as tag, index (index)}
						<span class="chip chip-pill trunc {namespaceClass(tag.namespace)}">{tag.text}</span>
					{/each}
				</div>
				<span class="pages tabular">{series ? formatSeriesCount(series.volumes, series.unit) : `${item.page_count} 页`}</span>
				<span class="added tabular">{formatDate(item.date_added)}</span>
				<span class="reading tabular">
					{#if !series}
						{#if read > 0}
							<span class="track" aria-hidden="true"
								><span
									style:width="{readTarget.page_count ? Math.min(100, (read / readTarget.page_count) * 100) : 0}%"
								></span></span
							>
							<span class="read-label">
								{#if progress?.finished}<span class="done"><Icon name="check" size={12} />读完</span>{/if}
								{#if !progress?.finished || read < readTarget.page_count}<span>{read} / {readTarget.page_count}</span>{/if}
							</span>
						{:else}
							<span class="read-label solo" class:fresh={item.is_new}>{item.is_new ? '新' : '没读过'}</span>
						{/if}
					{/if}
				</span>
				<span class="mark">
					{#if !series}
						<BookmarkButton
							archive={item.id}
							members={item.categories}
							bind:categories={() => categoryList, setCategories}
							bar
						/>
					{/if}
				</span>
			</article>
		{/each}
	</main>
{/if}
</div>

{#if drawer}
	<BookDrawer
		item={drawer}
		fetchedAt={data.fetchedAt}
		bind:categories={() => categoryList, setCategories}
		onclose={closeDrawer}
		oneditionmutated={handleDrawerEditionMutated}
		onactivechange={(id) => (drawerActiveId = id)}
	/>
{/if}

{#if tagView}
	{@const view = tagView}
	<TagPopover
		item={view.item}
		series={seriesOf(view.item)}
		anchor={view.anchor}
		sheet={view.sheet}
		onclose={closeTags}
		ondetail={() => openDrawer(view.item)}
		onpointerenter={(event) => hoverIn(event)}
		onpointerleave={hoverOut}
	/>
{/if}

<svelte:window
	onkeydown={(event) => {
		if (event.key !== 'Escape') return;
		if (tagView) closeTags();
		else closeDrawer();
	}}
	onscroll={() => tagView && !tagView.sheet && closeTags()}
	onpointerdown={(event) => {
		// 点在浮层和标签行以外的地方时关闭；底部面板由遮罩处理。
		const target = event.target as Element;
		if (tagView && !tagView.sheet && !target.closest('.popover, .tags')) closeTags();
	}}
/>

<div data-sveltekit-preload-data="off"><Pager page={data.page} {pages} href={pageHref} /></div>
{#if data.result && data.result.total > PAGE_SIZES[0]}
	<p class="page-size">
		<label>
			每页数量
			<select
				class="select-field"
				value={data.pageSize}
				onchange={(event) => changePageSize(Number(event.currentTarget.value) as PageSize)}
			>
				{#each PAGE_SIZES as size (size)}
					<option value={size}>{size} 本</option>
				{/each}
			</select>
		</label>
	</p>
{/if}
{#if items.length === 0 && data.result && data.page > 1}
	<p class="footer">这一页没有书了，<a data-sveltekit-preload-data="off" href={pageHref(1)}>回到第一页</a></p>
{/if}

{#if selecting}
	<!-- 底部操作栏盖住的高度，让最后一排书也能点到。 -->
	<div style:height="{batchHeight}px" aria-hidden="true"></div>
	<BatchBar
		selection={selectAll
			? { search: { q: data.q, category: data.category, filters: data.filters, tags: data.tags } }
			: { ids: [...selected] }}
		count={selectAll ? (data.result?.total ?? 0) : selected.size}
		total={data.result?.total ?? 0}
		bind:all={selectAll}
		bind:height={batchHeight}
		categories={categoryList}
		ondone={endBatch}
		oncancel={() => endBatch(null)}
	/>
{/if}

<style>
	header {
		position: sticky;
		top: 0;
		z-index: 2;
		display: flex;
		flex-wrap: nowrap;
		align-items: center;
		gap: 0.5rem 0.75rem;
		padding: 0.6rem 1rem;
		padding-top: max(0.6rem, env(safe-area-inset-top));
		background: var(--bg);
		border-bottom: 1px solid var(--border);
	}

	/* 电脑上书库内容居中，宽度是窗口的 90%，和 LRR 默认的 Modern 主题一样不设上限；
	   顶栏的背景占满宽，里面的内容和下面对齐。 */
	@media (min-width: 1024px) {
		.page {
			max-width: 90%;
			margin: 0 auto;
		}

		header {
			padding-inline: calc(5% + 1.25rem);
		}
	}

	.brand {
		flex: none;
		font-family: var(--font-serif);
		font-weight: 700;
		font-size: var(--fs-lg);
		letter-spacing: 0.02em;
		text-decoration: none;
		white-space: nowrap;
	}

	.search {
		position: relative;
		flex: 1 1 0;
		display: flex;
		align-items: center;
		gap: 0.4rem;
		min-width: 0;
		max-width: 44rem;
		height: 2.25rem;
		padding: 0 0.7rem;
		border: 1px solid var(--border);
		border-radius: var(--r-sm);
		background: var(--surface);
		color: var(--muted);
	}

	.search:focus-within {
		border-color: var(--accent);
		box-shadow: 0 0 0 1px var(--accent);
	}

	.search input {
		flex: 1;
		min-width: 0;
		border: none;
		outline: none;
		background: transparent;
		color: var(--fg);
	}

	.search input:focus-visible {
		outline: none;
	}

	.admin-link {
		flex: none;
		margin-left: auto;
	}

	/* 360px 以上手机保持单行顶栏以释放首屏，359px 以下极窄屏折回两行避免挤压搜索框。 */
	@media (max-width: 599px) {
		header {
			gap: 0.5rem;
			padding: 0.5rem 0.75rem;
			padding-top: max(0.5rem, env(safe-area-inset-top));
		}

		.brand {
			flex: 0 1 auto;
			max-width: 5.5em;
			overflow: hidden;
			text-overflow: ellipsis;
			font-size: 1rem;
		}

		.search {
			max-width: none;
			padding: 0 0.55rem;
		}

		.admin-link {
			margin-left: 0;
		}
	}

	@media (max-width: 359px) {
		header {
			flex-wrap: wrap;
			gap: 0.45rem 0.5rem;
		}

		.brand {
			max-width: calc(100% - 3rem);
		}

		.admin-link {
			margin-left: auto;
		}

		.search {
			order: 3;
			flex: 1 0 100%;
		}
	}

	.results-toolbar {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 0.55rem 0.75rem;
		margin: 0.85rem 1rem 0;
	}

	@media (min-width: 1024px) {
		.results-toolbar {
			margin: 1rem 1.25rem 0;
		}
	}

	.results-toolbar h1 {
		display: inline-flex;
		align-items: baseline;
		gap: 0.45rem;
		margin: 0;
		font-size: var(--fs-md);
		font-weight: 600;
	}

	.results-toolbar h1 .total {
		color: var(--muted);
		font-size: var(--fs-xs);
		font-weight: 400;
		white-space: nowrap;
	}

	.result-heading {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.4rem 0.65rem;
		min-width: 0;
	}

	.merge-toggles {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.25rem 0.35rem;
	}

	.merge-btn {
		padding: 0.2rem 0.45rem;
		border: 1px solid transparent;
		border-radius: var(--r-sm);
		background: transparent;
		color: var(--muted);
		font-size: var(--fs-xs);
		line-height: 1.35;
		cursor: pointer;
		transition:
			background-color 120ms ease,
			border-color 120ms ease,
			color 120ms ease;
	}

	.merge-btn .label-short {
		display: none;
	}

	@media (max-width: 599px) {
		.merge-btn .label-full {
			display: none;
		}

		.merge-btn .label-short {
			display: inline;
		}
	}

	@media (hover: hover) {
		.merge-btn:hover {
			border-color: var(--border);
			background: var(--surface);
			color: var(--fg);
		}
	}

	@media (pointer: coarse) {
		.merge-btn {
			min-height: 2rem;
			padding: 0.25rem 0.5rem;
		}
	}

	.controls {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.5rem;
	}

	.controls .select-field {
		max-width: 100%;
	}

	.suggestions {
		position: absolute;
		top: calc(100% + 4px);
		left: 0;
		right: 0;
		z-index: 3;
		margin: 0;
		padding: 0.25rem 0;
		list-style: none;
		color: var(--fg);
	}

	.suggestions li {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 0.75rem;
		padding: 0.35rem 0.7rem;
		cursor: pointer;
	}

	@media (pointer: coarse) {
		.suggestions li {
			min-height: 2.5rem;
			padding: 0.5rem 0.75rem;
		}
	}

	.suggestions li.active,
	.suggestions li:hover {
		background: var(--chip);
	}

	.suggestions .ns:not([class*='ns-']) {
		color: var(--muted);
	}

	.count {
		flex: none;
		color: var(--muted);
		font-size: var(--fs-xs);
	}

	/* 放不下时换行。手机上原来是一排横向滑动，最右边的“编辑”和“隐藏读完的”要滑到头才看得见。 */
	.facets {
		display: flex;
		flex-wrap: wrap;
		gap: 0.4rem 0.35rem;
		margin: 0.5rem 0 0;
		padding: 0 1rem 0.2rem;
	}

	.facets a,
	.facets button {
		flex: none;
		display: inline-flex;
		align-items: center;
		gap: 0.35rem;
		padding: 0.15rem 0.55rem;
		border: 1px solid var(--chip-border);
		border-radius: var(--r-sm);
		background: var(--chip);
		color: inherit;
		font: inherit;
		font-size: var(--fs-xs);
		text-decoration: none;
		cursor: pointer;
		transition:
			background-color 120ms ease,
			border-color 120ms ease,
			color 120ms ease;
	}

	.facets .icon-facet {
		justify-content: center;
		min-width: 2rem;
		padding: 0.15rem 0.45rem;
	}

	@media (hover: hover) {
		.facets a:hover,
		.facets button:hover {
			color: var(--link);
		}
	}

	.facets a[aria-current='true'] {
		background: var(--fg);
		border-color: var(--fg);
		color: var(--bg);
	}

	.facets button[aria-pressed='true'] {
		background: var(--accent);
		border-color: var(--accent);
		color: var(--on-accent);
		font-weight: 600;
	}

	@media (hover: hover) {
		.facets button[aria-pressed='true']:hover {
			background: color-mix(in srgb, var(--accent) 88%, var(--fg));
			border-color: color-mix(in srgb, var(--accent) 88%, var(--fg));
			color: var(--on-accent);
		}
	}

	.facets a[aria-current='true'] .count {
		color: inherit;
		opacity: 0.8;
	}

	/* 编辑时分类和收藏的标签后面跟一个关闭图标。 */
	.facets .item {
		display: inline-flex;
		flex: 0 1 auto;
		align-items: center;
		gap: 0.15rem;
		min-width: 0;
		max-width: 100%;
	}

	/* 很长的分类名或标签不撑出屏幕：按钮最宽到一行，名字截断成省略号。 */
	.facets .item a {
		flex: 0 1 auto;
		min-width: 0;
	}

	.facets .item a > span:not(.count) {
		overflow: hidden;
		white-space: nowrap;
		text-overflow: ellipsis;
	}

	.facets .remove {
		justify-content: center;
		min-width: 1.75rem;
		min-height: 1.75rem;
		padding: 0 0.35rem;
		border-color: transparent;
		background: transparent;
		color: var(--muted);
		line-height: 1;
	}

	@media (pointer: coarse) {
		.facets .remove {
			min-width: 2rem;
			min-height: 2rem;
		}
	}

	@media (hover: hover) {
		.facets .remove:hover {
			color: var(--danger);
		}
	}

	.add-tag {
		position: relative;
		width: min(20rem, calc(100% - 2rem));
		margin: 0.4rem 1rem 0;
	}

	.add-tag input {
		height: 2rem;
		padding: 0 0.6rem;
		background: var(--surface);
		color: var(--fg);
	}

	.add-tag .suggestions button {
		display: flex;
		justify-content: space-between;
		gap: 0.75rem;
		width: 100%;
		padding: 0.35rem 0.7rem;
		text-align: left;
	}

	.add-tag .suggestions button:hover {
		background: var(--surface);
	}

	@media (min-width: 1024px) {
		.add-tag {
			margin: 0.4rem 1.25rem 0;
		}
	}

	/* “新书”的图标，和卡片上“新”角标同色。 */
	.facets .dot {
		width: 0.5rem;
		height: 0.5rem;
		border-radius: var(--r-pill);
		background: var(--new);
	}

	.facets .end {
		display: inline-flex;
		flex: none;
		align-items: center;
		gap: 0.4rem;
		margin-left: auto;
		padding-left: 0.4rem;
	}

	.more-facets:not([hidden]) {
		display: flex;
		flex: 1 1 100%;
		flex-wrap: wrap;
		gap: inherit;
		padding-top: 0.4rem;
		border-top: 1px solid var(--border);
	}

	.facet-toggle :global(svg) {
		transform: rotate(90deg);
	}

	.facet-toggle[aria-expanded='true'] :global(svg) {
		transform: rotate(-90deg);
	}

	@media (min-width: 600px) {
		.facets {
			display: grid;
			grid-template-columns: minmax(0, 1fr) auto;
			align-items: start;
			column-gap: 0.75rem;
		}

		.facet-flow {
			display: flex;
			flex-wrap: wrap;
			align-items: center;
			gap: 0.4rem 0.35rem;
			min-width: 0;
		}

		.facets .end {
			margin-left: 0;
			padding-left: 0;
		}
	}

	@media (max-width: 599px) {
		.facet-flow,
		.facets .end {
			display: contents;
		}

		.facets a,
		.facets button {
			min-height: 2rem;
		}

		.facets a[aria-current='true']::before {
			content: '✓';
		}
	}

	@media (min-width: 1024px) {
		.facets {
			margin: 0.5rem 0 0;
			padding: 0 1.25rem 0.2rem;
		}
	}

	.status {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.25rem 0.5rem;
		margin: 0.6rem 1rem 0;
		font-size: var(--fs-sm);
		color: var(--muted);
	}

	@media (min-width: 1024px) {
		.status {
			margin-inline: 1.25rem;
		}
	}

	.status.error {
		padding: 0.45rem 0.7rem;
		border: 1px solid color-mix(in srgb, var(--danger) 40%, var(--border));
		border-radius: var(--r-sm);
		background: color-mix(in srgb, var(--danger) 10%, transparent);
		color: var(--danger);
	}

	.status .link {
		color: var(--link);
	}

	.status .dismiss {
		display: inline-flex;
		align-items: center;
		gap: 0.2rem;
		text-decoration: none;
	}

	.empty {
		display: grid;
		justify-items: center;
		gap: 0.9rem;
		margin: 2rem 1rem 3rem;
		padding: 2.5rem 1.25rem;
		border: 1px solid var(--border);
		border-radius: var(--r-md);
		background: var(--surface);
		text-align: center;
	}

	@media (min-width: 1024px) {
		.empty {
			margin-inline: 1.25rem;
		}
	}

	.empty-copy {
		margin: 0;
		color: var(--muted);
		font-size: var(--fs-md);
	}

	.empty-actions {
		display: flex;
		flex-wrap: wrap;
		justify-content: center;
		gap: 0.5rem;
	}

	.empty-actions .btn {
		background: var(--bg);
	}

	.grid {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(155px, 1fr));
		gap: 0.6rem;
		padding: 0.75rem;
	}

	@media (max-width: 359px) {
		.grid {
			grid-template-columns: repeat(2, minmax(0, 1fr));
			gap: 0.45rem;
			padding: 0.5rem;
		}
	}

	/* 内容宽度是窗口的 90%（见 .page），一排的本数随窗口变：1280 宽 5 本，1920 宽 7 本，2560 宽 10 本。 */
	@media (min-width: 1024px) {
		.grid {
			grid-template-columns: repeat(auto-fill, minmax(200px, 1fr));
			gap: 1rem;
			padding: 1.25rem;
		}
	}

	.card {
		display: flex;
		flex-direction: column;
		gap: 0.4rem;
		min-width: 0;
		padding: 0.45rem 0.45rem 0.55rem;
		border: 1px solid transparent;
		border-radius: var(--r-md);
		background: var(--surface);
		text-decoration: none;
		transition: border-color 120ms ease;
	}

	@media (hover: hover) {
		.card:hover {
			border-color: color-mix(in srgb, var(--accent) 45%, var(--border));
		}

		.card .cover:hover img {
			filter: brightness(1.06);
		}

		button.title:hover,
		a.title:hover {
			color: var(--link);
		}
	}

	.card .title {
		text-decoration: none;
		min-height: 2.5em;
		font-size: var(--fs-sm);
		font-weight: 600;
		line-height: 1.25;
		text-align: center;
		overflow-wrap: anywhere;
	}

	.cover {
		aspect-ratio: 5 / 7;
	}

	.tags {
		flex: 1;
		display: flex;
		align-items: flex-start;
		-webkit-tap-highlight-color: transparent;
		text-align: left;
	}

	.tags:hover :global(.tagline),
	.tags:active :global(.tagline) {
		color: var(--fg);
	}

	@media (pointer: coarse) {
		.tags {
			min-height: 2rem;
			margin-bottom: -0.4rem;
			padding-bottom: 0.4rem;
		}
	}

	.cover img {
		height: 100%;
	}

	/* 系列卡的封面后面错开两层，看起来是一叠书，且保持与单本封面齐平不缩边。 */
	.cover.stack {
		overflow: visible;
		box-shadow:
			2px -2px 0 0 var(--surface),
			2px -2px 0 1px var(--chip-border),
			4px -4px 0 0 var(--surface),
			4px -4px 0 1px var(--chip-border);
	}

	.cover.stack img {
		border-radius: var(--r-sm);
	}

	.badge.new {
		top: 0.3rem;
		left: 0.3rem;
	}

	.badge.editions {
		top: 0.3rem;
		right: 0.3rem;
	}

	.badge.pages {
		right: 0.3rem;
		bottom: 0.45rem;
	}

	.pick-mark {
		position: absolute;
		top: 0.35rem;
		right: 0.35rem;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		width: 1.4rem;
		height: 1.4rem;
		border: 2px solid #ffffff;
		border-radius: var(--r-pill);
		background: rgb(0 0 0 / 0.45);
		color: var(--on-accent);
		box-shadow: 0 0 0 1px rgb(0 0 0 / 0.25);
	}

	.card.picked .pick-mark {
		border-color: var(--accent);
		background: var(--accent);
	}

	.selecting .card,
	.selecting .row {
		cursor: pointer;
	}

	.selecting .card:not(.picked) .cover img,
	.selecting .row:not(.picked) .thumb img {
		opacity: 0.72;
	}

	.list {
		display: flex;
		flex-direction: column;
		margin: 0.75rem;
		border: 1px solid var(--border);
		border-radius: var(--r-md);
		overflow: hidden;
	}

	@media (min-width: 1024px) {
		.list {
			margin: 1rem 1.25rem;
		}
	}

	/* 手机上每行三块：封面、标题和标签、书签；页数、日期和进度挤在标签下面一行。 */
	.row {
		display: grid;
		grid-template-columns: 48px auto auto minmax(0, 1fr) 2.5rem;
		grid-template-areas:
			'thumb main main main mark'
			'thumb chips chips chips mark'
			'thumb pages added reading mark';
		gap: 0.25rem 0.6rem;
		align-items: center;
		min-width: 0;
		padding: 0.5rem 0.6rem;
		border-top: 1px solid var(--border);
	}

	.list-head {
		display: none;
	}

	.list > .row:first-of-type {
		border-top: none;
	}

	.thumb {
		grid-area: thumb;
		align-self: start;
		width: 44px;
		border-radius: var(--r-xs);
	}

	/* 电脑上是一张表，和设计画布的列表视图一致。 */
	@media (min-width: 900px) {
		.list-head,
		.row {
			display: grid;
			grid-template-columns: 60px minmax(0, 3fr) minmax(0, 2fr) 4.5rem 6.5rem 9rem 2.5rem;
			grid-template-areas: 'thumb main chips pages added reading mark';
			gap: 0.75rem;
			align-items: center;
			padding: 0.5rem 0.75rem;
		}

		.list-head {
			background: var(--sunken);
			color: var(--muted);
			font-size: var(--fs-xs);
		}

		.list-head .num,
		.row > .pages {
			text-align: right;
		}

		.thumb {
			width: 52px;
		}
	}

	.main {
		grid-area: main;
		display: flex;
		flex-direction: column;
		gap: 0.15rem;
		min-width: 0;
	}

	.main .title-row {
		display: flex;
		align-items: center;
		gap: 0.35rem;
		min-width: 0;
	}

	.main .title {
		min-width: 0;
		font-weight: 600;
		line-height: 1.35;
		text-align: left;
		text-decoration: none;
	}

	.edition-pill {
		flex: none;
	}

	.byline {
		color: var(--artist);
		font-size: var(--fs-xs);
	}

	/* 只显示一行：放不下的标签换到被藏起来的第二行，不切掉半个；单个太长的标签用省略号。 */
	.chips {
		grid-area: chips;
		display: flex;
		flex-wrap: wrap;
		gap: 0.25rem;
		min-width: 0;
		max-height: calc(1.3rem + 2px);
		overflow: hidden;
	}

	.chips .chip {
		flex: 0 1 auto;
		min-width: 0;
		padding: 0 0.35rem;
		font-size: var(--fs-2xs);
		line-height: 1.3rem;
	}

	.row > .pages,
	.row > .added,
	.row > .reading {
		color: var(--muted);
		font-size: var(--fs-xs);
		white-space: nowrap;
	}

	.row > .pages {
		grid-area: pages;
	}

	.row > .added {
		grid-area: added;
	}

	.row > .reading {
		grid-area: reading;
		display: grid;
		grid-template-columns: minmax(0, 1fr) auto;
		align-items: center;
		gap: 0.45rem;
		min-width: 0;
		overflow: hidden;
	}

	.row > .reading:empty {
		display: none;
	}

	@media (max-width: 359px) {
		.row {
			gap: 0.25rem 0.4rem;
		}

		.row > .reading {
			grid-template-columns: minmax(0, 1fr);
		}

		.row > .reading .track {
			display: none;
		}
	}

	.read-label {
		display: inline-flex;
		align-items: center;
		justify-content: flex-end;
		gap: 0.3rem;
	}

	.read-label.solo {
		grid-column: 1 / -1;
	}

	.done {
		display: inline-flex;
		align-items: center;
		gap: 0.15rem;
		color: var(--fg);
	}

	.track {
		display: block;
		min-width: 2rem;
		height: 4px;
		border-radius: var(--r-pill);
		background: var(--border);
		overflow: hidden;
	}

	.track span {
		display: block;
		height: 100%;
		border-radius: var(--r-pill);
		background: var(--accent);
	}

	.mark {
		grid-area: mark;
		justify-self: end;
	}

	@media (hover: hover) {
		.row:not(:hover):not(:focus-within) .mark :global(.bookmark:not(.on)) {
			color: var(--faint);
		}
	}

	.fresh {
		color: var(--new);
	}

	.picked {
		outline: 2px solid var(--accent);
		outline-offset: -2px;
	}

	.row.picked {
		background: color-mix(in srgb, var(--accent) 8%, var(--surface));
	}

	.page-size {
		margin: 0.75rem 1rem;
		text-align: center;
		color: var(--muted);
		font-size: var(--fs-sm);
	}

	.page-size .select-field {
		height: 2rem;
		margin-left: 0.4rem;
	}

	.footer {
		min-height: 3rem;
		padding: 1rem;
		text-align: center;
		color: var(--muted);
		font-size: var(--fs-sm);
	}
</style>
