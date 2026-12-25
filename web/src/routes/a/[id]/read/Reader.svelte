<script lang="ts">
	import { offlineBookHref } from '#lib/nativeApp.ts';
	import { navigateBack, plainClick } from '#lib/navHistory.ts';
	import { onDestroy, onMount, untrack } from 'svelte';
	import { beforeNavigate, goto } from '$app/navigation';
	import { page as route } from '$app/state';
	import { SvelteSet } from 'svelte/reactivity';
	import { pageUrl, putProgress, type Series } from '#lib/api.ts';
	import BookmarkButton from '#lib/BookmarkButton.svelte';
	import { effectiveProgress, markFinished, rememberProgress } from '#lib/finished.svelte.ts';
	import Icon from '#lib/Icon.svelte';
	import { bytes } from '#lib/format.ts';
	import { fade, panelEdge, slide, turn } from '#lib/motion.ts';
	import { ProgressReporter, resumePage } from '#lib/progress.ts';
	import {
		loadNextChapterMetadata,
		readerPrefetch,
		settledImage,
		type LoadedNextChapter
	} from '#lib/readerPrefetch.svelte.ts';
	import { ScrollPosition, scrollWindow } from '#lib/scroll.ts';
	import {
		finishedSeriesEntryLabel,
		firstSeriesEntryLabel,
		nextSeriesEntryLabel,
		previousSeriesEntryLabel,
		seriesEntryLabel
	} from '#lib/series.ts';
	import { resolveTurnDirection, settings, type Direction } from '#lib/settings.svelte.ts';
	import { ShallowPanelController } from '#lib/shallowPanel.svelte.ts';
	import {
		buildSpreads,
		isSplittableSpread,
		originalDimensions,
		pageHalf,
		turnPage,
		withPageOrientation,
		type PageDimensions
	} from '#lib/spreads.ts';
	import { titleLang } from '#lib/tags.ts';
	import {
		hasPendingUpscale,
		isUpscaleBadgeVisible,
		nextChapterUpscaleQueue,
		pageDisplayWidth,
		pagedForwardRemainingBudget,
		pagedPrefetchQueue,
		pageImageUrl,
		pageVariantUrl,
		progressiveDisplayUrl,
		SCROLL_MAX_WIDTH,
		scrollForwardRemainingBudget,
		scrollUpscaleAnchor,
		scrollUpscalePrefetchQueue,
		scrollVisibleUpscaleOrder,
		shouldUpscalePage,
		upscaleConcurrency,
		upscaleScale,
		type PageLayoutContext
	} from '#lib/upscale.ts';
	import { WheelTurner } from '#lib/wheelTurn.ts';
	import { NO_ZOOM, panBy, zoomAt, type Zoom } from '#lib/zoom.ts';
	import ReaderDetailPanel, { type DetailTab, type OverviewView } from './ReaderDetailPanel.svelte';
	import ReaderScrubber from './ReaderScrubber.svelte';
	import ReaderSettingsPanel from './ReaderSettingsPanel.svelte';
	import type { PageData } from './$types';

	let { data }: { data: PageData } = $props();
	const prefs = settings();
	const book = untrack(() => data.archive);
	const pages = untrack(() => data.pages);
	const upscale = untrack(() => data.upscale ?? undefined);
	const upscaleFactor = upscaleScale(upscale);
	let upscaling = $derived(prefs.upscale && Boolean(upscale?.enabled));
	const failedUpscaleUrls = new SvelteSet<string>();
	let retryUpscaleEpoch = $state(0);
	const leaveReaderSession = readerPrefetch.enterSession();
	onDestroy(() => {
		clearTimeout(swipedTimer);
		leaveReaderSession();
	});
	let similarOpen = $state(false);
	let categoryList = $state(untrack(() => data.categories));
	const members = untrack(() => data.archive.categories);

	// 前进回到阅读器时，load 可能按最初的入口取数，浅层历史地址才有上次翻到的页和半边。
	const initialQuery = untrack(() => (route.shallow?.url ?? route.url).searchParams);
	const requested = Number(initialQuery.get('page') ??
		resumePage(book.id, effectiveProgress(book.id, book.progress, pages.length)));
	const last = Math.max(pages.length - 1, 0);
	let current = $state(Number.isInteger(requested) ? Math.min(Math.max(requested, 0), last) : 0);
	// 平时顶部有工具栏，和 LRR 一样；全屏时收起，点屏幕中间临时叫出底栏。
	let immersive = $state(false);
	let overlay = $state(false);
	// “详情”面板就是这本书的详情页：标签、分类、下载和全部页面的缩略图。
	type Panel = 'detail' | 'settings';
	const panelCtrl = new ShallowPanelController<Panel>({
		toState: (value) => (value ? { panel: value } : {})
	});
	let panel = $derived(panelCtrl.current);

	// 打开面板时加一条历史记录，手机的返回手势和浏览器的后退只关面板，不离开阅读器。
	function openPanel(kind: Panel) {
		panelCtrl.open(kind, () => route.state.panel ?? null);
	}

	// 关面板时退掉那条历史记录；`then` 等退完再做，免得翻页或跳转写出的地址被后退冲掉。
	function closePanel(then?: () => void) {
		panelCtrl.close(() => route.state.panel ?? null, then);
	}

	$effect(() => {
		const state = route.state.panel ?? null;
		untrack(() => {
			const sameRoute = (route.shallow?.url ?? route.url).pathname === `/a/${book.id}/read`;
			panelCtrl.syncFromHistory(state, sameRoute);
		});
	});

	// 离开本归档的异步导航期间置位，阻止惯性滚动/半页修正把旧页码写到目标页 URL 上。
	let leaving = false;
	// 面板内切话（replace）后，浏览器前进栈可能保留上一话同 navigationIndex 的浅层面板条目；
	// 点浏览器前进或随后后退时 SvelteKit 会走浅层路径只改地址不重新 load，检测到地址与当前书不一致时立即做真正的路由同步。
	let syncingRoute = false;
	$effect(() => {
		const activeUrl = route.shallow?.url ?? route.url;
		if (activeUrl.pathname === `/a/${book.id}/read`) return;
		if (leaving || syncingRoute) return;
		syncingRoute = true;
		const target = activeUrl.pathname + activeUrl.search + activeUrl.hash;
		untrack(() => {
			void goto(target, { replace: true }).finally(() => {
				syncingRoute = false;
			});
		});
	});

	// 书库抽屉的“详情”按钮打开阅读器时直接弹出详情面板；`panel=detail` 作为一次性入口参数立即从底层地址剥离，
	// 避免从编辑/详情返回或刷新时再次强行弹开面板。
	onMount(() => {
		if (untrack(() => data.detail)) {
			const clean = new URL(location.href);
			if (clean.searchParams.has('panel')) {
				clean.searchParams.delete('panel');
				history.replaceState(history.state, '', clean.pathname + clean.search + clean.hash);
			}
			if (!route.state.panel) openPanel('detail');
		}
		const onOnline = () => {
			if (failedUpscaleUrls.size > 0) {
				failedUpscaleUrls.clear();
				retryUpscaleEpoch += 1;
			}
			if (nextChapterStatus === 'failed') {
				nextChapterStatus = 'idle';
				nextChapterFetchEpoch += 1;
			}
		};
		window.addEventListener('online', onOnline);
		return () => {
			window.removeEventListener('online', onOnline);
		};
	});

	// Persist detail panel tab/view choice and lazy-loaded TOC across panel open/close within this chapter.
	let detailTab = $state<DetailTab>('pages');
	let overviewView = $state<OverviewView>('pages');
	let seriesToc = $state.raw<Series | null>(null);
	let progressError = $state<string | null>(null);
	// 关闭了 SSR，这里一定在浏览器里运行。先取一次真实值，免得第一次渲染按宽度 0 请求图片。
	let innerWidth = $state(window.innerWidth);
	let innerHeight = $state(window.innerHeight);
	// 图片区域的大小，不含工具栏。挂载前先按整个窗口估计。
	let stageWidth = $state(window.innerWidth);
	let stageHeight = $state(window.innerHeight);
	let scroller = $state<HTMLElement>();
	let pagedView = $state<HTMLElement>();
	let fitWidth = $derived(prefs.fit === 'width');
	// 条漫总是上下连续滚动，不管全局的阅读方式。
	const detectedWebtoon = untrack(() => data.webtoon);
	let webtoon = $derived(prefs.webtoon[book.id] ?? detectedWebtoon);
	let mode = $derived(webtoon ? 'scroll' : prefs.mode);

	// 手机和 iPad 上可以把整个阅读器（连工具栏和面板）转 90 度看横跨两页的图，不用转设备方向锁。
	const touchDevice = window.matchMedia('(pointer: coarse)').matches;
	let rotated = $state(false);

	// 双页只在横屏时生效，竖屏手机上一屏放两页太小。页面转了 90 度时横竖对调。
	let readerWidth = $state(window.innerWidth);
	let landscape = $derived(rotated ? innerHeight > innerWidth : innerWidth > innerHeight);
	let phoneReader = $derived(readerWidth <= 599);
	// 滚动视图那一栏的最大宽度。条漫在电脑和 iPad 横屏上用设置里的宽度，两侧留黑；
	// 竖屏（手机、iPad 竖放）占满宽度。
	let columnWidth = $derived(
		!webtoon ? SCROLL_MAX_WIDTH : !landscape ? Infinity : prefs.webtoonWidth
	);

	// 清单可能记的是编码方向；排版用浏览器实际显示的主图比例，不看垫底的缩略图。
	const measured = $state<Record<number, PageDimensions>>({});
	let layout = $state.raw<PageDimensions[]>(pages);
	const pageSize = (index: number) => measured[index] ?? pages[index];
	function measurePage(index: number, image: Pick<HTMLImageElement, 'naturalWidth' | 'naturalHeight'>) {
		const { naturalWidth: width, naturalHeight: height } = image;
		if (!width || !height) return;
		const size = pageSize(index);
		if (size.width && size.height && width * size.height === height * size.width) return;
		const actual = { width, height };
		measured[index] = actual;
		layout = withPageOrientation(layout, index, actual);
	}
	function indexSpreads(screens: number[][]) {
		const map = new Int32Array(pages.length);
		for (let s = 0; s < screens.length; s++) {
			for (const p of screens[s]) map[p] = s;
		}
		return map;
	}

	const singlePages = pages.map((_, index) => [index]);
	let paired = $derived(prefs.spread && landscape);
	// 选下载档位只看清单，不让原图与缩小图的方向差异触发来回换图。
	let fileSpreads = $derived(paired ? buildSpreads(pages) : singlePages);
	let filePageToSpread = $derived(indexSpreads(fileSpreads));
	let spreads = $derived(paired && layout !== pages ? buildSpreads(layout) : fileSpreads);
	let pageToSpread = $derived(spreads === fileSpreads ? filePageToSpread : indexSpreads(spreads));
	let spreadIndex = $derived(pageToSpread[current] ?? 0);
	let visible = $derived(spreads[spreadIndex] ?? []);
	let bookDirection = $derived<Direction>(prefs.bookDirection[book.id] ?? prefs.direction);
	let turnDirection = $derived<Direction>(resolveTurnDirection(bookDirection, prefs.turnDirection));
	let bookRtl = $derived(mode === 'paged' && bookDirection === 'rtl');
	let turnRtl = $derived(mode === 'paged' && turnDirection === 'rtl');
	let splitWide = $derived(prefs.bookSplitWide[book.id] ?? prefs.splitWide);
	// 原始页码仍用于跳页和上报进度；同一张横图只在竖屏翻页时分成两屏。
	let splitPortrait = $derived(mode === 'paged' && !landscape && splitWide);
	// 单页临时以整页查看跨页图；翻离该页后自动恢复拆分。
	let wholePageFor = $state<number | null>(null);
	let canSplitCurrent = $derived(splitPortrait && isSplittableSpread(pageSize(current)));
	let wholeCurrentPage = $derived(wholePageFor === current);
	function splitPage(index: number) {
		return wholePageFor !== index && pageHalf(pageSize(index), splitPortrait, bookRtl, false) !== null;
	}
	let secondHalf = $state(initialQuery.get('half') === '2');
	let half = $derived(
		pageHalf(pageSize(current), splitPortrait && !wholeCurrentPage, bookRtl, secondHalf)
	);
	let enteredBackwards = false;
	let pageLabel = $derived(
		mode === 'paged' && visible.length === 2
			? `${visible[0] + 1}-${visible[1] + 1}`
			: `${current + 1}${half === 'right' ? '·右' : half === 'left' ? '·左' : ''}`
	);

	// iPhone 的 Safari 不支持网页元素全屏，这时只收起工具栏。
	const canFullscreen = typeof document.documentElement.requestFullscreen === 'function';

	function enterFullscreen() {
		immersive = true;
		overlay = false;
		if (canFullscreen) {
			document.documentElement.requestFullscreen().catch(() => {
				// 浏览器拒绝（例如不是由点击触发）时保持只收起工具栏。
			});
		}
	}

	function exitFullscreen() {
		immersive = false;
		overlay = false;
		if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
	}

	// 用 Esc 或系统手势退出浏览器全屏时，工具栏跟着回来。
	$effect(() => {
		if (!canFullscreen) return;
		const onChange = () => {
			if (!document.fullscreenElement) {
				immersive = false;
				overlay = false;
			}
		};
		document.addEventListener('fullscreenchange', onChange);
		return () => {
			document.removeEventListener('fullscreenchange', onChange);
			if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
		};
	});

	const errorText = (error: unknown) => (error instanceof Error ? error.message : String(error));
	// 手动标记只由 markFinished 回填，避免迟到的标记回复覆盖随后翻页的进度。
	let latestProgress = $derived(effectiveProgress(book.id, book.progress, pages.length));
	let currentUrl = $derived.by(() => {
		const url = new URL(route.url.pathname, route.url.origin);
		if (current > 0 || secondHalf) url.searchParams.set('page', String(current));
		if (secondHalf) url.searchParams.set('half', '2');
		return url.href;
	});
	let offline = $derived(offlineBookHref(book.id, book.title, currentUrl));

	const reporter = new ProgressReporter(
		book.id,
		pages.length - 1,
		(error) => {
			progressError = errorText(error);
		},
		async (id, progress, options) => {
			const result = await putProgress(id, progress, options);
			if (!latestProgress || result.progress.client_time > latestProgress.client_time) {
				rememberProgress(id, result.progress);
			}
			return result;
		}
	);

	// 只在翻页时上报。打开时不报，免得用旧页码和新时间戳盖掉别的设备更新的进度。
	// 直接用 history.replaceState 更新查询串，保持 SvelteKit 元数据里的 pageUrl 为空，
	// 避免后续打开再关闭面板的 popstate 因 pageUrl !== location.href 退化为全量 navigate() 并重新请求接口。
	function record(page: number, second = false) {
		if (current !== page) {
			wholePageFor = null;
			progressError = null;
			reporter.turn(page);
		}
		secondHalf = second;
		current = page;
		if (!route.state.panel && !leaving && location.pathname === `/a/${book.id}/read`) {
			history.replaceState(history.state, '', `?page=${page}${second ? '&half=2' : ''}`);
		}
	}

	// 翻页模式下点两侧、滑动、方向键这样一屏一屏地翻时，新的一屏滑进来，方向和阅读方向一致：
	// 从右往左读时下一屏从左边进来。跳页（滑块、缩略图、第一页和最后一页）直接换。
	let turnSign = $state(0);
	// 每次带动画的翻页都换一个新的元素：快速来回翻时 Svelte 会复用还在滑出去的那一屏，
	// 它保留着旧的滚动位置和缓存的滑动方向。
	let turns = $state(0);

	function go(page: number, delta = 0, second = false) {
		if (page < 0 || page >= pages.length || (page === current && second === secondHalf)) return;
		atStartVolume = false;
		finishedVolume = false;
		turnSign = delta * (turnRtl ? -1 : 1);
		enteredBackwards = page !== current && delta < 0 && splitPortrait;
		if (delta) turns += 1;
		record(page, second);
	}

	// 翻过首尾页时提示上一卷/下一卷；同系列切话用 SPA replace 复用当前历史槽位，不堆叠返回栈。
	const previousVolume = book.series?.previous ?? null;
	const nextVolume = book.series?.next ?? null;
	let atStartVolume = $state(false);
	let finishedVolume = $state(false);

	function switchVolume(event: Event, targetId: number) {
		if (event instanceof MouseEvent && !plainClick(event)) return;
		event.preventDefault();
		if (targetId === book.id) {
			closePanel();
			return;
		}
		closePanel(() => {
			void goto(`/a/${targetId}/read`, { replace: true });
		});
	}

	function switchEdition(event: MouseEvent, targetId: number) {
		if (!plainClick(event)) return;
		event.preventDefault();
		if (targetId === book.id) {
			closePanel();
			return;
		}
		closePanel(() => {
			void goto(`/a/${targetId}/read`, { replace: true });
		});
	}

	// 详情面板里其余站内链接（相关作品、编辑、相似作品、标签搜索）先弹掉面板浅层记录再正常入栈跳转，
	// 避免按返回回到阅读器时面板仍挡在眼前。用 Svelte 委托 onclick，确保在子链接（上一话/下一话/
	// 查看目录/离线保存/PageGrid）自己的 onclick 之后按冒泡顺序执行。
	function onPanelClick(event: MouseEvent) {
		if (!plainClick(event) || event.defaultPrevented) return;
		const link = (event.target as Element | null)?.closest<HTMLAnchorElement>('a[href]');
		if (!link || link.hasAttribute('download') || link.target === '_blank' || link.closest('.overview-pages')) return;
		const url = new URL(link.href, location.href);
		if (url.origin !== location.origin) return;
		event.preventDefault();
		const dest = url.pathname + url.search + url.hash;
		closePanel(() => {
			void goto(dest);
		});
	}

	function step(delta: number) {
		if (pages.length === 0) return;
		const target = turnPage(current, secondHalf, delta, spreads[spreadIndex + delta]?.[0], splitPage);
		if (target) go(target.page, delta, target.second);
		// 双页时最后一屏只记它的第一页，翻过最后一屏才算读完，补记最后一页，
		// “读完”筛选和系列页的续读才认。
		if (!target && delta > 0 && current < pages.length - 1) go(pages.length - 1);
		finishedVolume = !target && delta > 0 && nextVolume !== null;
		atStartVolume = !target && delta < 0 && previousVolume !== null;
	}

	// 手机和平板默认按显示需要的宽度取服务端缩小的 JPEG：几千万像素的原图在手机上要解码一两秒、
	// 占上百 MB 内存，翻页会卡。只用 1440 和 2160 两档，比屏幕清晰度略高，稍微放大也不糊；
	// 真正放大过的页换成原图。电脑上照旧用原图，原来按屏幕请求时整页显示只有 720 宽，放大看会糊。
	// 动图由服务端原样返回，超过服务端缩放上限（6400 万像素）的和坏页直接用原图。
	let variants = $derived(touchDevice && prefs.quality === 'auto');
	// 放大看过的页，之后一直用原图。原图加载失败（例如离线时只缓存过缩小的图）的页不再换。
	const upgraded = new SvelteSet<number>();
	const keepVariant = new Set<number>();
	const scrollVisible = new SvelteSet<number>();
	let jumpingTo = $state<number | null>(null);

	let layoutContext = $derived<PageLayoutContext>({
		mode,
		stageWidth,
		stageHeight,
		columnWidth,
		fitWidth,
		splitPortrait
	});

	/** 这一页在当前布局下显示的宽度（CSS 像素）。 */
	function displayWidth(
		index: number,
		size: PageDimensions,
		screens: number[][],
		map: Int32Array,
		respectWhole = true
	): number {
		return pageDisplayWidth(
			size,
			layoutContext,
			screens[map[index]]?.length ?? 1,
			!respectWhole || wholePageFor !== index
		);
	}

	/**
	 * 整页模式里图片的 CSS 宽度。比屏幕小的图也放大到占满（全屏后跟着变大），只用 CSS 的
	 * max-width 和 max-height 时只缩不放。适应宽度时由 CSS 占满宽度；坏页不知道宽高比。
	 */
	function fittedWidth(index: number): string | null {
		const size = pageSize(index);
		if (fitWidth || pages[index]?.broken || !size.width || !size.height) return null;
		return `${Math.floor(displayWidth(index, size, spreads, pageToSpread) / (splitPage(index) ? 2 : 1))}px`;
	}

	function pageUpscaled(index: number): boolean {
		const page = pages[index];
		return page
			? shouldUpscalePage(
					prefs.upscale,
					upscale,
					page.width,
					page.height,
					page.animated || readerPrefetch.isSkipped(page.url),
					Boolean(page.broken)
				)
			: false;
	}

	/** 这一页按当前超分开关该取的全尺寸图地址；高清页或未开超分时保持原地址。 */
	function fullUrl(index: number, allowUpscale = true): string {
		const page = pages[index];
		return pageUrl(page.url, { upscale: allowUpscale && pageUpscaled(index) });
	}

	/** 按屏幕该取的缩小的图；不该缩（电脑、设成原图、图本来就不大、坏页）时是 null。 */
	function variantUrl(index: number, allowUpscale = true): string | null {
		const page = pages[index];
		if (!page) return null;
		return pageVariantUrl(page, layoutContext, fileSpreads[filePageToSpread[index]]?.length ?? 1, {
			variants,
			devicePixelRatio: window.devicePixelRatio,
			upscale: allowUpscale && pageUpscaled(index),
			upscaleFactor
		});
	}

	/** 不带 `?upscale=1` 的常规显示地址（尊重触屏档位与原图设置），用于快速首帧显示与回退。 */
	function normalSrc(index: number): string {
		const page = pages[index];
		return pageImageUrl(page, layoutContext, fileSpreads[filePageToSpread[index]]?.length ?? 1, {
			variants,
			upgraded: upgraded.has(index),
			devicePixelRatio: window.devicePixelRatio,
			upscale: false,
			upscaleFactor
		});
	}

	/** 开启超分且符合条件时的目标超分地址；否则与 `normalSrc` 相同。 */
	function targetSrc(index: number): string {
		const isUp = pageUpscaled(index);
		if (!isUp) return normalSrc(index);
		const page = pages[index];
		return pageImageUrl(page, layoutContext, fileSpreads[filePageToSpread[index]]?.length ?? 1, {
			variants,
			upgraded: upgraded.has(index),
			devicePixelRatio: window.devicePixelRatio,
			upscale: true,
			upscaleFactor
		});
	}

	/** `<img>` 实际渲染地址：超分尚未就绪前直接显示原图，就绪后无缝切换为超分图。 */
	function displaySrc(index: number): string {
		const isUp = pageUpscaled(index);
		return progressiveDisplayUrl(
			isUp,
			normalSrc(index),
			isUp ? targetSrc(index) : '',
			readerPrefetch.readyUpscaleUrls
		);
	}

	/** 放大换原图时垫在背景里的缩小图地址，不触发未缓存的 `?upscale=1` 背景请求。 */
	function backgroundVariantUrl(index: number): string | null {
		if (!upgraded.has(index)) return null;
		const upVariant = pageUpscaled(index) ? variantUrl(index, true) : null;
		if (upVariant && readerPrefetch.isReady(upVariant)) return upVariant;
		return variantUrl(index, false);
	}

	$effect(() => {
		void upscaling;
		keepVariant.clear();
		failedUpscaleUrls.clear();
	});

	// 两指放大（viewport 的缩放）时把眼前的页换成原图；换 src 时旧图一直显示到新图加载完，
	// 翻页模式下缩小的图还垫在背景里，原图解码完之前不会空。放大着点两侧翻页时新的一屏也换。
	// 滚动模式按当前页和前后各一页算。
	function upgradeIfZoomed() {
		if (!variants || (window.visualViewport?.scale ?? 1) <= 1.05) return;
		const shown = mode === 'paged' ? visible : [current - 1, current, current + 1];
		for (const index of shown) {
			if (pages[index] && !keepVariant.has(index) && variantUrl(index, true)) upgraded.add(index);
		}
	}

	$effect(() => {
		const viewport = window.visualViewport;
		if (!viewport || !variants) return;
		viewport.addEventListener('resize', upgradeIfZoomed);
		return () => viewport.removeEventListener('resize', upgradeIfZoomed);
	});

	$effect(() => {
		void visible;
		void current;
		untrack(upgradeIfZoomed);
	});

	// 浏览器解不了原图的格式（例如 Chrome 不支持的 JPEG XL）时，改要服务端转出的 JPEG：
	// 取比原图窄的最宽一档，服务端只缩不放，不比原图窄就会原样返回。
	const JPEG_WIDTHS = [2160, 1440, 1080, 720];

	// 每个 img 记下失败过的地址，依次试原图、按屏幕取的图、转出的 JPEG，每个地址只试一次。
	// 按屏幕取的图失败时（服务端缩不了、离线时只缓存过原图）因此会退回原图；
	// 离线且仅缓存了超分图时，可见页也会回退到已缓存的超分地址，离屏页绝不因此触发超分。
	function fallback(event: Event, index: number) {
		const image = event.currentTarget as HTMLImageElement;
		const page = pages[index];
		if (!page || page.broken) return;
		const failed = new Set(image.dataset.failed?.split('\n'));
		const failedSrc = image.getAttribute('src') ?? '';
		failed.add(failedSrc);
		image.dataset.failed = [...failed].join('\n');

		const isUp = pageUpscaled(index);
		const upUrl = isUp ? targetSrc(index) : null;
		const upFull = isUp ? fullUrl(index, true) : null;
		const normalVariant = variantUrl(index, false);
		const upVariant = isUp ? variantUrl(index, true) : null;

		if (isUp && failedSrc && (failedSrc === upUrl || failedSrc === upFull || failedSrc === upVariant)) {
			failedUpscaleUrls.add(failedSrc);
			readerPrefetch.unmarkReady(failedSrc);
		}

		// 放大时换的原图失败了，退回缩小的图：去掉标记后 displaySrc() 重新算出它的地址。
		const fallbackVariant =
			isUp && upVariant && readerPrefetch.isReady(upVariant) ? upVariant : normalVariant;
		if (upgraded.has(index) && fallbackVariant && !failed.has(fallbackVariant)) {
			upgraded.delete(index);
			keepVariant.add(index);
			return;
		}

		const allowUpscaleFallback =
			isUp &&
			(mode === 'paged'
				? visible.includes(index)
				: scrollVisible.has(index) || index === current);

		const width = JPEG_WIDTHS.find((tier) => tier < page.width);
		const jpeg = width ? pageUrl(page.url, { w: width }) : null;
		const candidates = [
			normalSrc(index),
			page.url,
			normalVariant,
			jpeg,
			...(allowUpscaleFallback ? [upUrl, upFull, upVariant] : [])
		];
		const next = candidates.find((url) => url && !failed.has(url));
		if (next) image.src = next;
	}

	// 非全屏时工具栏上显示的当前页分辨率和文件大小，和 LRR 一样；双页时两页都写。
	let pageInfo = $derived(
		(mode === 'paged' ? visible : [current])
			.filter((index) => pages[index])
				.map((index) => {
					const { width, height } = originalDimensions(pages[index], pageSize(index));
					const badge = isUpscaleBadgeVisible(
						pageUpscaled(index),
						targetSrc(index),
						readerPrefetch.readyUpscaleUrls
					)
						? ` · 超分 ${upscaleFactor}x`
						: '';
					return `${width}×${height} · ${bytes(pages[index].size)}${badge}`;
				})
			.join(' | ')
	);

	let currentUpscaling = $derived(
		upscaling &&
			hasPendingUpscale(
				mode === 'paged'
					? visible
					: jumpingTo !== null && !scrollVisible.has(jumpingTo)
						? [jumpingTo]
						: scrollVisible.size > 0
							? [...scrollVisible]
							: [current],
				pageUpscaled,
				targetSrc,
				readerPrefetch.readyUpscaleUrls,
				failedUpscaleUrls
			)
	);

	let stage = $state<HTMLElement>();

	/**
	 * 正在显示的那一屏。翻页动画时旧的一屏还在 DOM 里滑出去，Svelte 把它设成 inert。
	 * 每一屏自己滚动（适应宽度时），换屏总是新建元素，所以新的一屏从顶部开始。
	 */
	function shownSpread(): HTMLElement | null {
		return pagedView?.querySelector<HTMLElement>(':scope > .spread:not([inert])') ?? null;
	}

	/** 适应宽度时在这一屏里滚动一段；已经到头、或者整页模式时返回 false。 */
	function scrollWithin(delta: 1 | -1, fraction: number): boolean {
		const view = shownSpread();
		if (!fitWidth || !view) return false;
		const room = delta > 0 ? view.scrollHeight - view.clientHeight - view.scrollTop : view.scrollTop;
		if (room <= 1) return false;
		view.scrollBy({ top: delta * view.clientHeight * fraction });
		return true;
	}

	// 空格和 PageDown 先把这一屏看完再翻页。
	function advance(delta: 1 | -1) {
		if (!scrollWithin(delta, 0.9)) step(delta);
	}

	let nextChapter = $state.raw<LoadedNextChapter | null>(null);
	let nextChapterStatus: 'idle' | 'loading' | 'loaded' | 'failed' = 'idle';
	let nextChapterFetchEpoch = $state(0);

	let scrollAnchor = $derived(
		mode === 'scroll' ? scrollUpscaleAnchor(scrollVisible, current, jumpingTo) : null
	);

	let scrollPrefetch = $derived(
		scrollAnchor !== null
			? scrollUpscalePrefetchQueue(scrollVisible, scrollAnchor, last, prefs.upscalePrefetch)
			: []
	);

	let nextChapterBudget = $derived.by(() => {
		if (!upscaling || prefs.upscalePrefetch <= 0 || nextVolume === null || pages.length === 0) {
			return 0;
		}
		if (mode === 'paged') {
			return pagedForwardRemainingBudget(spreads, spreadIndex, upscaling, prefs.upscalePrefetch);
		}
		return scrollAnchor !== null
			? scrollForwardRemainingBudget(scrollVisible, scrollAnchor, last, upscaling, prefs.upscalePrefetch)
			: 0;
	});

	let needsNextChapter = $derived(nextChapterBudget > 0);

	// 仅在当前章节剩余页数不足以填满预超分预算时，只读地懒加载下一话元数据。
	$effect(() => {
		void nextChapterFetchEpoch;
		if (!needsNextChapter || nextVolume === null) return;
		if (nextChapterStatus !== 'idle') return;
		nextChapterStatus = 'loading';
		let cancelled = false;
		const targetId = nextVolume;
		void loadNextChapterMetadata(fetch, book.id, targetId).then((loaded) => {
			if (cancelled) return;
			if (!loaded) {
				nextChapterStatus = 'failed';
				return;
			}
			nextChapter = loaded;
			nextChapterStatus = 'loaded';
		});
		return () => {
			cancelled = true;
			if (nextChapterStatus === 'loading') nextChapterStatus = 'idle';
		};
	});

	let nextChapterTargets = $derived.by(() => {
		if (!nextChapter || nextChapterBudget <= 0) return [];
		const canonicalId = nextChapter.detail.id;
		const startPage = resumePage(
			canonicalId,
			effectiveProgress(canonicalId, nextChapter.detail.progress, nextChapter.pages.length)
		);
		return nextChapterUpscaleQueue({
			archiveId: canonicalId,
			pages: nextChapter.pages,
			detectedWebtoon: nextChapter.webtoon,
			startPage,
			budget: nextChapterBudget,
			decodeFirstScreen: mode === 'paged' && spreadIndex === spreads.length - 1,
			prefs: {
				mode: prefs.mode,
				fit: prefs.fit,
				spread: prefs.spread,
				splitWide: prefs.splitWide,
				webtoonWidth: prefs.webtoonWidth,
				webtoon: prefs.webtoon,
				bookSplitWide: prefs.bookSplitWide,
				upscale: prefs.upscale
			},
			upscale,
			isSkipped: (url) => readerPrefetch.isSkipped(url),
			// 切话会重建 Reader 并重置 90° 旋转状态，按目标阅读器的实际视口尺寸计算档位。
			landscape: rotated ? innerWidth > innerHeight : landscape,
			stageWidth: rotated ? innerWidth : stageWidth,
			stageHeight: rotated ? innerHeight : stageHeight,
			variants,
			devicePixelRatio: window.devicePixelRatio
		});
	});

	type PrefetchTask =
		| { kind: 'current'; index: number; upscale: boolean; decode: 'none' | 'background' | 'await' }
		| {
				kind: 'next';
				url: string;
				decode: 'none' | 'background' | 'await';
				width?: number;
				height?: number;
		  };

	async function runPrefetchPool(
		tasks: readonly PrefetchTask[],
		workers: number,
		isCancelled: () => boolean
	) {
		if (tasks.length === 0) return;
		let taken = 0;
		const worker = async () => {
			while (!isCancelled() && taken < tasks.length) {
				const task = tasks[taken++];
				if (task.kind === 'current') {
					const page = pages[task.index];
					if (!page || page.broken) continue;
					const url = untrack(() => (task.upscale ? targetSrc(task.index) : normalSrc(task.index)));
					if (
						task.upscale &&
						untrack(
							() =>
								readerPrefetch.isReady(url) ||
								readerPrefetch.isSkipped(url) ||
								failedUpscaleUrls.has(url)
						)
					) {
						continue;
					}
					const result = await readerPrefetch.load(url, {
						upscale: task.upscale,
						decode: task.decode,
						sourceWidth: page.width,
						sourceHeight: page.height
					});
					if (isCancelled()) return;
					if (result.status === 'ready') measurePage(task.index, result.image);
					else if (task.upscale && result.status === 'failed') failedUpscaleUrls.add(url);
				} else {
					if (
						untrack(
							() =>
								readerPrefetch.isReady(task.url) ||
								readerPrefetch.isSkipped(task.url) ||
								failedUpscaleUrls.has(task.url)
						)
					) {
						continue;
					}
					const result = await readerPrefetch.load(task.url, {
						upscale: true,
						decode: task.decode,
						sourceWidth: task.width,
						sourceHeight: task.height
					});
					if (isCancelled()) return;
					if (result.status === 'failed') failedUpscaleUrls.add(task.url);
				}
			}
		};
		await Promise.all(Array.from({ length: Math.min(workers, tasks.length) }, worker));
	}

	// 预取后两屏和前一屏，翻页时直接从 HTTP 缓存取图。原图可能有二十几 MB，一起下载会和
	// 当前这屏抢带宽，所以等当前这屏加载完，再按并发度取；下一屏不太大的图下载完顺便解码，
	// 翻过去马上能显示，其余的只下载不解码，免得手机上同时占着几张大图解码后的内存。
	// 解码不等，下一张接着下载：等解码完再下载会让网络空着，大图上能把速率拉低一半以上。
	// 开启超分时先并发完成当前屏超分（期间 `<img>` 已显示原图），随后按服务端算力并发度预热
	// 本章剩余队列及下一话（至多跨 1 话）；切话时复用模块级在途请求，仅中止离开新窗口的地址。
	$effect(() => {
		void retryUpscaleEpoch;
		if (mode !== 'paged') return;
		if (pages.length === 0) {
			readerPrefetch.prune(new Set());
			return;
		}
		const queue = pagedPrefetchQueue({
			spreads,
			spreadIndex,
			variants,
			upscaling,
			upscalePrefetch: prefs.upscalePrefetch,
			isPageUpscaled: pageUpscaled
		});
		if (!upscaling) {
			const wanted = new Set<string>([
				...visible.map((index) => normalSrc(index)),
				...queue.map(({ index }) => normalSrc(index))
			]);
			readerPrefetch.prune(wanted);
			if (queue.length === 0) return;
			const tasks: PrefetchTask[] = queue.map(({ index, decode }) => ({
				kind: 'current',
				index,
				upscale: false,
				decode: decode ? 'background' : 'none'
			}));
			let cancelled = false;
			(async () => {
				const shown = [...(shownSpread()?.querySelectorAll('img') ?? [])];
				await Promise.all(shown.map(settledImage));
				if (cancelled) return;
				const workers = untrack(() => queue.every(({ index }) => normalSrc(index) !== pages[index].url))
					? 2
					: 1;
				await runPrefetchPool(tasks, workers, () => cancelled);
			})();
			return () => {
				cancelled = true;
			};
		}

		const visibleUpscale = visible.filter((index) => pageUpscaled(index));
		const nextTargets = nextChapterTargets;
		const wanted = new Set<string>([
			...visibleUpscale.map((index) => targetSrc(index)),
			...queue.map(({ index }) => (pageUpscaled(index) ? targetSrc(index) : normalSrc(index))),
			...nextTargets.map(({ url }) => url)
		]);
		readerPrefetch.prune(wanted);

		const visibleTasks: PrefetchTask[] = visibleUpscale.map((index) => ({
			kind: 'current',
			index,
			upscale: true,
			decode: 'await'
		}));
		const prefetchTasks: PrefetchTask[] = [
			...queue.map(
				({ index, decode }): PrefetchTask => ({
					kind: 'current',
					index,
					upscale: pageUpscaled(index),
					decode: decode ? 'background' : 'none'
				})
			),
			...nextTargets.map(
				({ url, decode, width, height }): PrefetchTask => ({
					kind: 'next',
					url,
					decode: decode ? 'background' : 'none',
					width,
					height
				})
			)
		];
		if (visibleTasks.length === 0 && prefetchTasks.length === 0) return;

		let cancelled = false;
		const workers = upscaleConcurrency(upscale);
		(async () => {
			await runPrefetchPool(visibleTasks, workers, () => cancelled);
			if (cancelled || prefetchTasks.length === 0) return;
			const shown = [...(shownSpread()?.querySelectorAll('img') ?? [])];
			await Promise.all(shown.map(settledImage));
			if (cancelled) return;
			await runPrefetchPool(prefetchTasks, workers, () => cancelled);
		})();
		return () => {
			cancelled = true;
		};
	});

	beforeNavigate(({ from, to, complete }) => {
		if (from?.route.id !== to?.route.id || from?.params?.id !== to?.params?.id) {
			leaving = true;
			void complete.finally(() => {
				leaving = false;
			});
			reporter.flush(true).catch((error) => (progressError = errorText(error)));
		}
	});

	$effect(() => {
		const onHide = () => {
			if (document.visibilityState === 'hidden') {
				reporter.flush(true).catch((error) => (progressError = errorText(error)));
			}
		};
		document.addEventListener('visibilitychange', onHide);
		return () => {
			document.removeEventListener('visibilitychange', onHide);
			reporter.flush(true).catch((error) => console.error('保存阅读进度失败', error));
		};
	});

	/**
	 * 读者眼里的横向位置（0 到 1，左到右）。页面转了 90 度（顺时针）时，读者把设备逆时针
	 * 转过来看，屏幕的上方成了读者的左边，所以按屏幕的纵向算。
	 */
	function across(event: { clientX: number; clientY: number }): number {
		const box = stage?.getBoundingClientRect();
		if (!box) return event.clientX / stageWidth;
		return rotated
			? (event.clientY - box.top) / box.height
			: (event.clientX - box.left) / box.width;
	}

	// 电脑上放大看一屏：Ctrl+滚轮（触控板两指张开时浏览器也发这个）以鼠标为中心缩放，
	// + / - / 0 键缩放和还原，放大后拖动或滚轮平移。只在整页的翻页模式里，翻页时还原。
	// 手机和 iPad（含接了键盘的）用浏览器自己的两指缩放：单指拖动、滑动翻页和放大换原图都按
	// 浏览器的缩放判断。转 90 度也只在触屏设备上有。
	let zoom = $state<Zoom>(NO_ZOOM);
	let zoomable = $derived(!touchDevice && mode === 'paged' && !fitWidth);
	let zoomed = $derived(zoom.scale > 1);
	let drag: { x: number; y: number } | null = $state(null);
	// 这次按下后拖动过，松开时的点击不算点按。
	let panned = false;

	$effect(() => {
		void spreadIndex;
		void secondHalf;
		void wholeCurrentPage;
		void zoomable;
		void stageWidth;
		void stageHeight;
		zoom = NO_ZOOM;
	});

	function zoomTo(factor: number, px = stageWidth / 2, py = stageHeight / 2) {
		zoom = zoomAt(zoom, factor, px, py, stageWidth, stageHeight);
	}

	const wheelTurner = new WheelTurner();

	/** 适应宽度时这一屏在 direction 方向上已经滚到头；整页模式总是到头。 */
	function atEdge(direction: number): boolean {
		const view = shownSpread();
		if (!fitWidth || !view) return true;
		const room = direction > 0 ? view.scrollHeight - view.clientHeight - view.scrollTop : view.scrollTop;
		return room <= 1;
	}

	// 滚轮：Ctrl 时缩放，放大着时平移，否则（设置里开着时）往下滚翻到下一页、往上滚翻回上一页。
	// 适应宽度时先在这一屏里滚动，到头后再滚一次才翻页。
	// 监听要能 preventDefault，所以不用 onwheel 属性，自己加一个非 passive 的。
	function wheelZoom(node: HTMLElement) {
		const onWheel = (event: WheelEvent) => {
			// 按行滚动的鼠标（Firefox）每格约 16 像素。
			const unit = event.deltaMode === WheelEvent.DOM_DELTA_LINE ? 16 : 1;
			if (!zoomable) {
				turnByWheel(event, unit);
				return;
			}
			if (event.ctrlKey) {
				event.preventDefault();
				const box = stage?.getBoundingClientRect();
				const px = event.clientX - (box?.left ?? 0);
				const py = event.clientY - (box?.top ?? 0);
				zoomTo(Math.exp(-event.deltaY * unit * 0.002), px, py);
			} else if (zoomed) {
				event.preventDefault();
				// Shift+滚轮横向移动，有的浏览器仍然只给 deltaY。
				const dx = event.shiftKey && event.deltaX === 0 ? event.deltaY : event.deltaX;
				const dy = event.shiftKey && event.deltaX === 0 ? 0 : event.deltaY;
				zoom = panBy(zoom, -dx * unit, -dy * unit, stageWidth, stageHeight);
			} else {
				turnByWheel(event, unit);
			}
		};
		node.addEventListener('wheel', onWheel, { passive: false });
		return () => node.removeEventListener('wheel', onWheel);
	}

	function turnByWheel(event: WheelEvent, unit: number) {
		if (!prefs.wheelTurn || event.ctrlKey || event.shiftKey) return;
		// 接了鼠标或触控板的 iPad 用两指放大后，滚轮留给浏览器平移。
		if ((window.visualViewport?.scale ?? 1) > 1.01) return;
		if (Math.abs(event.deltaX) > Math.abs(event.deltaY)) return;
		const delta = event.deltaY * unit;
		if (!fitWidth) event.preventDefault();
		const discrete = event.deltaMode !== WheelEvent.DOM_DELTA_PIXEL;
		const turn = wheelTurner.feed(delta, event.timeStamp, atEdge(delta), discrete);
		if (turn !== 0) step(turn);
	}

	function pointerDown(event: PointerEvent) {
		panned = false;
		if (!zoomed || event.pointerType !== 'mouse' || event.button !== 0) return;
		drag = { x: event.clientX, y: event.clientY };
		(event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
	}

	function pointerMove(event: PointerEvent) {
		if (!drag) return;
		const dx = event.clientX - drag.x;
		const dy = event.clientY - drag.y;
		if (Math.abs(dx) + Math.abs(dy) > 0) panned = true;
		zoom = panBy(zoom, dx, dy, stageWidth, stageHeight);
		drag = { x: event.clientX, y: event.clientY };
	}

	// 两侧三分之一翻页，中间在全屏时叫出或收起底栏。刚滑动翻过页时浏览器可能还补一次点击，忽略它。
	// 放大时点两侧不翻页，免得拖动看图时误翻。
	function tap(event: MouseEvent) {
		if (swiped || panned) return;
		const x = across(event);
		if (zoomed && (x <= 1 / 3 || x >= 2 / 3)) return;
		if (x > 1 / 3 && x < 2 / 3) {
			if (immersive) overlay = !overlay;
			return;
		}
		const forward = x >= 2 / 3 === !turnRtl;
		step(forward ? 1 : -1);
	}

	// 手指左右滑动翻页，方向和点两侧一致：从右往左读时往右滑是下一页。两指缩放、
	// 页面已经放大（这时单指是拖动）或者主要是上下滑时不翻页，留给浏览器。
	const SWIPE_DISTANCE = 50;
	const SWIPE_TIME = 800;
	let swipe: { x: number; y: number; time: number; pinch: boolean } | null = null;
	let swiped = false;
	let swipedTimer: ReturnType<typeof setTimeout> | undefined;

	function touchStart(event: TouchEvent) {
		if (event.touches.length > 1) {
			if (swipe) swipe.pinch = true;
			return;
		}
		const touch = event.touches[0];
		swipe = { x: touch.clientX, y: touch.clientY, time: event.timeStamp, pinch: false };
	}

	function touchEnd(event: TouchEvent) {
		const start = swipe;
		if (!start || event.touches.length > 0) return;
		swipe = null;
		if (start.pinch || (window.visualViewport?.scale ?? 1) > 1.01) return;
		const touch = event.changedTouches[0];
		const screenX = touch.clientX - start.x;
		const screenY = touch.clientY - start.y;
		// 转了 90 度时读者的横向是屏幕的纵向，见 across()。
		const dx = rotated ? screenY : screenX;
		const dy = rotated ? -screenX : screenY;
		const horizontal = Math.abs(dx) >= SWIPE_DISTANCE && Math.abs(dx) > Math.abs(dy) * 1.5;
		if (!horizontal || event.timeStamp - start.time > SWIPE_TIME) return;
		swiped = true;
		clearTimeout(swipedTimer);
		swipedTimer = setTimeout(() => {
			swiped = false;
			swipedTimer = undefined;
		}, 400);
		const forward = dx < 0 === !turnRtl;
		step(forward ? 1 : -1);
	}

	function key(event: KeyboardEvent) {
		if (event.key === 'Escape') {
			// 浏览器全屏时 Esc 由浏览器处理，这里只管面板和只收起工具栏的情况。
			if (panel) closePanel();
			else if (immersive && !document.fullscreenElement) exitFullscreen();
			return;
		}
		if (panel || event.defaultPrevented) return;
		// 焦点在按钮、滑块这些控件上时，空格和方向键是它们自己的操作。
		const target = event.target as Element | null;
		if (target?.closest('button, a, input, select, textarea, [contenteditable], [role="slider"]')) return;
		if (mode === 'scroll') {
			// 滚动视图没有焦点，方向键和空格不会自己滚它。
			const keys: Record<string, () => void> = {
				' ': () => scrollScreen(event.shiftKey ? -1 : 1),
				PageDown: () => scrollScreen(1),
				PageUp: () => scrollScreen(-1),
				ArrowDown: () => scroller?.scrollBy({ top: scroller.clientHeight * 0.2 }),
				ArrowUp: () => scroller?.scrollBy({ top: -scroller.clientHeight * 0.2 })
			};
			const action = keys[event.key];
			if (!action) return;
			action();
			event.preventDefault();
			return;
		}
		if (zoomable && !event.altKey && !event.metaKey) {
			// Ctrl 加这几个键本来是浏览器缩放整个网页，在这里页面只会缩在一屏里不变大，所以接过来。
			const factor: Record<string, number> = { '+': 1.5, '=': 1.5, '-': 1 / 1.5 };
			if (factor[event.key]) {
				zoomTo(factor[event.key]);
				event.preventDefault();
				return;
			}
			if (event.key === '0') {
				zoom = NO_ZOOM;
				event.preventDefault();
				return;
			}
		}
		switch (event.key) {
			case 'ArrowLeft':
				step(turnRtl ? 1 : -1);
				break;
			case 'ArrowRight':
				step(turnRtl ? -1 : 1);
				break;
			case ' ':
			case 'PageDown':
				advance(event.shiftKey && event.key === ' ' ? -1 : 1);
				break;
			case 'PageUp':
				advance(-1);
				break;
			case 'ArrowDown':
				if (zoomed) zoom = panBy(zoom, 0, -stageHeight * 0.2, stageWidth, stageHeight);
				else if (fitWidth) scrollWithin(1, 0.2);
				else return;
				break;
			case 'ArrowUp':
				if (zoomed) zoom = panBy(zoom, 0, stageHeight * 0.2, stageWidth, stageHeight);
				else if (fitWidth) scrollWithin(-1, 0.2);
				else return;
				break;
			default:
				return;
		}
		event.preventDefault();
	}

	// 图片加载完先解码再显示：`decoding="async"` 时 load 之后还没解码完，直接去掉垫底的
	// 缩略图会空一下。解码期间换了地址（放大换原图、改了设置）时不动，由新地址的 load 负责显示。
	// 放大换上的原图解码完后也撤掉垫在背景里的缩小的图，免得透过透明的地方露出来。
	async function reveal(image: HTMLImageElement) {
		const requested = image.src;
		const attrSrc = image.getAttribute('src') ?? '';
		await image.decode().catch(() => {});
		if (image.src !== requested || !image.isConnected || image.closest('[inert]')) return;
		const index = Number(image.dataset.index);
		if (attrSrc && pageUpscaled(index) && attrSrc === targetSrc(index)) {
			readerPrefetch.markReady(attrSrc);
			failedUpscaleUrls.delete(attrSrc);
		}
		delete image.dataset.failed;
		measurePage(index, image);
		if (index === current && splitPortrait && image.naturalWidth) {
			// 倒翻进入尚未预取的横图时从后半张开始；竖图不保留旧的 half=2。
			const second = splitPage(index) && (secondHalf || enteredBackwards);
			if (second !== secondHalf) record(index, second);
			enteredBackwards = false;
		}
		image.classList.add('loaded');
		if (image.classList.contains('upgraded')) image.classList.add('sharp');
	}

	function imageLoaded(image: HTMLImageElement): boolean {
		return (
			image.complete &&
			image.naturalWidth > 0 &&
			(!image.currentSrc || image.currentSrc === image.src)
		);
	}

	// 预取过、插进来时已经下载完（或切换超分命中浏览器缓存）的图不会再触发 load。
	function showIfCached(image: HTMLImageElement) {
		const index = Number(image.dataset.index);
		if (pages[index]) void displaySrc(index);
		if (imageLoaded(image)) reveal(image);
	}

	function settleScrollImage(image: HTMLImageElement) {
		const index = Number(image.dataset.index);
		const attrSrc = image.getAttribute('src') ?? '';
		if (attrSrc && pageUpscaled(index) && attrSrc === targetSrc(index)) {
			readerPrefetch.markReady(attrSrc);
			failedUpscaleUrls.delete(attrSrc);
		}
	}

	function showScrollIfCached(image: HTMLImageElement) {
		const index = Number(image.dataset.index);
		if (pages[index]) void displaySrc(index);
		if (imageLoaded(image)) settleScrollImage(image);
	}

	// 每个占位元素只订阅自己的开关。翻页时不让整本书跟着 current 和观察器重算。
	// 开启超分时仍使用完整的 150% 视口缓冲挂载并快速显示原图，不受预超分页数上限约束；
	// `?upscale=1` 请求由下方的超分协调器严格限定在可见页与前向预超分队列内。
	const scrollImages = $state<Record<number, boolean>>({});
	const nearby = new SvelteSet<number>();
	let mounted = new Set<number>();
	$effect.pre(() => {
		if (mode !== 'scroll' || pages.length === 0) return;
		const next = scrollWindow(nearby, current, last, upscaling ? scrollVisible : undefined);
		for (const i of mounted) if (!next.has(i)) delete scrollImages[i];
		for (const i of next) if (!mounted.has(i)) scrollImages[i] = true;
		mounted = next;
	});

	function scrollSlot(index: number): HTMLElement | null {
		return scroller?.querySelector<HTMLElement>(`:scope > .scroll-page[data-index="${index}"]`) ?? null;
	}

	// Keep prefetches that entered the viewport. Prioritize visible upscales over forward lookahead.
	$effect(() => {
		void retryUpscaleEpoch;
		if (mode !== 'scroll') return;
		if (!upscaling || pages.length === 0) {
			readerPrefetch.prune(new Set());
			return;
		}
		// During an explicit jump, wait until the target enters the viewport before pruning or enqueuing.
		if (scrollAnchor === null) return;

		const visibleSnapshot = [...scrollVisible];
		const visibleUpscale = scrollVisibleUpscaleOrder(scrollVisible, scrollAnchor).filter((index) =>
			pageUpscaled(index)
		);
		const queueUpscale = scrollPrefetch.filter((index) => pageUpscaled(index));
		const nextTargets = nextChapterTargets;
		const wanted = new Set<string>([
			...visibleUpscale.map((index) => targetSrc(index)),
			...queueUpscale.map((index) => targetSrc(index)),
			...nextTargets.map(({ url }) => url)
		]);
		readerPrefetch.prune(wanted);

		const visibleTasks: PrefetchTask[] = visibleUpscale.map((index) => ({
			kind: 'current',
			index,
			upscale: true,
			decode: 'await'
		}));
		const prefetchTasks: PrefetchTask[] = [
			...queueUpscale.map(
				(index): PrefetchTask => ({ kind: 'current', index, upscale: true, decode: 'none' })
			),
			...nextTargets.map(
				({ url, width, height }): PrefetchTask => ({
					kind: 'next',
					url,
					decode: 'none',
					width,
					height
				})
			)
		];
		if (visibleTasks.length === 0 && prefetchTasks.length === 0) return;

		let cancelled = false;
		const workers = upscaleConcurrency(upscale);
		(async () => {
			await runPrefetchPool(visibleTasks, workers, () => cancelled);
			if (cancelled || prefetchTasks.length === 0) return;
			await Promise.all(
				visibleSnapshot.map((index) => {
					const image = scrollSlot(index)?.querySelector('img');
					if (image) return settledImage(image);
				})
			);
			if (cancelled) return;
			await runPrefetchPool(prefetchTasks, workers, () => cancelled);
		})();
		return () => {
			cancelled = true;
		};
	});

	let position: ScrollPosition | undefined;
	let pendingMiddle: number | null = null;
	function scrolled() {
		const middle = position?.middle();
		if (middle == null) return;
		jumpingTo = null;
		if (panel || route.state.panel) pendingMiddle = middle;
		else if (middle !== current) record(middle);
	}

	// 面板开着时不报进度；等后退完成再补记，免得历史记录冲掉刚更新的页码。
	$effect(() => {
		if (panel || route.state.panel || pendingMiddle === null) return;
		const middle = pendingMiddle;
		pendingMiddle = null;
		untrack(() => {
			if (middle !== current) record(middle);
		});
	});

	function trackScroll(node: HTMLElement) {
		const slots = Array.from(node.querySelectorAll<HTMLElement>(':scope > .scroll-page'));
		position = new ScrollPosition(node, slots);
		position.jump(untrack(() => current));
		// 始终用 150% 视口边距加载原图缓冲，快速滚动不受预超分页数限制。
		const nearbyObserver = new IntersectionObserver(
			(entries) => {
				for (const entry of entries) {
					const index = Number((entry.target as HTMLElement).dataset.index);
					if (entry.isIntersecting) nearby.add(index);
					else nearby.delete(index);
				}
			},
			{ root: node, rootMargin: '150% 0px', threshold: 0 }
		);
		for (const slot of slots) nearbyObserver.observe(slot);
		// Reconfigure only the viewport observer on upscale toggle, not the reading position.
		$effect(() => {
			if (!upscaling) return;
			// Edge contact alone should not trigger an offscreen upscale.
			const threshold = Number.EPSILON;
			const visibleObserver = new IntersectionObserver(
				(entries) => {
					for (const entry of entries) {
						const index = Number((entry.target as HTMLElement).dataset.index);
						if (entry.isIntersecting && entry.intersectionRatio >= threshold) scrollVisible.add(index);
						else scrollVisible.delete(index);
					}
					if (jumpingTo !== null && scrollVisible.has(jumpingTo)) {
						jumpingTo = null;
					}
				},
				{ root: node, rootMargin: '0px', threshold }
			);
			for (const slot of slots) visibleObserver.observe(slot);
			return () => {
				visibleObserver.disconnect();
				scrollVisible.clear();
				jumpingTo = null;
			};
		});
		return () => {
			nearbyObserver.disconnect();
			nearby.clear();
			jumpingTo = null;
			position = undefined;
			pendingMiddle = null;
		};
	}

	// 空格和 PageDown 在滚动视图里滚一屏，留一点上一屏的底边方便接着读。
	function scrollScreen(direction: 1 | -1) {
		scroller?.scrollBy({ top: direction * scroller.clientHeight * 0.9 });
	}

	/** 工具栏上的左右按钮和两侧点击一致：翻页方向从右往左时左边是下一页。 */
	function stepHorizontal(direction: 1 | -1) {
		if (mode === 'scroll') {
			const page = position?.adjacent(current, direction);
			if (page != null) jump(page);
		} else {
			step(turnRtl ? -direction : direction);
		}
	}

	// 滚动模式下明确选了某页就直接记下：整本放得进一屏时滚不动，观察器不会再报。
	function jump(page: number) {
		atStartVolume = false;
		finishedVolume = false;
		if (mode !== 'scroll') {
			go(spreads[pageToSpread[page]]?.[0] ?? page);
			return;
		}
		jumpingTo = upscaling && scrollVisible.size > 0 && !scrollVisible.has(page) ? page : null;
		position?.jump(page);
		pendingMiddle = null;
		go(page);
	}

	function resetHalf() {
		if (secondHalf) record(current, false);
	}

	function handleSplitWideChange() {
		wholePageFor = null;
		if (secondHalf && !splitPage(current)) record(current, false);
	}

	function toggleWholeCurrentPage() {
		if (!canSplitCurrent) return;
		wholePageFor = wholeCurrentPage ? null : current;
		if (secondHalf) record(current, false);
	}

	let scrubPage = $state<number | null>(null);
	let dismissedScrollNext = $state(false);
	let prevVolumeTitle = $derived.by(() => {
		if (previousVolume === null || !book.series) return null;
		const entry = seriesToc?.items.find((item) => item.id === previousVolume);
		return entry ? seriesEntryLabel(book.series.name, entry.title) : null;
	});
	let nextVolumeTitle = $derived.by(() => {
		if (nextVolume === null || !book.series) return null;
		const rawTitle =
			nextChapter?.detail.id === nextVolume
				? nextChapter.detail.title
				: seriesToc?.items.find((item) => item.id === nextVolume)?.title;
		return rawTitle ? seriesEntryLabel(book.series.name, rawTitle) : null;
	});
	$effect(() => {
		void secondHalf;
		void immersive;
		void overlay;
		void panel;
		scrubPage = null;
	});
	$effect(() => {
		if (current !== pages.length - 1) dismissedScrollNext = false;
	});
	$effect(() => {
		if (mode !== 'paged') {
			atStartVolume = false;
			finishedVolume = false;
		}
	});
</script>

{#snippet edgeJump(toEnd: boolean, cls: string, homeLabel: string)}
	{@const isLast = toEnd !== turnRtl}
	{@const label = isLast ? '最后一页' : homeLabel}
	{@const target = isLast ? pages.length - 1 : 0}
	<button
		class={cls}
		onclick={() => jump(target)}
		aria-label={label}
		title={label}
	>
		{#if !toEnd}<Icon name="chevrons-left" />{/if}
		{#if toEnd}<Icon name="chevrons-right" />{/if}
	</button>
{/snippet}

<svelte:head>
	<title>{book.title} · Shuku</title>
</svelte:head>

<svelte:window bind:innerWidth bind:innerHeight onkeydown={key} />

<div class="reader" class:immersive class:rotated bind:clientWidth={readerWidth}>
	{#if !immersive}
		<header class="top">
			<a class="bar-button" href="/" onclick={(event) => navigateBack(event, '/')} aria-label="返回"><Icon name="back" /></a>
			<div class="title">
				<h1 class="trunc" lang={titleLang(book.title)} title={book.title}>{book.title}</h1>
				{#if pageInfo}<span class="page-info trunc">{pageInfo}</span>{/if}
			</div>
			{#if pages.length > 0}
				{@render edgeJump(false, 'bar-button ends', '第一页')}
				<button
					class="bar-button step"
					onclick={() => stepHorizontal(-1)}
					aria-label={turnRtl ? '下一页' : '上一页'}
					title={turnRtl ? '下一页' : '上一页'}
				>
					<Icon name="chevron-left" />
				</button>
				<button class="counter tabular" onclick={() => openPanel('detail')} aria-label="详情和页面">
					{scrubPage !== null ? scrubPage + 1 : pageLabel} / {pages.length}
				</button>
				<button
					class="bar-button step"
					onclick={() => stepHorizontal(1)}
					aria-label={turnRtl ? '上一页' : '下一页'}
					title={turnRtl ? '上一页' : '下一页'}
				>
					<Icon name="chevron-right" />
				</button>
				{@render edgeJump(true, 'bar-button ends', '第一页')}
			{/if}
			{#if touchDevice && (mode === 'paged' || rotated) && pages.length > 0}
				<button
					class="bar-button"
					class:on={rotated}
					aria-pressed={rotated}
					onclick={() => (rotated = !rotated)}
					aria-label="把页面转 90 度"
				>
					<Icon name="rotate" />
				</button>
			{/if}
			<BookmarkButton archive={book.id} {members} bind:categories={categoryList} bar />
			<button
				class="bar-button"
				class:on={panel === 'detail'}
				aria-expanded={panel === 'detail'}
				onclick={() => openPanel('detail')}
				aria-label="详情"
				title="详情"
			>
				<Icon name="overview" />
			</button>
			<button
				class="bar-button"
				class:on={panel === 'settings'}
				aria-expanded={panel === 'settings'}
				onclick={() => openPanel('settings')}
				aria-label="阅读设置"
				title="阅读设置"
			>
				<Icon name="settings" />
			</button>
			<!-- 空书没有能点的图片区域，全屏后在 iPhone 上就叫不回工具栏。 -->
			{#if pages.length > 0}
				<button class="bar-button" onclick={enterFullscreen} aria-label="全屏" title="全屏">
					<Icon name="maximize" />
				</button>
				<ReaderScrubber
					variant="top"
					{pages}
					{current}
					{pageLabel}
					{turnRtl}
					{rotated}
					bind:scrubPage
					onjump={jump}
				/>
			{/if}
		</header>
	{/if}

	<div
		class="stage"
		bind:this={stage}
		bind:clientWidth={stageWidth}
		bind:clientHeight={stageHeight}
	>
		{#if pages.length === 0}
			<p class="empty">这本书没有可显示的页面。</p>
		{:else if mode === 'paged'}
			<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
			<div
				class="paged"
				class:rtl={bookRtl}
				class:fit-width={fitWidth}
				class:zoomed
				class:dragging={drag !== null}
				style:transform={zoomed ? `translate(${zoom.x}px, ${zoom.y}px) scale(${zoom.scale})` : null}
				bind:this={pagedView}
				onclick={tap}
				ontouchstart={touchStart}
				ontouchend={touchEnd}
				onpointerdown={pointerDown}
				onpointermove={pointerMove}
				onpointerup={() => (drag = null)}
				onpointercancel={() => (drag = null)}
				onlostpointercapture={() => (drag = null)}
				{@attach wheelZoom}
			>
				<!-- 点击和滑动由外面这层处理，翻页动画播放时照样能接着翻。新旧两屏叠在一起各自滑动。
					转屏等重新排版时不播放：turnSign 在这一屏滑进来以后清零。 -->
				{#key `${visible.join()}:${turns}`}
					<div
						class="spread"
						in:turn={{ sign: turnSign }}
						out:turn={{ sign: turnSign }}
						onintroend={() => (turnSign = 0)}
					>
						{#each visible as index (index)}
							{#if pages[index].broken}
								<div
									class="page broken-page"
									class:half={visible.length === 2}
									role="img"
									aria-label="第 {index + 1} 页图片已损坏"
								>
									第 {index + 1} 页图片已损坏，无法显示
								</div>
							{:else}
								<!-- 大图下载并解码完之前用缩略图垫底；放大换原图时垫的是缩小的图。 -->
								<img
									class="page"
									data-index={index}
									class:half={visible.length === 2}
									class:split={half !== null}
									class:right-half={half === 'right'}
									style:aspect-ratio={half ? `${pageSize(index).width / 2} / ${pageSize(index).height}` : null}
									class:upgraded={upgraded.has(index)}
									src={displaySrc(index)}
									style:width={fittedWidth(index)}
									style:background-image="url({backgroundVariantUrl(index) ||
										pages[index].thumbnail_url})"
									onload={(event) => reveal(event.currentTarget as HTMLImageElement)}
									onerror={(event) => fallback(event, index)}
									{@attach showIfCached}
									decoding="async"
									draggable="false"
									width={pages[index].width}
									height={pages[index].height}
									alt="第 {index + 1} 页"
								/>
							{/if}
						{/each}
					</div>
				{/key}
			</div>
			{#if zoomed}
				<button class="zoom-badge tabular" onclick={() => (zoom = NO_ZOOM)} aria-label="还原大小">
					{Math.round(zoom.scale * 100)}%<Icon name="close" size={14} />
				</button>
			{/if}
			{#if canSplitCurrent && (!immersive || overlay)}
				<button
					class="split-toggle"
					class:above-bar={immersive && overlay}
					aria-pressed={wholeCurrentPage}
					onclick={toggleWholeCurrentPage}
					aria-label={wholeCurrentPage ? '恢复拆分当前跨页' : '临时以整页查看当前跨页'}
				>
					{wholeCurrentPage ? '拆开' : '整页'}
				</button>
			{/if}
		{:else}
			<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
			<div
				class="scroll"
				style:--column={Number.isFinite(columnWidth) ? `${columnWidth}px` : 'none'}
				bind:this={scroller}
				onscroll={scrolled}
				onclick={() => {
					if (immersive) overlay = !overlay;
				}}
				{@attach trackScroll}
			>
				{#if previousVolume !== null}
					<div class="prev-volume-bar">
						<a
							class="prev-volume-link"
							data-sveltekit-preload-data="off"
							href="/a/{previousVolume}/read"
							onclick={(event) => {
								event.stopPropagation();
								switchVolume(event, previousVolume);
							}}
						>
							<Icon name="chevron-left" size={16} />
							<span>{previousSeriesEntryLabel(book.series?.unit)}</span>
						</a>
					</div>
				{/if}
				{#each pages as page, index (index)}
					{@const size = pageSize(index)}
					<div
						class="scroll-page"
						data-index={index}
						style:aspect-ratio={!page.broken && size.width && size.height ? `${size.width} / ${size.height}` : null}
						style:min-height={page.broken || !size.width || !size.height ? '4rem' : null}
					>
						{#if page.broken}
							<div class="broken-page" role="img" aria-label="第 {index + 1} 页图片已损坏">
								第 {index + 1} 页图片已损坏，无法显示
							</div>
						{:else if scrollImages[index]}
							<img
								data-index={index}
								src={displaySrc(index)}
								onload={(event) => {
									const image = event.currentTarget as HTMLImageElement;
									settleScrollImage(image);
									delete image.dataset.failed;
									measurePage(index, image);
								}}
								onerror={(event) => fallback(event, index)}
								{@attach showScrollIfCached}
								decoding="async"
								width={page.width}
								height={page.height}
								alt="第 {index + 1} 页"
							/>
						{/if}
					</div>
				{/each}
			</div>
		{/if}
		{#if currentUpscaling}
			<div
				class="upscale-badge"
				class:above-zoom={mode === 'paged' && zoomed}
				class:above-bar={immersive && overlay}
				role="status"
				aria-live="polite"
			>
				<span class="upscale-spinner" aria-hidden="true"></span>
				<span>正在超分 {upscaleFactor}x</span>
			</div>
		{/if}
	</div>

	<!-- 全屏时不显示任何控件；点屏幕中间出现一条底栏，可以拖动跳页或退出全屏。 -->
	{#if immersive && overlay}
		<footer class="bar frost">
			<button class="bar-button" onclick={exitFullscreen} aria-label="退出全屏" title="退出全屏">
				<Icon name="minimize" />
			</button>
			{#if previousVolume !== null}
				<a
					class="bar-button bar-chapter"
					data-sveltekit-preload-data="off"
					href="/a/{previousVolume}/read"
					onclick={(event) => switchVolume(event, previousVolume)}
					aria-label={previousSeriesEntryLabel(book.series?.unit)}
					title={previousSeriesEntryLabel(book.series?.unit)}
				>
					<Icon name="chevron-left" size={18} />
				</a>
			{/if}
			<ReaderScrubber
				variant="bar"
				{pages}
				{current}
				{pageLabel}
				{turnRtl}
				{rotated}
				bind:scrubPage
				onjump={jump}
			/>
			{#if nextVolume !== null}
				<a
					class="bar-button bar-chapter"
					data-sveltekit-preload-data="off"
					href="/a/{nextVolume}/read"
					onclick={(event) => switchVolume(event, nextVolume)}
					aria-label={nextSeriesEntryLabel(book.series?.unit)}
					title={nextSeriesEntryLabel(book.series?.unit)}
				>
					<Icon name="chevron-right" size={18} />
				</a>
			{/if}
			<span class="counter tabular">{scrubPage !== null ? scrubPage + 1 : pageLabel} / {pages.length}</span>
			<button class="bar-button" onclick={() => openPanel('detail')} aria-label="详情" title="详情">
				<Icon name="overview" />
			</button>
			<button class="bar-button" onclick={() => openPanel('settings')} aria-label="阅读设置" title="阅读设置">
				<Icon name="settings" />
			</button>
		</footer>
	{/if}

	{#if panel}
		<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
		<div class="scrim-layer scrim" onclick={() => closePanel()} in:fade out:fade></div>
		<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
		<aside
			class="panel"
			in:slide={{ from: panelEdge() }}
			out:slide={{ from: panelEdge() }}
			class:wide={panel === 'detail'}
			data-tab={detailTab}
			aria-label={panel === 'detail' ? '详情' : '阅读设置'}
			onclick={onPanelClick}
		>
			<div class="panel-head">
				<h2 class="wrap-any" lang={panel === 'detail' ? titleLang(book.title) : undefined}>{panel === 'detail' ? book.title : '阅读设置'}</h2>
				<button class="bar-button panel-close" onclick={() => closePanel()} aria-label="关闭">
					<Icon name="close" />
				</button>
			</div>
			{#if panel === 'settings'}
				<ReaderSettingsPanel
					bookId={book.id}
					{detectedWebtoon}
					{webtoon}
					{mode}
					{bookDirection}
					{touchDevice}
					{upscale}
					{upscaleFactor}
					onresetHalf={resetHalf}
					onsplitwidechange={handleSplitWideChange}
				/>
			{:else}
				<ReaderDetailPanel
					{book}
					{pages}
					{current}
					{pageLabel}
					{turnRtl}
					{phoneReader}
					{latestProgress}
					{offline}
					bind:categoryList
					{members}
					bind:detailTab
					bind:overviewView
					bind:similarOpen
					bind:seriesToc
					onclosepanel={closePanel}
					onjump={jump}
					onmarkfinished={(id, finished) => reporter.mark(() => markFinished(id, finished))}
					onswitchvolume={switchVolume}
					onswitchedition={switchEdition}
				/>
			{/if}
		</aside>
	{/if}

	{#if progressError}
		<p class="toast">进度没有保存：{progressError}</p>
	{/if}

	{#if mode === 'paged' && previousVolume !== null && atStartVolume}
		<div class="volume-prompt prev-volume" role="status">
			<div class="prompt-copy">
				<span class="prompt-text">{firstSeriesEntryLabel(book.series?.unit)}</span>
				{#if prevVolumeTitle}
					<span class="prompt-sub trunc" lang={titleLang(prevVolumeTitle)}>{prevVolumeTitle}</span>
				{/if}
			</div>
			<a
				class="btn primary"
				data-sveltekit-preload-data="off"
				href="/a/{previousVolume}/read"
				onclick={(event) => switchVolume(event, previousVolume)}>{previousSeriesEntryLabel(book.series?.unit)}</a
			>
			<button
				class="bar-button"
				onclick={() => {
					atStartVolume = false;
				}}
				aria-label="关闭"
			>
				<Icon name="close" />
			</button>
		</div>
	{/if}

	<!-- 滚动模式没有“再翻一页”，滚到最后一页就提示。 -->
	{#if nextVolume !== null && (finishedVolume || (mode === 'scroll' && current === pages.length - 1 && !dismissedScrollNext))}
		<div class="volume-prompt next-volume" role="status">
			<div class="prompt-copy">
				<span class="prompt-text">{finishedSeriesEntryLabel(book.series?.unit)}</span>
				{#if nextVolumeTitle}
					<span class="prompt-sub trunc" lang={titleLang(nextVolumeTitle)}>{nextVolumeTitle}</span>
				{/if}
			</div>
			<a
				class="btn primary"
				data-sveltekit-preload-data="off"
				href="/a/{nextVolume}/read"
				onclick={(event) => switchVolume(event, nextVolume)}>{nextSeriesEntryLabel(book.series?.unit)}</a
			>
			<button
				class="bar-button"
				onclick={() => {
					finishedVolume = false;
					dismissedScrollNext = true;
				}}
				aria-label="关闭"
			>
				<Icon name="close" />
			</button>
		</div>
	{/if}
</div>

<style>
	.reader {
		position: fixed;
		inset: 0;
		display: flex;
		flex-direction: column;
		container: reader / inline-size;
		background: var(--bg);
		color: var(--fg);
		user-select: none;
		-webkit-user-select: none;
	}

	/* 转 90 度：整个阅读器按横屏的宽高排版，再顺时针转过去，工具栏、面板和图一起转。 */
	.reader.rotated {
		inset: auto;
		top: 50%;
		left: 50%;
		width: 100dvh;
		height: 100dvw;
		transform: translate(-50%, -50%) rotate(90deg);
	}

	/* 全屏时四周全黑；平时用和书库一样的底色，不让整页黑着。 */
	.reader.immersive {
		background: #000;
		color: #eee;
	}

	.top {
		position: relative;
		z-index: 4;
		display: flex;
		flex: none;
		align-items: center;
		gap: 0.25rem;
		padding: 0.3rem 0.5rem;
		padding-top: max(0.3rem, env(safe-area-inset-top));
		background: var(--sunken);
		border-bottom: 1px solid var(--border);
	}

	.title {
		display: flex;
		flex: 1;
		flex-direction: column;
		min-width: 0;
		margin: 0 0.4rem;
	}

	.title h1 {
		margin: 0;
		font-size: var(--fs-md);
		font-weight: 500;
	}

	.page-info {
		color: var(--muted);
		font-size: var(--fs-2xs);
		font-variant-numeric: tabular-nums;
	}

	.bar-button.on {
		color: var(--accent);
	}

	/* 下面几条按阅读器自己的宽度算（容器查询），不按浏览器窗口：转 90 度后阅读器的宽度是
	   窗口的高度。窄屏放不下全部按钮时，单页翻页按钮先让位（点两侧、滑动或方向键都能翻一页），
	   首尾页按钮一直留着。 */
	@container reader (max-width: 520px) {
		.top .step {
			display: none;
		}
	}

	/* <=480px 视觉隐藏标题与分辨率信息（保留在 DOM 供读屏与测试读取），避免把手机顶栏挤碎。 */
	@container reader (max-width: 480px) {
		.top {
			gap: 0;
			padding-inline: 0.25rem;
		}

		.top .title {
			display: none;
		}

		.top > :first-child {
			margin-right: auto;
		}

		.top .bar-button,
		.top :global(.bookmark.bar) {
			width: 2rem;
		}

		.top .counter {
			padding-inline: 0.25rem;
		}

		.bar .bar-chapter {
			display: none;
		}
	}

	/* 320px 宽的小屏要放下八个图标和页码：按钮再略收窄。 */
	@container reader (max-width: 365px) {
		.top .bar-button,
		.top :global(.bookmark.bar) {
			width: 1.85rem;
		}
	}

	/* 图片区域占满工具栏以下的部分，翻页和滚动视图都相对它定位。 */
	.stage {
		position: relative;
		flex: 1;
		min-height: 0;
		/* 放大后超出图片区域的部分不能盖到工具栏上。 */
		overflow: hidden;
	}

	/* 翻页动画时新旧两屏叠在这个框里滑动，裁掉露在外面的部分。 */
	.paged {
		position: absolute;
		inset: 0;
		overflow: hidden;
	}

	.spread {
		position: absolute;
		inset: 0;
		display: flex;
		align-items: center;
		justify-content: center;
	}

	.paged {
		transform-origin: 0 0;
	}

	.paged.zoomed {
		cursor: grab;
	}

	.paged.dragging {
		cursor: grabbing;
	}

	.zoom-badge {
		position: absolute;
		right: 0.75rem;
		bottom: 0.75rem;
		display: flex;
		align-items: center;
		gap: 0.3rem;
		padding: 0.3rem 0.5rem 0.3rem 0.7rem;
		border: none;
		border-radius: 999px;
		background: rgb(0 0 0 / 0.65);
		color: #fff;
		font: inherit;
		font-size: 0.85rem;
		cursor: pointer;
	}

	.zoom-badge :global(svg) {
		width: 1rem;
		height: 1rem;
	}

	.split-toggle {
		--split-offset: 0rem;
		position: absolute;
		left: max(0.75rem, env(safe-area-inset-left));
		bottom: calc(max(0.75rem, env(safe-area-inset-bottom)) + var(--split-offset));
		z-index: 2;
		min-height: 2.25rem;
		padding: 0.45rem 0.9rem;
		border: 1px solid rgb(255 255 255 / 0.22);
		border-radius: 999px;
		background: rgb(0 0 0 / 0.72);
		backdrop-filter: blur(8px);
		-webkit-backdrop-filter: blur(8px);
		color: rgb(255 255 255 / 0.95);
		font: inherit;
		font-size: 0.84rem;
		line-height: 1.2;
		cursor: pointer;
		transition:
			background-color 120ms ease,
			border-color 120ms ease,
			color 120ms ease;
	}

	.split-toggle[aria-pressed='true'] {
		background: var(--accent);
		border-color: var(--accent);
		color: var(--on-accent);
		font-weight: 600;
	}

	.split-toggle.above-bar {
		--split-offset: 3.75rem;
	}

	.upscale-badge {
		--upscale-offset: 0rem;
		position: absolute;
		right: max(0.75rem, env(safe-area-inset-right));
		bottom: calc(max(0.75rem, env(safe-area-inset-bottom)) + var(--upscale-offset));
		z-index: 2;
		display: inline-flex;
		align-items: center;
		gap: 0.45rem;
		padding: 0.35rem 0.7rem 0.35rem 0.55rem;
		border: 1px solid rgb(255 255 255 / 0.14);
		border-radius: 999px;
		background: rgb(0 0 0 / 0.62);
		backdrop-filter: blur(8px);
		-webkit-backdrop-filter: blur(8px);
		color: rgb(255 255 255 / 0.92);
		font-size: 0.8rem;
		line-height: 1.2;
		letter-spacing: 0.01em;
		pointer-events: none;
		user-select: none;
		opacity: 0;
		animation: upscale-badge-in 180ms ease-out 180ms forwards;
	}

	.upscale-badge.above-zoom {
		--upscale-offset: 2.6rem;
	}

	.upscale-badge.above-bar {
		--upscale-offset: 3.75rem;
	}

	.upscale-badge.above-zoom.above-bar {
		--upscale-offset: 6.1rem;
	}

	.upscale-spinner {
		width: 0.85rem;
		height: 0.85rem;
		border: 2px solid rgb(255 255 255 / 0.28);
		border-top-color: #fff;
		border-radius: 50%;
		animation: upscale-spin 0.85s linear infinite;
	}

	@keyframes upscale-badge-in {
		from {
			opacity: 0;
			transform: translateY(4px);
		}
		to {
			opacity: 1;
			transform: translateY(0);
		}
	}

	@keyframes upscale-spin {
		to {
			transform: rotate(360deg);
		}
	}

	:global(:root[data-motion='off']) .upscale-badge {
		animation: none;
		opacity: 1;
	}

	:global(:root[data-motion='off']) .upscale-spinner {
		animation: none;
		border-color: rgb(255 255 255 / 0.75);
	}

	@media (prefers-reduced-motion: reduce) {
		:global(:root:not([data-motion='on'])) .upscale-badge {
			animation: none;
			opacity: 1;
		}
		:global(:root:not([data-motion='on'])) .upscale-spinner {
			animation: none;
			border-color: rgb(255 255 255 / 0.75);
		}
	}

	.broken-page {
		display: flex;
		align-items: center;
		justify-content: center;
		min-height: 8rem;
		padding: 1.5rem 1rem;
		border: 1px dashed var(--border);
		border-radius: var(--r-md);
		background: var(--sunken);
		color: var(--muted);
		font-size: var(--fs-sm);
		text-align: center;
	}

	.scroll-page .broken-page {
		margin: 0.5rem 0;
	}

	/* 从右往左读时，第一页放在右边。 */
	.paged.rtl .spread {
		flex-direction: row-reverse;
	}

	.page {
		max-width: 100%;
		max-height: 100%;
		width: auto;
		height: auto;
		object-fit: contain;
		background-position: center;
		background-repeat: no-repeat;
		background-size: contain;
	}

	/* 没加载完时只显示缩略图背景：图片内容移出框外（img 会裁掉框外的内容），
	   免得边下载边一截一截地画出来。 */
	.page:not(:global(.loaded)) {
		object-position: -100000px 0;
	}

	.page:global(.loaded):not(.upgraded),
	.page:global(.sharp) {
		background-image: none !important;
	}

	.page.split {
		object-fit: cover;
		background-size: 200% 100%;
		background-position: left;
	}
	.page.split:global(.loaded) { object-position: left; }
	.page.split.right-half { background-position: right; }
	.page.split.right-half:global(.loaded) { object-position: right; }

	.page.half {
		max-width: 50%;
	}

	/* 上下的 auto 外边距让比屏幕矮的页居中，比屏幕高的页从顶部开始。 */
	.paged.fit-width .spread {
		align-items: flex-start;
		overflow-y: auto;
		overscroll-behavior: contain;
	}

	.paged.fit-width .page {
		width: 100%;
		max-width: none;
		max-height: none;
		margin: auto 0;
	}

	.paged.fit-width .page.half {
		width: 50%;
	}

	/* 定位后图片的 offsetTop 相对这个滚动容器，跳到上一张、下一张时按它算。 */
	.scroll {
		position: relative;
		height: 100%;
		overflow-y: auto;
		overscroll-behavior: contain;
	}

	.prev-volume-bar {
		display: flex;
		align-items: center;
		justify-content: center;
		width: 100%;
		max-width: var(--column, 960px);
		margin: 0 auto;
		padding: 0.65rem 0.75rem;
	}

	.prev-volume-link {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		gap: 0.35rem;
		min-height: 2.25rem;
		padding: 0.35rem 0.95rem;
		border: 1px solid var(--border);
		border-radius: 999px;
		background: var(--sunken);
		color: var(--fg);
		font-size: 0.85rem;
		font-weight: 500;
		line-height: 1.2;
		text-decoration: none;
		white-space: nowrap;
		transition:
			background-color 120ms ease,
			border-color 120ms ease,
			color 120ms ease;
	}

	.reader.immersive .prev-volume-link {
		border-color: rgb(255 255 255 / 0.22);
		background: rgb(255 255 255 / 0.1);
		color: rgb(255 255 255 / 0.92);
	}

	@media (hover: hover) {
		.prev-volume-link:hover {
			border-color: var(--chip-border);
			color: var(--link);
		}

		.reader.immersive .prev-volume-link:hover {
			border-color: rgb(255 255 255 / 0.4);
			background: rgb(255 255 255 / 0.16);
			color: #fff;
		}
	}

	@media (pointer: coarse) {
		.prev-volume-link {
			min-height: 2.5rem;
		}
	}

	.scroll-page {
		width: 100%;
		max-width: var(--column, 960px);
		margin: 0 auto;
	}

	.scroll-page img {
		display: block;
		width: 100%;
		height: auto;
	}

	.bar {
		position: absolute;
		left: 0;
		right: 0;
		bottom: 0;
		display: flex;
		align-items: center;
		gap: 0.4rem;
		padding: 0.4rem max(0.6rem, env(safe-area-inset-right)) max(0.4rem, env(safe-area-inset-bottom))
			max(0.6rem, env(safe-area-inset-left));
		background: rgb(20 20 22 / 0.88);
	}

	.bar .counter {
		color: rgb(255 255 255 / 0.92);
	}

	.bar-button {
		display: inline-flex;
		flex: none;
		align-items: center;
		justify-content: center;
		width: 2.25rem;
		height: 2.25rem;
		border: none;
		border-radius: var(--r-sm);
		background: transparent;
		color: inherit;
		text-decoration: none;
		cursor: pointer;
		transition:
			background-color 120ms ease,
			color 120ms ease;
	}

	.counter {
		flex: none;
		padding: 0.3rem 0.4rem;
		border: none;
		border-radius: var(--r-sm);
		background: transparent;
		font-size: var(--fs-sm);
		font-weight: 500;
		color: var(--fg);
	}

	button.counter {
		display: inline-flex;
		align-items: center;
		min-height: 2.25rem;
		cursor: pointer;
		transition:
			background-color 120ms ease,
			color 120ms ease;
	}

	@media (hover: hover) {
		.bar-button:hover,
		button.counter:hover {
			background: color-mix(in srgb, var(--fg) 10%, transparent);
			color: var(--fg);
		}

		.bar-button.on:hover {
			color: var(--accent);
		}

		.reader.immersive .bar-button:hover {
			background: rgb(255 255 255 / 0.14);
			color: #fff;
		}
	}

	.scrim {
		position: absolute;
	}

	/* 宽屏是右侧抽屉，手机上是底部弹出的面板。 */
	.panel {
		position: absolute;
		top: 0;
		right: 0;
		bottom: 0;
		z-index: 20;
		display: flex;
		flex-direction: column;
		width: min(26rem, 100%);
		overflow: hidden;
		padding: 0.9rem 1rem 0;
		padding-top: max(0.9rem, env(safe-area-inset-top));
		border-left: 1px solid var(--chip-border);
		background: var(--raised);
		color: var(--fg);
		box-shadow: var(--shadow-pop);
		user-select: text;
		-webkit-user-select: text;
	}

	.panel.wide {
		width: min(48rem, 100%);
		padding-bottom: 0.85rem;
		/* 屏幕太矮（例如手机转过来）放不下时，中间缩到最小以后整个面板滚动。 */
		overflow-y: auto;
	}

	@media (max-width: 599px) {
		.panel {
			top: auto;
			width: 100%;
			max-height: 75%;
			border-left: none;
			border-top: 1px solid var(--chip-border);
			border-radius: var(--r-lg) var(--r-lg) 0 0;
			padding-top: 0;
		}

		.panel::before {
			content: '';
			display: block;
			flex: none;
			width: 36px;
			height: 4px;
			margin: 6px auto 4px;
			border-radius: var(--r-pill);
			background: var(--chip-border);
		}

		.panel.wide {
			height: 85%;
			max-height: 85%;
			padding-bottom: max(1rem, env(safe-area-inset-bottom));
		}
	}

	.panel-head {
		flex: none;
		display: flex;
		align-items: flex-start;
		gap: 0.5rem;
		margin: 0 -1rem 0.75rem;
		padding: 0.15rem 0.75rem 0.6rem 1rem;
		border-bottom: 1px solid var(--chip-border);
		background: var(--raised);
	}

	.panel-close {
		width: 2.5rem;
		height: 2.5rem;
	}

	/* 没有空格的长标题也要折行，否则会把右边的关闭按钮挤出面板。 */
	.panel h2 {
		flex: 1;
		min-width: 0;
		margin: 0.35rem 0 0;
		font-size: var(--fs-md);
		line-height: 1.4;
	}

	.volume-prompt {
		position: absolute;
		left: 50%;
		bottom: calc(max(1rem, env(safe-area-inset-bottom)) + 4.25rem);
		z-index: 3;
		display: flex;
		align-items: center;
		gap: 0.6rem;
		width: max-content;
		max-width: calc(100% - 1.5rem);
		transform: translateX(-50%);
		margin: 0;
		padding: 0.35rem 0.35rem 0.35rem 0.9rem;
		border: 1px solid var(--chip-border);
		border-radius: var(--r-md);
		background: var(--raised);
		color: var(--fg);
		font-size: var(--fs-sm);
		box-shadow: var(--shadow-pop);
	}

	.prompt-copy {
		display: flex;
		flex-direction: column;
		min-width: 0;
		overflow: hidden;
	}

	.volume-prompt .prompt-text {
		min-width: 0;
		line-height: 1.3;
	}

	.volume-prompt .prompt-sub {
		color: var(--muted);
		font-size: var(--fs-xs);
		line-height: 1.25;
	}

	.volume-prompt a {
		flex: none;
		padding: 0.3rem 0.8rem;
		white-space: nowrap;
	}

	@container reader (max-width: 365px) {
		.volume-prompt {
			gap: 0.4rem;
			max-width: calc(100% - 1rem);
			padding: 0.25rem 0.25rem 0.25rem 0.7rem;
			font-size: 0.85rem;
		}

		.volume-prompt a {
			padding: 0.3rem 0.65rem;
		}
	}

	.toast {
		position: absolute;
		left: 50%;
		bottom: 5.5rem;
		transform: translateX(-50%);
		margin: 0;
		padding: 0.4rem 0.8rem;
		border-radius: 6px;
		background: #7f1d1d;
		color: #fff;
		font-size: 0.85rem;
	}

	.empty {
		padding: 2rem;
		text-align: center;
	}
</style>
