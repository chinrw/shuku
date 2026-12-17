import { goto } from '$app/navigation';

const STORAGE_KEY = 'shuku.navHistory';
const MAX_ENTRIES = 200;

export interface NavEntry {
	/** SvelteKit 3 `history.state['sveltekit:metadata'].historyIndex`，用于精准对齐刷新、replace 与 popstate。 */
	index: number | null;
	/** SvelteKit 3 `navigationIndex`，用于浅层面板（如阅读器详情面板）打开期间 F5 刷新时归位到基础页面。 */
	navIndex: number | null;
	routeId: string | null;
	pathname: string;
}

export interface NavEvent {
	type: 'enter' | 'link' | 'goto' | 'form' | 'popstate' | 'leave';
	routeId: string | null;
	pathname: string;
	historyIndex: number | null;
	navigationIndex?: number | null;
	delta?: number;
}

export interface NavStorage {
	getItem(key: string): string | null;
	setItem(key: string, value: string): void;
}

/** 仅拦截普通左键点击，保留 Ctrl/Cmd/Shift/Alt/中键在新标签页打开等浏览器原生行为。 */
export function plainClick(event: Pick<MouseEvent, 'button' | 'ctrlKey' | 'metaKey' | 'shiftKey' | 'altKey'>): boolean {
	return event.button === 0 && !(event.ctrlKey || event.metaKey || event.shiftKey || event.altKey);
}

/** 读取 SvelteKit 3 写在 `history.state` 里的历史序号与路由导航序号。 */
export function readHistoryMeta(state: unknown): {
	historyIndex: number | null;
	navigationIndex: number | null;
} {
	if (!state || typeof state !== 'object') return { historyIndex: null, navigationIndex: null };
	const meta = (state as Record<string, unknown>)['sveltekit:metadata'];
	if (!meta || typeof meta !== 'object') return { historyIndex: null, navigationIndex: null };
	const record = meta as Record<string, unknown>;
	const historyIndex =
		typeof record.historyIndex === 'number' && Number.isFinite(record.historyIndex)
			? record.historyIndex
			: null;
	const navigationIndex =
		typeof record.navigationIndex === 'number' && Number.isFinite(record.navigationIndex)
			? record.navigationIndex
			: null;
	return { historyIndex, navigationIndex };
}

/** 读取 SvelteKit 3 写在 `history.state` 里的单调历史序号。 */
export function readHistoryIndex(state: unknown): number | null {
	return readHistoryMeta(state).historyIndex;
}

function defaultStorage(): NavStorage | null {
	try {
		return typeof sessionStorage !== 'undefined' ? sessionStorage : null;
	} catch {
		return null;
	}
}

function parseNavEntry(value: unknown): NavEntry | null {
	if (!value || typeof value !== 'object') return null;
	const item = value as Record<string, unknown>;
	const validIndex = item.index === null || (typeof item.index === 'number' && Number.isFinite(item.index));
	const validRoute = item.routeId === null || typeof item.routeId === 'string';
	if (!validIndex || !validRoute || typeof item.pathname !== 'string') return null;
	const navIndex =
		typeof item.navIndex === 'number' && Number.isFinite(item.navIndex) ? item.navIndex : null;
	return {
		index: item.index as number | null,
		navIndex,
		routeId: item.routeId as string | null,
		pathname: item.pathname
	};
}

/**
 * 追踪当前同源会话内的页面导航栈：
 * - SPA `replace`（例如阅读器内同系列切话、设置页 hash 标签切换）原地覆盖栈顶，不增加深度；
 * - 刷新页面（含阅读器详情/设置等浅层面板打开期间按 F5）或从外部（如原生离线页）通过 `history.back()`
 *   返回时，按 `historyIndex` / `navigationIndex` 恢复精确游标；
 * - 冷启动/书签/跨服新开进入新序号时重置深度为 0，避免 UI 返回误跳出站外或制造回跳环。
 */
export class NavHistory {
	#entries: NavEntry[] = [];
	#cursor = -1;
	#loaded = false;
	#storage: NavStorage | null;

	constructor(storage: NavStorage | null = defaultStorage()) {
		this.#storage = storage;
	}

	#ensureLoaded() {
		if (this.#loaded) return;
		this.#loaded = true;
		if (!this.#storage) return;
		try {
			const raw = this.#storage.getItem(STORAGE_KEY);
			if (!raw) return;
			const parsed = JSON.parse(raw) as { entries?: unknown; cursor?: unknown };
			if (!Array.isArray(parsed.entries) || typeof parsed.cursor !== 'number') return;
			const entries = parsed.entries.map(parseNavEntry).filter((item): item is NavEntry => item !== null);
			if (entries.length === 0) return;
			this.#entries = entries.slice(-MAX_ENTRIES);
			this.#cursor = Math.max(0, Math.min(this.#entries.length - 1, Math.trunc(parsed.cursor)));
		} catch {
			// sessionStorage 不可用或损坏时按空栈启动。
		}
	}

	#save() {
		if (!this.#storage) return;
		try {
			this.#storage.setItem(
				STORAGE_KEY,
				JSON.stringify({ entries: this.#entries, cursor: this.#cursor })
			);
		} catch {
			// 隐私模式或配额不足时忽略持久化错误，仍保留内存状态。
		}
	}

	#reset(entry: NavEntry) {
		this.#entries = [entry];
		this.#cursor = 0;
	}

	#findByIndex(target: number): number {
		const exact = this.#entries.findIndex((item) => item.index === target);
		if (exact >= 0) return exact;
		// 若落在浅层路由叠加条（例如书库打开的 BookDrawer，其 historyIndex 介于父页与子页之间），
		// 归位到它之前最近的一条已记录路由。
		let floor = -1;
		for (let i = 0; i < this.#entries.length; i++) {
			const idx = this.#entries[i].index;
			if (idx !== null && idx <= target) floor = i;
		}
		return floor;
	}

	#findByNavIndex(target: number): number {
		for (let i = this.#entries.length - 1; i >= 0; i--) {
			if (this.#entries[i].navIndex === target) return i;
		}
		return -1;
	}

	record(event: NavEvent) {
		if (event.type === 'leave') return;
		this.#ensureLoaded();
		const navIndex = event.navigationIndex ?? null;
		const entry: NavEntry = {
			index: event.historyIndex,
			navIndex,
			routeId: event.routeId,
			pathname: event.pathname
		};

		if (event.type === 'enter') {
			if (this.#entries.length > 0) {
				if (event.historyIndex !== null) {
					const exact = this.#entries.findIndex((item) => item.index === event.historyIndex);
					if (exact >= 0) {
						this.#cursor = exact;
						this.#entries[exact] = entry;
						this.#save();
						return;
					}
				}
				// 面板等浅层 pushState 打开时按 F5 刷新：historyIndex 会大于最后一条页面记录，
				// 但 navigationIndex 与该页的基础条目相同，据此恢复游标与来源深度。
				if (navIndex !== null) {
					const navMatch = this.#findByNavIndex(navIndex);
					if (navMatch >= 0) {
						this.#cursor = navMatch;
						this.#save();
						return;
					}
				}
				if (event.historyIndex !== null) {
					const last = this.#entries.at(-1)?.index;
					if (last !== null && last !== undefined && event.historyIndex < last) {
						const floor = this.#findByIndex(event.historyIndex);
						if (floor >= 0) {
							this.#cursor = floor;
							this.#save();
							return;
						}
					}
				}
			}
			this.#reset(entry);
			this.#save();
			return;
		}

		if (event.type === 'popstate') {
			if (this.#entries.length > 0) {
				if (event.historyIndex !== null) {
					const exact = this.#entries.findIndex((item) => item.index === event.historyIndex);
					if (exact >= 0) {
						this.#cursor = exact;
						this.#entries[exact] = entry;
						this.#save();
						return;
					}
				}
				if (navIndex !== null) {
					const navMatch = this.#findByNavIndex(navIndex);
					if (navMatch >= 0) {
						this.#cursor = navMatch;
						this.#save();
						return;
					}
				}
				if (event.historyIndex !== null) {
					const floor = this.#findByIndex(event.historyIndex);
					if (floor >= 0) {
						this.#cursor = floor;
						this.#save();
						return;
					}
				}
				if (typeof event.delta === 'number') {
					const next = this.#cursor + event.delta;
					if (next >= 0 && next < this.#entries.length) {
						this.#cursor = next;
						this.#entries[next] = entry;
						this.#save();
						return;
					}
				}
			}
			this.#reset(entry);
			this.#save();
			return;
		}

		// link / goto / form：若匹配到已有 historyIndex（原地 replace 或浅层前进/后退后的同步 replace），
		// 直接归位并更新该槽位，避免重复压栈。
		if (event.historyIndex !== null) {
			const existing = this.#entries.findIndex((item) => item.index === event.historyIndex);
			if (existing >= 0) {
				this.#cursor = existing;
				this.#entries[existing] = entry;
				this.#save();
				return;
			}
		}

		const prefix = this.#cursor >= 0 ? this.#entries.slice(0, this.#cursor + 1) : [];
		prefix.push(entry);
		if (prefix.length > MAX_ENTRIES) {
			prefix.splice(0, prefix.length - MAX_ENTRIES);
		}
		this.#entries = prefix;
		this.#cursor = prefix.length - 1;
		this.#save();
	}

	/** 当前历史槽位之前是否存在同源站内页面。 */
	canGoBack(): boolean {
		this.#ensureLoaded();
		return this.#cursor > 0;
	}

	/** 站内深度（0 表示会话根/直达入口，其前无站内页）。 */
	depth(): number {
		this.#ensureLoaded();
		return Math.max(0, this.#cursor);
	}

	/** 上一条站内页面的路径名（如 `/s/10`、`/`）；无前置站内页时为 `null`。 */
	previousPathname(): string | null {
		this.#ensureLoaded();
		return this.#cursor > 0 ? this.#entries[this.#cursor - 1].pathname : null;
	}

	/** 上一条站内页面的路由 ID（如 `/s/[id]`、`/`）；无前置站内页时为 `null`。 */
	previousRouteId(): string | null {
		this.#ensureLoaded();
		return this.#cursor > 0 ? this.#entries[this.#cursor - 1].routeId : null;
	}
}

export const navHistory = new NavHistory();

/**
 * 统一的左上角返回处理：
 * - 站内历史深度 > 0 时调用 `history.back()`，与系统返回手势/浏览器后退 100% 一致并恢复来源页滚动位置；
 * - 深度 === 0（冷启动/书签直达）时用 `replace: true` 跳到兜底页，不制造“返回又倒吸回当前页”的环。
 */
export function navigateBack(event: MouseEvent, fallback = '/'): void {
	if (!plainClick(event)) return;
	event.preventDefault();
	if (navHistory.canGoBack()) {
		history.back();
	} else {
		void goto(fallback, { replace: true });
	}
}
