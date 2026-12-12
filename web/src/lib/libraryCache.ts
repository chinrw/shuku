// 书库首页壳层缓存：在 `/` 内翻页/筛选/排序时复用分类、新书数、收藏标签和书库名，
// 通过单调代次与短有效期防止跨路由、清缓存或登出后晚到响应回填过期数据。
import type { Category } from './api';

export interface LibraryShell {
	readingRevision?: number;
	categories: Category[];
	newCount: number;
	pinnedTags: string[];
	libraryName: string;
}

/** 首页壳层缓存短有效期（毫秒），防止长期停留在 `/` 导航时 `newCount` 等无限期陈旧。 */
export const LIBRARY_SHELL_TTL_MS = 30_000;

let cached: LibraryShell | null = null;
let cachedAt = 0;
let currentLoad: { generation: number; updatedCategories?: Category[] } = { generation: 0 };

/** 并行导航时只有最后发起的加载可以回填共享状态。 */
export function beginLibraryLoad() {
	currentLoad = { generation: currentLoad.generation + 1 };
	return currentLoad;
}

export function currentLibraryShellGeneration(): number {
	return currentLoad.generation;
}

/**
 * 仅停留在书库页 `/` 内且未超过短有效期时复用缓存；
 * 跨路由进入或缓存过期时递增代次并清空缓存，彻底隔离此前的在途旧加载。
 */
export function getLibraryShell(fromPathname: string | null, now = Date.now()): LibraryShell | null {
	if (fromPathname !== '/' || (cached !== null && now - cachedAt >= LIBRARY_SHELL_TTL_MS)) {
		clearLibraryCache();
		return null;
	}
	return cached;
}

/** 仅当请求发起时的代次仍为当前代次时写入，避免清理、跨路由或登出后的在途响应回填。 */
export function setLibraryShell(generation: number, shell: LibraryShell, now = Date.now()): void {
	if (generation === currentLoad.generation) {
		cached = shell;
		cachedAt = now;
	}
}

export function clearLibraryCache(): void {
	beginLibraryLoad();
	cached = null;
	cachedAt = 0;
}

export function updateCachedCategories(categories: Category[]): void {
	// 搜索仍在等待时，用户也能改分类。新查到的本数同时给当前页和在途导航。
	currentLoad.updatedCategories = categories;
	if (cached) cached.categories = categories;
}

/** 单本进度补丁不改变分类和新书数，仍可复用同一版本的壳层。 */
export function advanceLibraryRevision(since: number, next: number) {
	if (cached?.readingRevision === since) cached.readingRevision = next;
}
