import type { Order, Sort } from './api';
import { broadcastCrossTab, SETTINGS_STORAGE_KEY } from './crossTab';
import { parseOrder, parseSort } from './libraryUrl';
import { DEFAULT_PAGE_SIZE, isPageSize, type PageSize } from './pages';
import { DEFAULT_DARK, DEFAULT_LIGHT, findTheme, type ThemeChoice } from './themes';
import { DEFAULT_UPSCALE_PREFETCH, isUpscalePrefetch, type UpscalePrefetch } from './upscale';

export type ReaderMode = 'paged' | 'scroll';
export type Direction = 'rtl' | 'ltr';
/** 翻页操作方向：跟随书本方向，或者独立固定为右→左、左→右。 */
export type TurnDirection = 'follow' | Direction;
export const TURN_GESTURES: [Direction, string][] = [
	['rtl', '点左侧 / 右滑'],
	['ltr', '点右侧 / 左滑']
];

/** 按书本方向解析实际生效的翻页操作方向。 */
export function resolveTurnDirection(book: Direction, turn: TurnDirection): Direction {
	return turn === 'follow' ? book : turn;
}
/** 翻页模式下整页放进屏幕，或者页宽占满屏幕、上下滚动。 */
export type Fit = 'screen' | 'width';
export type LibraryView = 'grid' | 'list';
/** 面板滑入和翻页滑动：跟随系统的“减少动态效果”，或者总是播放、总是不播放。 */
export type Motion = 'system' | 'on' | 'off';
export const MOTIONS: [Motion, string][] = [
	['system', '跟随系统'],
	['on', '开'],
	['off', '关']
];
/** 手机和平板上阅读器按屏幕取缩小的图（放大时换原图），或者总用原图。 */
export type Quality = 'auto' | 'original';

const KEY = SETTINGS_STORAGE_KEY;

/** 条漫宽度滑块的范围和默认值。 */
export const WEBTOON_WIDTH = { min: 480, max: 1200, step: 40, default: 800 } as const;

const DEFAULTS = {
	mode: 'paged' as ReaderMode,
	direction: 'rtl' as Direction,
	turnDirection: 'follow' as TurnDirection,
	fit: 'screen' as Fit,
	spread: true,
	splitWide: true,
	quality: 'auto' as Quality,
	upscale: false,
	upscalePrefetch: DEFAULT_UPSCALE_PREFETCH as UpscalePrefetch,
	wheelTurn: true,
	view: 'grid' as LibraryView,
	groupSeries: true,
	groupEditions: true,
	sort: 'date' as Sort,
	order: null as Order | null,
	hideFinished: false,
	pageSize: DEFAULT_PAGE_SIZE as PageSize,
	webtoonWidth: WEBTOON_WIDTH.default as number,
	theme: 'system' as ThemeChoice,
	darkTheme: DEFAULT_DARK,
	lightTheme: DEFAULT_LIGHT,
	motion: 'system' as Motion
};

export type StoredSettings = typeof DEFAULTS & {
	webtoon: Record<number, boolean>;
	bookDirection: Record<number, Direction>;
	bookSplitWide: Record<number, boolean>;
};

function parseBookMap<T>(raw: unknown, valid: (value: unknown) => value is T): Record<number, T> {
	const out: Record<number, T> = {};
	if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return out;
	for (const [id, value] of Object.entries(raw)) {
		const num = Number(id);
		if (valid(value) && Number.isSafeInteger(num) && num > 0) out[num] = value;
	}
	return out;
}

const isDirection = (value: unknown): value is Direction => value === 'rtl' || value === 'ltr';
const isBoolean = (value: unknown): value is boolean => typeof value === 'boolean';

/** 解析本地存储里的设置 JSON；任何损坏、截断或非法字段都回落到合法默认值，永不抛错。 */
export function parseSettings(raw: string | null): StoredSettings {
	const result: StoredSettings = { ...DEFAULTS, webtoon: {}, bookDirection: {}, bookSplitWide: {} };
	let saved: Record<string, unknown>;
	try {
		const parsed = JSON.parse(raw ?? '{}');
		if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return result;
		saved = parsed as Record<string, unknown>;
	} catch {
		return result;
	}
	if (saved.mode === 'paged' || saved.mode === 'scroll') result.mode = saved.mode;
	if (isDirection(saved.direction)) result.direction = saved.direction;
	if (saved.turnDirection === 'follow' || isDirection(saved.turnDirection)) {
		result.turnDirection = saved.turnDirection;
	}
	if (saved.fit === 'screen' || saved.fit === 'width') result.fit = saved.fit;
	if (typeof saved.splitWide === 'boolean') result.splitWide = saved.splitWide;
	if (typeof saved.spread === 'boolean') result.spread = saved.spread;
	if (saved.quality === 'auto' || saved.quality === 'original') result.quality = saved.quality;
	if (typeof saved.upscale === 'boolean') result.upscale = saved.upscale;
	if (isUpscalePrefetch(saved.upscalePrefetch)) result.upscalePrefetch = saved.upscalePrefetch;
	if (typeof saved.wheelTurn === 'boolean') result.wheelTurn = saved.wheelTurn;
	if (saved.view === 'grid' || saved.view === 'list') result.view = saved.view;
	if (typeof saved.groupSeries === 'boolean') result.groupSeries = saved.groupSeries;
	if (typeof saved.groupEditions === 'boolean') result.groupEditions = saved.groupEditions;
	if (typeof saved.hideFinished === 'boolean') result.hideFinished = saved.hideFinished;
	if (isPageSize(saved.pageSize)) result.pageSize = saved.pageSize;
	const sort = typeof saved.sort === 'string' ? parseSort(saved.sort) : null;
	if (sort) {
		result.sort = sort;
		result.order = parseOrder(typeof saved.order === 'string' ? saved.order : null);
	}
	if (
		typeof saved.webtoonWidth === 'number' &&
		Number.isFinite(saved.webtoonWidth) &&
		saved.webtoonWidth >= WEBTOON_WIDTH.min &&
		saved.webtoonWidth <= WEBTOON_WIDTH.max
	) {
		result.webtoonWidth = saved.webtoonWidth;
	}
	if (saved.theme === 'system' || (typeof saved.theme === 'string' && findTheme(saved.theme))) {
		result.theme = saved.theme;
	}
	if (typeof saved.darkTheme === 'string' && findTheme(saved.darkTheme, 'dark')) {
		result.darkTheme = saved.darkTheme;
	}
	if (typeof saved.lightTheme === 'string' && findTheme(saved.lightTheme, 'light')) {
		result.lightTheme = saved.lightTheme;
	}
	if (saved.motion === 'system' || saved.motion === 'on' || saved.motion === 'off') {
		result.motion = saved.motion;
	}
	result.webtoon = parseBookMap(saved.webtoon, isBoolean);
	result.bookDirection = parseBookMap(saved.bookDirection, isDirection);
	result.bookSplitWide = parseBookMap(saved.bookSplitWide, isBoolean);
	return result;
}

class Settings {
	mode = $state<ReaderMode>(DEFAULTS.mode);
	/** 书本排版方向（横屏双页排布与竖屏拆跨页顺序）。 */
	direction = $state<Direction>(DEFAULTS.direction);
	/** 翻页操作方向（点击、滑动、按键与工具栏）；follow 表示跟随书本方向。 */
	turnDirection = $state<TurnDirection>(DEFAULTS.turnDirection);
	fit = $state<Fit>(DEFAULTS.fit);
	/** 横屏时把相邻两页并排显示。 */
	spread = $state(DEFAULTS.spread);
	splitWide = $state(DEFAULTS.splitWide);
	quality = $state<Quality>(DEFAULTS.quality);
	/** 服务端支持时，对低清页按需请求 2x 超分图。 */
	upscale = $state(DEFAULTS.upscale);
	/** 开启超分时提前在后台预超分的后续页数（0 表示仅超分当前页）。 */
	upscalePrefetch = $state<UpscalePrefetch>(DEFAULTS.upscalePrefetch);
	/** 翻页模式里用滚轮翻页。 */
	wheelTurn = $state(DEFAULTS.wheelTurn);
	view = $state<LibraryView>(DEFAULTS.view);
	/** 书库页同一系列的各卷合成一张卡。 */
	groupSeries = $state(DEFAULTS.groupSeries);
	/** Fold parallel editions of the same work into one library card. */
	groupEditions = $state(DEFAULTS.groupEditions);
	/** 书库的排序，地址里没写排序时用它。默认按加入时间、最新的在前。 */
	sort = $state<Sort>(DEFAULTS.sort);
	/** `null` 是这种排序的默认方向。 */
	order = $state<Order | null>(DEFAULTS.order);
	/** 书库页不显示读到最后一页的书，和别的筛选同时生效。 */
	hideFinished = $state(DEFAULTS.hideFinished);
	/** 书库每页的本数。 */
	pageSize = $state<PageSize>(DEFAULTS.pageSize);
	/**
	 * 批量操作时临时展开各卷，不保存：系列卡只代表一卷，按它选择或按合并后的总数全选，
	 * 都和服务端实际修改的书对不上。
	 */
	ungroupForBatch = false;
	/** 电脑和 iPad 横屏上条漫那一栏的最大宽度（CSS 像素）。 */
	webtoonWidth = $state<number>(DEFAULTS.webtoonWidth);
	/** 手动指定的条漫开关，按归档 ID 记。没有记录的书按页面宽高比自动判断。 */
	webtoon = $state<Record<number, boolean>>({});
	/** 按归档 ID 覆盖书本排版方向；未记录时跟随设备默认 direction。 */
	bookDirection = $state<Record<number, Direction>>({});
	/** 按归档 ID 覆盖竖屏拆跨页开关；未记录时跟随设备默认 splitWide。 */
	bookSplitWide = $state<Record<number, boolean>>({});
	/** 配色，见 themes.ts。跟随系统时深色和浅色各用 darkTheme、lightTheme。 */
	theme = $state<ThemeChoice>(DEFAULTS.theme);
	darkTheme = $state<string>(DEFAULTS.darkTheme);
	lightTheme = $state<string>(DEFAULTS.lightTheme);
	motion = $state<Motion>(DEFAULTS.motion);

	constructor() {
		Object.assign(this, parseSettings(readRaw()));
	}

	save() {
		const data: Record<string, unknown> = {
			webtoon: this.webtoon,
			bookDirection: this.bookDirection,
			bookSplitWide: this.bookSplitWide
		};
		for (const key of Object.keys(DEFAULTS) as (keyof typeof DEFAULTS)[]) data[key] = this[key];
		const raw = JSON.stringify(data);
		try {
			localStorage.setItem(KEY, raw);
		} catch {
			// 存储被禁用或配额已满时保留内存状态，不中断当前交互。
		}
		broadcastCrossTab({ type: 'settings', raw });
	}

	/** Apply serialized settings received from a sibling tab without touching transient UI flags. */
	applyRemote(raw: string | null) {
		const parsed = parseSettings(raw);
		for (const key of Object.keys(DEFAULTS) as (keyof typeof DEFAULTS)[]) {
			if (this[key] !== parsed[key]) {
				(this as Record<string, unknown>)[key] = parsed[key];
			}
		}
		if (JSON.stringify(this.webtoon) !== JSON.stringify(parsed.webtoon)) {
			this.webtoon = parsed.webtoon;
		}
		if (JSON.stringify(this.bookDirection) !== JSON.stringify(parsed.bookDirection)) {
			this.bookDirection = parsed.bookDirection;
		}
		if (JSON.stringify(this.bookSplitWide) !== JSON.stringify(parsed.bookSplitWide)) {
			this.bookSplitWide = parsed.bookSplitWide;
		}
	}
}

// 根布局一打开就读设置，存储被禁用或内容损坏时用默认值，不能让整个网页端打不开。
function readRaw(): string | null {
	try {
		return localStorage.getItem(KEY);
	} catch {
		return null;
	}
}

let instance: Settings | undefined;

/** 第一次调用时才读 localStorage，模块本身可以在构建分析时被安全导入。 */
export function settings(): Settings {
	instance ??= new Settings();
	return instance;
}
